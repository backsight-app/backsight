//! Whether a model on this PC fits its graphics card, without loading it: its shape from Ollama's
//! `/api/show` (read from the file's header, no load) and its size from `/api/tags`, against the
//! card's memory and what is in use there now. Pure: no I/O. Ollama's own placement, `/api/ps`
//! after loading, is the real answer; this is the estimate shown before.

use serde::Serialize;
use serde_json::Value;

/// What a model needs in memory, from `/api/show` and `/api/tags`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shape {
    /// `general.architecture` (`qwen3`, `llama`, `gemma3`).
    pub arch: String,
    /// Bytes on disk (`/api/tags` `size`): the weights.
    pub size: u64,
    pub layers: u64,
    pub heads: u64,
    pub kv_heads: u64,
    pub key_length: u64,
    pub value_length: u64,
    /// The most text it was made to read, in tokens (0: not said).
    pub context_length: u64,
    /// `general.parameter_count`, else from `details.parameter_size` ("8.2B"); 0: not said.
    pub parameters: u64,
    /// `details.quantization_level` ("Q4_K_M").
    pub quant: String,
    /// Whether it can write answers: `capabilities` holds "completion" (an embedding model such
    /// as bge-m3 doesn't). Older Ollama without `capabilities`: true.
    pub chat: bool,
}

/// Reads `/api/show`'s answer for a model of `size` bytes. Tolerant: a missing key or value
/// length is the embedding length over the heads, missing kv heads are the heads. `None` when
/// the layers, heads or head size can't be told.
pub fn parse(show: &str, size: u64) -> Option<Shape> {
    let v: Value = serde_json::from_str(show).ok()?;
    let info = v.get("model_info")?;
    let arch = info.get("general.architecture")?.as_str()?.to_owned();
    let num = |key: &str| info.get(format!("{arch}.{key}")).and_then(number).filter(|n| *n > 0);
    let layers = num("block_count")?;
    let heads = num("attention.head_count")?;
    let per_head = num("embedding_length").map(|e| e / heads);
    let key_length = num("attention.key_length").or(per_head).filter(|n| *n > 0)?;
    let value_length = num("attention.value_length").or(per_head).filter(|n| *n > 0)?;
    let details = &v["details"];
    let kv_heads = num("attention.head_count_kv").unwrap_or(heads);
    let context_length = num("context_length").unwrap_or(0);
    let parameters = info
        .get("general.parameter_count")
        .and_then(number)
        .or_else(|| details["parameter_size"].as_str().and_then(parameter_size))
        .unwrap_or(0);
    Some(Shape {
        arch,
        size,
        layers,
        heads,
        kv_heads,
        key_length,
        value_length,
        context_length,
        parameters,
        quant: details["quantization_level"].as_str().unwrap_or("").to_owned(),
        chat: v["capabilities"].as_array().is_none_or(|c| c.iter().any(|c| c == "completion")),
    })
}

/// A whole number from JSON; some files have a list per layer (the largest counts).
fn number(v: &Value) -> Option<u64> {
    match v {
        Value::Array(a) => a.iter().filter_map(Value::as_u64).max(),
        v => v.as_u64().or_else(|| v.as_f64().filter(|f| f.is_finite() && *f >= 0.0).map(|f| f as u64)),
    }
}

/// "8.2B" → 8,200,000,000; "270M" → 270,000,000.
fn parameter_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let (n, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic())?);
    let scale = match unit.to_ascii_uppercase().as_str() {
        "K" => 1e3,
        "M" => 1e6,
        "B" => 1e9,
        "T" => 1e12,
        _ => return None,
    };
    n.trim().parse::<f64>().ok().filter(|f| f.is_finite() && *f >= 0.0).map(|f| (f * scale).round() as u64)
}

/// Bytes per remembered piece of text: f16 (Ollama's default), or q8_0 with its memory-saving
/// settings on.
pub const F16: f64 = 2.0;
pub const Q8: f64 = 1.0;

/// What Ollama needs besides the weights and the text it remembers: its working space.
/// Calibrated on /api/ps at 16,384 tokens f16: qwen3:4b 5.39 GB, qwen3:8b 7.84 GB (both within 3 %).
// shortcut: one size for every model (qwen3:4b's shared input/output table makes it 0.47 GB, 8b's
// 0.19 GB), upgrade to reading the tensor list (`verbose`) if estimates are seen far off /api/ps.
const WORKING: u64 = 333_000_000;
/// Ollama keeps this much of each graphics card free (457 MiB).
pub const CARD_RESERVE: u64 = 457 * 1024 * 1024;
/// "Fast" leaves this share of the card free for Windows and a game.
const HEADROOM_PERCENT: u64 = 10;

/// Bytes `shape` takes loaded to read `num_ctx` tokens, with `kv_bytes` per remembered value:
/// weights, the remembered text (`ctx × (key + value) × kv heads × bytes × layers`) and working
/// space. The same measure as `/api/ps` `size`.
pub fn memory(shape: &Shape, num_ctx: u64, kv_bytes: f64) -> u64 {
    let per_token = (shape.key_length + shape.value_length) as f64 * shape.kv_heads as f64 * shape.layers as f64;
    let kv = num_ctx as f64 * per_token * kv_bytes;
    shape.size.saturating_add(kv as u64).saturating_add(WORKING)
}

/// A graphics card's memory: all of it, and what other programs (a game) use now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub total: u64,
    pub in_use: u64,
}

impl Card {
    /// What Ollama can put there: the rest after what is in use and its own reserve.
    pub fn free(&self) -> u64 {
        self.total.saturating_sub(self.in_use).saturating_sub(CARD_RESERVE)
    }

    /// What a model may use and still leave 10 % of the card free.
    fn roomy(&self) -> u64 {
        self.free().saturating_sub(self.total / 100 * HEADROOM_PERCENT)
    }
}

/// How a model runs on this PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "fit", rename_all = "camelCase")]
pub enum Rating {
    /// All on the graphics card, with 10 % of it still free.
    Fast,
    /// All on the graphics card, but less than 10 % of it left for Windows and a game.
    Snug,
    /// Partly on the processor, several times slower: this percent on the card.
    #[serde(rename_all = "camelCase")]
    Slower { share_on_card: u8 },
    /// More than the free memory and the card together.
    TooBig,
}

/// How a model taking `memory` bytes runs with `card` and `ram` bytes of free memory.
pub fn rating(memory: u64, card: Card, ram: u64) -> Rating {
    if memory <= card.roomy() && memory > 0 {
        return Rating::Fast;
    }
    let free = card.free();
    if memory > ram.saturating_add(free) {
        return Rating::TooBig;
    }
    if memory <= free && memory > 0 {
        return Rating::Snug;
    }
    let share = (free.min(memory) as u128 * 100 / u128::from(memory.max(1))) as u8;
    Rating::Slower { share_on_card: share }
}

/// The text room a piece of a video usually gets (20 minutes of talking), in tokens: models are
/// rated for this, and Test loads them with it, so its placement on the card compares.
pub const USUAL_CTX: u64 = 16_384;

/// [`USUAL_CTX`] for `shape`: Ollama gives a model no more than it was made to read.
pub fn usual_ctx(shape: &Shape) -> u64 {
    if shape.context_length > 0 { USUAL_CTX.min(shape.context_length) } else { USUAL_CTX }
}

/// One installed model, for picking the best: its rating here, how good its picks are likely to
/// be (`quality`: its parameters, the more the smarter), and the share of it Ollama really put on
/// the graphics card when last used (`measured`, which overrides the estimate), and whether it is
/// one of the service's preferred models (`content/ai-providers.json`), known to answer well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub rating: Option<Rating>,
    pub quality: u64,
    pub measured: Option<u8>,
    pub preferred: bool,
}

impl Candidate {
    /// The rating, by what was measured when there is one (100 %: all on the card, which can't
    /// tell how much room it left).
    pub fn rating(&self) -> Option<Rating> {
        match self.measured {
            Some(100..) if self.rating == Some(Rating::Snug) => Some(Rating::Snug),
            Some(100..) => Some(Rating::Fast),
            Some(share) => Some(Rating::Slower { share_on_card: share }),
            None => self.rating,
        }
    }
}

/// A model's quality: its parameters, or about that from its size when not told (most are kept
/// at about 5 bits a parameter).
pub fn quality(shape: &Shape) -> u64 {
    if shape.parameters > 0 { shape.parameters } else { shape.size.saturating_mul(8) / 5 }
}

/// Which of `models` (preferred ones first) "Best available" uses: of those that are Fast here, a
/// preferred one, then the smartest; else the same of those that fit with little room left; else,
/// of those that spill, a preferred one, then the one with most of it on the graphics card, then
/// the smarter; else the first one that isn't too big; else the first. Never by name order alone.
/// `None` when there are none. (A coding model estimated a little higher on the card than a
/// measured qwen3:4b otherwise won on a test laptop, and found nothing.)
pub fn best(models: &[Candidate]) -> Option<usize> {
    // Preferred, then a measure, then another: the highest wins.
    type Key = (bool, u64, u64);
    let ranked = |key: &dyn Fn(&Candidate) -> Option<Key>| {
        // The highest key; on a tie the earlier (more preferred) one.
        models.iter().enumerate().filter_map(|(i, c)| Some((key(c)?, std::cmp::Reverse(i)))).max().map(|(_, i)| i.0)
    };
    let fits = |c: &Candidate, r: Rating| (c.rating() == Some(r)).then_some((c.preferred, c.quality, 0));
    ranked(&|c| fits(c, Rating::Fast))
        .or_else(|| ranked(&|c| fits(c, Rating::Snug)))
        .or_else(|| {
            ranked(&|c| match c.rating() {
                Some(Rating::Slower { share_on_card }) => Some((c.preferred, u64::from(share_on_card), c.quality)),
                _ => None,
            })
        })
        .or_else(|| ranked(&|c| (c.rating() != Some(Rating::TooBig)).then_some((false, 0, 0))))
        .or_else(|| (!models.is_empty()).then_some(0))
}

/// About how many pieces of text (tokens) the answer for a 10-minute video has, and how long the
/// model reads the question first, when not measured.
// shortcut: one guess for every model (qwen3:8b wrote 891, qwen3:4b 284 on the same video), upgrade
// to a guess per size class once more models are measured.
pub const ANSWER_PIECES: f64 = 600.0;
const READING_S: f64 = 6.0;
/// About how fast the weights are read for each piece written: from the graphics card's memory
/// and from the PC's (fitted to qwen3:8b at 30 % on a laptop card: 0.27 s a piece).
const CARD_BYTES_PER_S: f64 = 150e9;
const RAM_BYTES_PER_S: f64 = 14e9;

/// About how many seconds the answer for a 10-minute video takes when not measured.
pub fn estimate_s(shape: &Shape, rating: Rating) -> Option<f64> {
    let share = match rating {
        Rating::Fast | Rating::Snug => 1.0,
        Rating::Slower { share_on_card } => f64::from(share_on_card) / 100.0,
        Rating::TooBig => return None,
    };
    let size = shape.size as f64;
    let per_piece = size * share / CARD_BYTES_PER_S + size * (1.0 - share) / RAM_BYTES_PER_S;
    Some(READING_S + ANSWER_PIECES * per_piece)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1_000_000_000;
    const GIB: u64 = 1 << 30;

    /// Three models on a test PC, as Ollama 0.40.16 showed them.
    fn qwen3_4b() -> Shape {
        let show = r#"{"model_info":{"general.architecture":"qwen3","general.parameter_count":4022468096,
            "qwen3.block_count":36,"qwen3.attention.head_count":32,"qwen3.attention.head_count_kv":8,
            "qwen3.attention.key_length":128,"qwen3.attention.value_length":128,"qwen3.embedding_length":2560,
            "qwen3.context_length":262144},"details":{"quantization_level":"Q4_K_M","parameter_size":"4.0B"}}"#;
        parse(show, 2_500_000_000).unwrap()
    }
    fn qwen3_8b() -> Shape {
        let show = r#"{"model_info":{"general.architecture":"qwen3","qwen3.block_count":36,
            "qwen3.attention.head_count":32,"qwen3.attention.head_count_kv":8,"qwen3.attention.key_length":128,
            "qwen3.attention.value_length":128,"qwen3.embedding_length":4096,"qwen3.context_length":40960},
            "details":{"quantization_level":"Q4_K_M","parameter_size":"8.2B"}}"#;
        parse(show, 5_230_000_000).unwrap()
    }
    /// No key or value length: the embedding over the heads (3584 / 28 = 128).
    fn qwen25_coder_7b() -> Shape {
        let show = r#"{"model_info":{"general.architecture":"qwen2","qwen2.block_count":28,
            "qwen2.attention.head_count":28,"qwen2.attention.head_count_kv":4,"qwen2.embedding_length":3584,
            "qwen2.context_length":32768},"details":{"quantization_level":"Q4_K_M","parameter_size":"7.6B"}}"#;
        parse(show, 4_680_000_000).unwrap()
    }
    fn card(gb: u64, in_use: u64) -> Card {
        Card { total: gb * GIB, in_use }
    }
    fn near(got: u64, want: f64, percent: f64) -> bool {
        (got as f64 - want).abs() <= want * percent / 100.0
    }

    #[test]
    fn the_shape_is_read_tolerantly() {
        let s = qwen3_4b();
        assert_eq!((s.arch.as_str(), s.layers, s.heads, s.kv_heads), ("qwen3", 36, 32, 8));
        assert_eq!((s.key_length, s.value_length, s.context_length), (128, 128, 262_144));
        assert_eq!((s.parameters, s.quant.as_str()), (4_022_468_096, "Q4_K_M"));
        assert_eq!(qwen3_8b().parameters, 8_200_000_000, "from details when model_info has none");
        let c = qwen25_coder_7b();
        assert_eq!((c.key_length, c.value_length, c.kv_heads), (128, 128, 4));
        let no_kv = r#"{"model_info":{"general.architecture":"llama","llama.block_count":2,
            "llama.attention.head_count":4,"llama.embedding_length":256}}"#;
        let s = parse(no_kv, 10).unwrap();
        assert_eq!((s.kv_heads, s.key_length, s.parameters, s.quant.as_str()), (4, 64, 0, ""));
        let per_layer = r#"{"model_info":{"general.architecture":"x","x.block_count":2,
            "x.attention.head_count":[4,8],"x.attention.head_count_kv":[2,1],"x.attention.key_length":64,
            "x.attention.value_length":64}}"#;
        let s = parse(per_layer, 1).unwrap();
        assert_eq!((s.heads, s.kv_heads), (8, 2), "lists per layer: the largest");
        for bad in [
            "",
            "not json",
            "{}",
            r#"{"model_info":{}}"#,
            r#"{"model_info":{"general.architecture":5}}"#,
            r#"{"model_info":{"general.architecture":"q","q.block_count":1}}"#,
            r#"{"model_info":{"general.architecture":"q","q.block_count":0,"q.attention.head_count":1,"q.embedding_length":8}}"#,
            r#"{"model_info":{"general.architecture":"q","q.block_count":1,"q.attention.head_count":16,"q.embedding_length":8}}"#,
        ] {
            assert_eq!(parse(bad, 1), None, "{bad}");
        }
        // A head size of 0 (embedding smaller than the heads) for either key or value: no shape.
        for given in ["value_length", "key_length"] {
            let one = format!(
                r#"{{"model_info":{{"general.architecture":"q","q.block_count":1,"q.attention.head_count":16,
                "q.embedding_length":8,"q.attention.{given}":64}}}}"#
            );
            assert_eq!(parse(&one, 1), None, "{given}");
        }
        // What it can do: no "completion" (an embedding model) can't answer; not said: it can.
        assert!(qwen3_4b().chat);
        let with = |caps: &str| {
            let show = format!(
                r#"{{"model_info":{{"general.architecture":"bert","bert.block_count":24,
                "bert.attention.head_count":16,"bert.embedding_length":1024}},"capabilities":{caps}}}"#
            );
            parse(&show, 1).unwrap().chat
        };
        assert!(!with(r#"["embedding"]"#) && !with("[]"));
        assert!(with(r#"["completion","tools"]"#) && with(r#""odd""#));
        // Numbers written as decimals count; negative ones don't.
        assert_eq!(number(&serde_json::json!(36.0)), Some(36));
        assert_eq!(number(&serde_json::json!(-1.0)), None);
        assert_eq!(number(&serde_json::json!("36")), None);
        assert_eq!(parameter_size("270M"), Some(270_000_000));
        assert_eq!((parameter_size("500k"), parameter_size("-1B")), (Some(500_000), None));
        assert_eq!(parameter_size(" 1.5T"), Some(1_500_000_000_000));
        assert_eq!((parameter_size("8.2X"), parameter_size("B"), parameter_size("12")), (None, None, None));
    }

    #[test]
    fn memory_matches_what_ollama_loaded_on_a_test_laptop() {
        assert!(near(memory(&qwen3_4b(), 16_384, F16), 5.39e9, 3.0), "{}", memory(&qwen3_4b(), 16_384, F16));
        assert!(near(memory(&qwen3_8b(), 16_384, F16), 7.84e9, 3.0), "{}", memory(&qwen3_8b(), 16_384, F16));
        // The remembered text: 16,384 × 256 × 8 × 2 × 36 bytes.
        let kv = memory(&qwen3_8b(), 16_384, F16) - memory(&qwen3_8b(), 0, F16);
        assert_eq!(kv, 2_415_919_104);
        assert_eq!(memory(&qwen3_8b(), 16_384, Q8) - memory(&qwen3_8b(), 0, Q8), kv / 2, "q8_0 halves it");
        assert!(memory(&qwen25_coder_7b(), 16_384, F16) < memory(&qwen3_8b(), 16_384, F16), "fewer kv heads");
    }

    #[test]
    fn ratings_on_cards_from_none_to_24_gb() {
        let ram = 8 * GB;
        let m8 = memory(&qwen3_8b(), 16_384, F16);
        let m4 = memory(&qwen3_4b(), 16_384, F16);
        // No card: everything on the processor, if it fits in memory.
        assert_eq!(rating(m8, Card::default(), ram), Rating::Slower { share_on_card: 0 });
        assert_eq!(rating(m8, Card::default(), GB), Rating::TooBig);
        // A 4 GB laptop card, the desktop using 10 %: 8b about a third on the card.
        let laptop = card(4, 4 * GIB / 10);
        let Rating::Slower { share_on_card } = rating(m8, laptop, ram) else { panic!() };
        assert!((35..=50).contains(&share_on_card), "{share_on_card}");
        assert!(matches!(rating(m4, laptop, ram), Rating::Slower { .. }));
        assert!(matches!(rating(m8, card(6, 0), ram), Rating::Slower { .. }));
        assert_eq!(rating(m4, card(6, 0), ram), Rating::Fast);
        assert_eq!(rating(m8, card(8, 0), ram), Rating::Snug, "fits, but not with 10 % free");
        assert_eq!(rating(m8, card(12, 0), ram), Rating::Fast);
        assert_eq!(rating(m8, card(12, 5 * GIB), ram), Rating::Slower { share_on_card: 88 }, "a game uses 5 GB");
        assert_eq!(rating(m8, card(24, 0), 0), Rating::Fast);
        assert_eq!(rating(m8, card(24, 30 * GIB), 0), Rating::TooBig, "more in use than the card has");
        assert_eq!(rating(0, card(24, 0), 0), Rating::Slower { share_on_card: 0 }, "nothing to load");
        // Exactly the free memory and the card together still loads.
        let free = card(4, 0).free();
        assert!(matches!(rating(free + 10, card(4, 0), 10), Rating::Slower { share_on_card: 99 }));
        // All of it fits, just not with a tenth to spare.
        assert_eq!(rating(free, card(4, 0), 0), Rating::Snug);
        assert_eq!(rating(free + 1, card(4, 0), 0), Rating::TooBig);
        assert_eq!(rating(free + 11, card(4, 0), 10), Rating::TooBig);
    }

    #[test]
    fn models_are_rated_for_the_usual_text_but_no_more_than_they_read() {
        assert_eq!(usual_ctx(&qwen3_8b()), 16_384);
        assert_eq!(usual_ctx(&Shape { context_length: 8_192, ..qwen3_8b() }), 8_192);
        assert_eq!(usual_ctx(&Shape { context_length: 0, ..qwen3_8b() }), 16_384, "not said");
    }

    #[test]
    fn fast_always_leaves_a_tenth_of_the_card_free() {
        for s in [qwen3_4b(), qwen3_8b(), qwen25_coder_7b()] {
            for gb in [0, 4, 6, 8, 12, 16, 24, 48] {
                for in_use in [0, GIB / 2, 2 * GIB, 5 * GIB] {
                    let c = card(gb, in_use);
                    for ctx in [8_192, 16_384, 32_768] {
                        for kv in [F16, Q8] {
                            let m = memory(&s, ctx, kv);
                            if rating(m, c, 0) == Rating::Fast {
                                let left = c.total.saturating_sub(c.in_use + CARD_RESERVE + m);
                                assert!(left >= c.total / 10, "{gb} GB, {in_use} used: {left} left");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn memory_grows_with_the_text_and_the_model() {
        let shapes = [qwen3_4b(), qwen3_8b(), qwen25_coder_7b()];
        for s in &shapes {
            let mut last = 0;
            for ctx in (0..=131_072).step_by(1024) {
                let m = memory(s, ctx, F16);
                assert!(m >= last && m > s.size);
                assert!(memory(s, ctx, Q8) <= m);
                last = m;
            }
            for extra in [0, 1, GB, 100 * GB] {
                let bigger = Shape { size: s.size + extra, ..s.clone() };
                assert!(memory(&bigger, 16_384, F16) >= memory(s, 16_384, F16));
            }
        }
    }

    fn cand(rating: Rating, quality: u64) -> Candidate {
        Candidate { rating: Some(rating), quality, measured: None, preferred: false }
    }
    const fn slower(share_on_card: u8) -> Rating {
        Rating::Slower { share_on_card }
    }

    #[test]
    fn best_available_is_the_smartest_that_fits_never_by_name() {
        use Rating::*;
        assert_eq!(best(&[]), None);
        // The case seen on a test PC: qwen3:4b listed first (by name) but 8b is smarter, both fit a big card.
        assert_eq!(best(&[cand(Fast, 4), cand(Fast, 8)]), Some(1));
        assert_eq!(best(&[cand(slower(60), 4), cand(Fast, 2), cand(Fast, 1)]), Some(1), "fast beats smarter");
        assert_eq!(best(&[cand(Fast, 8), cand(Fast, 8)]), Some(0), "a tie: the preferred one");
        // An 8 GB card: a coding model fits as well as qwen3:4b; the preferred one wins, then the smarter.
        let fast4 = Candidate { preferred: true, ..cand(Fast, 4) };
        assert_eq!(best(&[fast4, cand(Fast, 7)]), Some(0));
        assert_eq!(best(&[cand(Snug, 7), Candidate { preferred: true, ..cand(Snug, 4) }]), Some(1));
        assert_eq!(best(&[fast4, Candidate { preferred: true, ..cand(Fast, 8) }]), Some(1));
        // None fast: most of it on the card, then the smarter.
        assert_eq!(best(&[cand(slower(30), 8), cand(slower(50), 4)]), Some(1));
        assert_eq!(best(&[cand(slower(40), 8), cand(slower(50), 4)]), Some(1), "most on the card, not the smarter");
        // The case seen on a test laptop with a 4 GB card: qwen3:4b measured at 43 %, qwen2.5-coder:7b estimated at 49 %.
        let qwen = Candidate { measured: Some(43), preferred: true, ..cand(slower(56), 4) };
        assert_eq!(best(&[qwen, cand(slower(49), 7)]), Some(0), "the preferred one, not the one more on the card");
        assert_eq!(best(&[cand(slower(49), 7), qwen]), Some(1));
        // Both preferred (qwen3:4b at 43 %, qwen3:8b at 37 %): most on the card, as agreed.
        let eight = Candidate { preferred: true, ..cand(slower(37), 8) };
        assert_eq!(best(&[qwen, eight]), Some(0));
        assert_eq!(best(&[eight, Candidate { preferred: true, ..cand(slower(49), 7) }]), Some(1));
        assert_eq!(best(&[cand(slower(50), 4), cand(slower(50), 8)]), Some(1));
        assert_eq!(best(&[cand(TooBig, 70), cand(slower(0), 1)]), Some(1));
        assert_eq!(best(&[cand(TooBig, 70), cand(TooBig, 8)]), Some(0), "all too big: the first");
        // Fitting with little room beats spilling, but not fitting with room.
        assert_eq!(best(&[cand(slower(90), 8), cand(Snug, 4)]), Some(1));
        assert_eq!(best(&[cand(Snug, 8), cand(Fast, 4)]), Some(1));
        let snug = Candidate { measured: Some(100), ..cand(Snug, 8) };
        assert_eq!(snug.rating(), Some(Snug), "all on the card says nothing of the room left");
        assert_eq!(estimate_s(&qwen3_8b(), Snug), estimate_s(&qwen3_8b(), Fast), "on the card");
        let unknown = Candidate { rating: None, quality: 9, measured: None, preferred: false };
        assert_eq!(best(&[cand(TooBig, 70), unknown]), Some(1), "not known beats too big");
        assert_eq!(best(&[unknown, cand(slower(10), 1)]), Some(1));
        // Measured beats predicted: 8b was predicted to spill but all of it went on the card.
        let measured = Candidate { measured: Some(100), ..cand(slower(30), 8) };
        assert_eq!(best(&[cand(Fast, 4), measured]), Some(1));
        let spilled = Candidate { measured: Some(20), ..cand(Fast, 8) };
        assert_eq!(best(&[spilled, cand(slower(40), 4)]), Some(1));
        assert_eq!(spilled.rating(), Some(slower(20)));
    }

    #[test]
    fn quality_and_time_estimates_are_sensible() {
        let (s4, s8) = (qwen3_4b(), qwen3_8b());
        assert_eq!(quality(&s8), 8_200_000_000);
        assert_eq!(quality(&Shape { parameters: 0, ..s8.clone() }), 8_368_000_000, "from the size");
        assert_eq!(estimate_s(&s8, Rating::TooBig), None);
        let fast = estimate_s(&s8, Rating::Fast).unwrap();
        assert!((fast - (6.0 + 600.0 * 5.23e9 / 150e9)).abs() < 0.01, "all from the card: {fast}");
        let half = estimate_s(&s8, slower(50)).unwrap();
        assert!((half - (6.0 + 600.0 * (2.615e9 / 150e9 + 2.615e9 / 14e9))).abs() < 0.01, "{half}");
        let spill = estimate_s(&s8, slower(30)).unwrap();
        // Measured on a test laptop: 240 s at 30 % on the card.
        assert!(fast < spill && (150.0..300.0).contains(&spill), "{fast} {spill}");
        assert!(estimate_s(&s4, slower(30)).unwrap() < spill, "smaller is quicker");
        assert!(estimate_s(&s8, slower(0)).unwrap() > spill);
    }
}
