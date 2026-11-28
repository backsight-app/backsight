//! Which of Ollama's models suit this PC, without loading any: each one's fit on the graphics card
//! (`backsight_ai::fit`), about how long a 10-minute video takes (measured on this PC when it was
//! used, else estimated), how smart its picks are likely to be, and "Best available": the smartest
//! one that fits.

use super::live::{self, Speeds};
use backsight_ai::Helper as _;
use backsight_ai::fit::{self, Card, Rating};
use serde::Serialize;

/// This PC as the fit sees it: its biggest graphics card, free memory and Ollama's memory saving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pc {
    pub card: Card,
    /// Free memory (RAM) in bytes.
    pub ram: u64,
    /// Bytes per remembered value: Ollama's memory-saving settings halve it.
    pub kv_bytes: f64,
}

/// What Windows' own desktop uses of a card, when Windows won't say what is in use.
const DESKTOP_PERCENT: u64 = 10;

/// This PC now. `loaded`: bytes of Ollama's own models on the card now, which don't count as in use.
pub fn this_pc(loaded: u64) -> Pc {
    let card = crate::capture::vram::biggest().map_or(Card::default(), |c| {
        let in_use = crate::capture::vram::in_use(&c).unwrap_or_else(|| {
            tracing::info!("models: the graphics card's memory in use isn't known; taking the desktop's share");
            c.total / 100 * DESKTOP_PERCENT
        });
        Card { total: c.total, in_use: in_use.saturating_sub(loaded) }
    });
    let kv_bytes = if crate::ollama_env::kv_q8() { fit::Q8 } else { fit::F16 };
    Pc { card, ram: crate::system::available_memory().unwrap_or(0), kv_bytes }
}

/// One model as the model list's card shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFit {
    pub name: String,
    /// `None`: Ollama didn't tell its shape.
    pub rating: Option<Rating>,
    /// Bytes it takes loaded, and its download.
    pub memory: u64,
    pub download: u64,
    /// The glossary entry of how smart its picks are likely to be.
    pub quality: &'static str,
    /// About how many seconds the answer for a 10-minute video takes.
    pub seconds: Option<u64>,
    /// Whether `seconds` (and the rating) were measured on this PC.
    pub measured: bool,
    /// What "Best available" uses.
    pub best: bool,
}

/// The pure part of [`fits`]: `shapes` (preferred first) on `pc`, with `speeds` measured here.
pub(crate) fn rate(
    shapes: &[(String, Option<fit::Shape>)],
    preferred: &[String],
    pc: &Pc,
    speeds: &Speeds,
) -> Vec<ModelFit> {
    let mut out: Vec<ModelFit> = Vec::new();
    let mut candidates = Vec::new();
    for (name, shape) in shapes {
        let speed = speeds.ai.get(&live::ai_key("ollama", name)).copied().unwrap_or_default();
        let (rating, memory, quality) = match shape {
            Some(s) => {
                let memory = fit::memory(s, fit::usual_ctx(s), pc.kv_bytes);
                (Some(fit::rating(memory, pc.card, pc.ram)), memory, fit::quality(s))
            }
            None => (None, 0, 0),
        };
        let preferred = backsight_ai::preferred_place(name, preferred).is_some();
        let candidate = fit::Candidate { rating, quality, measured: speed.on_card, preferred };
        let rating = candidate.rating();
        let measured = speed.chunks_per_s > 0.0;
        let seconds = if measured {
            let first = if speed.first_s > 0.0 { speed.first_s } else { 6.0 };
            let pieces = if speed.chunks > 0.0 { speed.chunks } else { fit::ANSWER_PIECES };
            Some(first + pieces / speed.chunks_per_s)
        } else {
            shape.as_ref().zip(rating).and_then(|(s, r)| fit::estimate_s(s, r))
        };
        let smart = if quality >= backsight_ai::smart_from() { "ai-model-smart" } else { "ai-model-quick" };
        out.push(ModelFit {
            name: name.clone(),
            rating,
            memory,
            download: shape.as_ref().map_or(0, |s| s.size),
            quality: smart,
            seconds: seconds.map(|s| s.round() as u64),
            measured,
            best: false,
        });
        candidates.push(candidate);
    }
    if let Some(i) = fit::best(&candidates) {
        out[i].best = true;
    }
    out
}

/// Every model of the Ollama `service` with its fit on this PC.
pub fn fits(service: &backsight_ai::Service) -> Result<Vec<ModelFit>, backsight_ai::Error> {
    let shapes = service.shapes()?;
    Ok(rate(&shapes, &service.provider.models, &this_pc(service.loaded_on_card()), &Speeds::load()))
}

/// The model "Best available" means for `service`: the smartest that fits this PC (Ollama), else
/// the first preferred one there.
pub fn best(service: &backsight_ai::Service) -> Result<String, backsight_ai::Error> {
    if service.provider.kind == backsight_ai::Kind::Ollama
        && let Ok(fits) = fits(service)
        && let Some(f) = fits.into_iter().find(|f| f.best)
    {
        return Ok(f.name);
    }
    service.models()?.into_iter().next().ok_or(backsight_ai::Error::NoModels)
}

/// What **Test** measured.
#[derive(Debug, Clone, PartialEq)]
pub struct Tested {
    pub model: String,
    /// The first pick's title, if any.
    pub title: Option<String>,
    /// Loading into memory, when it wasn't there yet.
    pub load_s: Option<f64>,
    pub first_s: f64,
    /// Words written a second, when enough came to tell.
    pub words_per_s: Option<f64>,
    pub all_s: f64,
}

impl Tested {
    /// How it went, in plain words: "It works: qwen3:8b answered in 12 s, with "1v3 clutch".
    /// Loading took 9 s, the first words came after 2 s, then about 14 words a second."
    pub fn said(&self) -> String {
        let secs = (self.all_s.round() as u64).max(1);
        let mut s = match &self.title {
            Some(t) => format!("It works: {} answered in {secs} s, with \"{t}\".", self.model),
            None => format!("It works: {} answered in {secs} s.", self.model),
        };
        let mut parts = Vec::new();
        if let Some(l) = self.load_s {
            parts.push(format!("loading took {} s", l.round()));
        }
        parts.push(format!("the first words came after {} s", self.first_s.round()));
        if let Some(w) = self.words_per_s {
            parts.push(format!("then about {} words a second", w.round().max(1.0)));
        }
        let mut first = parts.join(", ");
        first[..1].make_ascii_uppercase();
        s.push_str(&format!(" {first}."));
        s
    }
}

/// **Test**: a short made-up question through the same path as a search (Ollama loads the model
/// first, with the same settings), measuring loading, the first words and the writing speed, which
/// are kept in speeds.json for the model list. The time to the first words of a real video isn't
/// taken from this short question.
pub fn speed_test(service: backsight_ai::Service) -> Result<Tested, backsight_ai::Error> {
    use backsight_ai::Heard;
    let mut service = service.loading_first();
    if service.model.is_empty() {
        service.model = best(&service)?;
    }
    // As much text room as a search gives it, so where Ollama puts it compares with the estimate.
    let shape =
        service.shapes().ok().and_then(|s| s.into_iter().find(|(n, _)| *n == service.model)).and_then(|(_, s)| s);
    let room = shape.as_ref().map_or(fit::USUAL_CTX, fit::usual_ctx);
    let service = service.with_num_ctx_at_least(room);
    let started = std::time::Instant::now();
    let (mut load_ms, mut answered, mut words) = (None, None, 0);
    let picks = service.pick_some_live(&backsight_ai::request::sample(), &mut |_, _, heard| match heard {
        Heard::Loaded { ms } => load_ms = Some(ms),
        Heard::Writing { words: w, .. } => words = w,
        Heard::Answered { first_ms, ms, chunks } => answered = Some((first_ms, ms, chunks)),
        _ => {}
    });
    let all_s = started.elapsed().as_secs_f64();
    let (picks, _) = picks?;
    let mut speeds = Speeds::load();
    let key = live::ai_key(&service.provider.id, &service.model);
    let mut speed = speeds.ai.get(&key).copied().unwrap_or_default();
    // Already in memory: no load measured.
    let load_s = load_ms.filter(|ms| *ms > 2_000).map(|ms| ms as f64 / 1000.0);
    if let Some(s) = load_s {
        speed.load_s = live::blend(speed.load_s, s);
    }
    let (first_ms, ms, chunks) = answered.unwrap_or((0, 0, 0));
    let writing = ms.saturating_sub(first_ms) as f64 / 1000.0;
    if chunks >= 10 && writing > 0.0 {
        speed.chunks_per_s = live::blend(speed.chunks_per_s, chunks as f64 / writing);
    }
    speed.on_card = service.on_card().or(speed.on_card);
    speeds.ai.insert(key, speed);
    speeds.save();
    tracing::info!(
        "models: test of {}: load {load_s:?} s, first words {first_ms} ms, {chunks} pieces in {writing:.1} s",
        service.model
    );
    Ok(Tested {
        model: service.model.clone(),
        title: picks.first().map(|p| p.title.clone()),
        load_s,
        first_s: first_ms as f64 / 1000.0,
        words_per_s: (words >= 10 && writing > 0.0).then(|| words as f64 / writing),
        all_s,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1 << 30;

    fn shape(params: u64, size: u64) -> fit::Shape {
        fit::Shape {
            arch: "qwen3".into(),
            size,
            layers: 36,
            heads: 32,
            kv_heads: 8,
            key_length: 128,
            value_length: 128,
            context_length: 40_960,
            parameters: params,
            quant: "Q4_K_M".into(),
            chat: true,
        }
    }

    fn models() -> Vec<(String, Option<fit::Shape>)> {
        vec![
            ("qwen3:4b".into(), Some(shape(4_000_000_000, 2_500_000_000))),
            ("qwen3:8b".into(), Some(shape(8_200_000_000, 5_230_000_000))),
            ("mystery:1b".into(), None),
        ]
    }

    #[test]
    fn a_big_card_gets_the_smart_model_a_small_one_the_one_mostly_on_it() {
        let big = Pc { card: Card { total: 12 * GIB, in_use: GIB }, ram: 16 * GIB, kv_bytes: fit::F16 };
        let got = rate(&models(), &[], &big, &Speeds::default());
        assert_eq!(got.iter().map(|f| f.best).collect::<Vec<_>>(), [false, true, false]);
        assert_eq!(got[1].rating, Some(Rating::Fast));
        assert_eq!((got[1].quality, got[0].quality), ("ai-model-smart", "ai-model-quick"));
        assert!(!got[1].measured && got[1].seconds.is_some() && got[1].download == 5_230_000_000);
        assert_eq!((got[2].rating, got[2].seconds, got[2].memory), (None, None, 0));

        let laptop = Pc { card: Card { total: 4 * GIB, in_use: 400 << 20 }, ram: 8 * GIB, kv_bytes: fit::F16 };
        let got = rate(&models(), &[], &laptop, &Speeds::default());
        assert!(got[0].best, "{got:?}");
        assert!(matches!(got[1].rating, Some(Rating::Slower { .. })));
    }

    #[test]
    fn a_preferred_model_wins_over_a_close_one_not_preferred() {
        // A test laptop with a 4 GB card: qwen3:4b measured at 43 % on the card, a coding model estimated higher.
        let laptop = Pc { card: Card { total: 4 * GIB, in_use: 400 << 20 }, ram: 8 * GIB, kv_bytes: fit::F16 };
        let shapes = vec![
            ("qwen3:4b".into(), Some(shape(4_000_000_000, 2_500_000_000))),
            ("qwen2.5-coder:7b".into(), Some(shape(7_600_000_000, 4_680_000_000))),
        ];
        let mut speeds = Speeds::default();
        speeds.ai.insert(live::ai_key("ollama", "qwen3:4b"), live::Ai { on_card: Some(43), ..live::Ai::default() });
        let coder = rate(&shapes, &[], &laptop, &speeds);
        assert!(coder[1].best, "not told which are preferred: the smarter, {coder:?}");
        assert!(matches!(coder[1].rating, Some(Rating::Slower { share_on_card: 34..=52 })), "{coder:?}");
        let got = rate(&shapes, &["qwen3".into()], &laptop, &speeds);
        assert!(got[0].best, "{got:?}");
    }

    #[test]
    fn the_test_says_what_it_measured() {
        let t = Tested {
            model: "qwen3:8b".into(),
            title: Some("1v3 clutch".into()),
            load_s: Some(9.4),
            first_s: 2.2,
            words_per_s: Some(13.6),
            all_s: 12.4,
        };
        assert_eq!(
            t.said(),
            "It works: qwen3:8b answered in 12 s, with \"1v3 clutch\". Loading took 9 s, the first words came after 2 s, then about 14 words a second."
        );
        let t = Tested { title: None, load_s: None, words_per_s: None, all_s: 0.2, first_s: 0.1, ..t };
        assert_eq!(t.said(), "It works: qwen3:8b answered in 1 s. The first words came after 0 s.");
    }

    #[test]
    fn measured_speeds_and_placement_beat_the_estimate() {
        let laptop = Pc { card: Card { total: 4 * GIB, in_use: 0 }, ram: 8 * GIB, kv_bytes: fit::F16 };
        let mut speeds = Speeds::default();
        let measured = live::Ai { load_s: 28.0, first_s: 7.5, chunks_per_s: 3.8, chunks: 891.0, on_card: Some(100) };
        speeds.ai.insert(live::ai_key("ollama", "qwen3:8b"), measured);
        let got = rate(&models(), &[], &laptop, &speeds);
        assert!(got[1].best && got[1].measured, "{got:?}");
        assert_eq!((got[1].rating, got[1].seconds), (Some(Rating::Fast), Some(242)));
        // Measured from the Test button only: its speed, the usual answer length and reading.
        let test_only = live::Ai { chunks_per_s: 10.0, ..live::Ai::default() };
        speeds.ai.insert(live::ai_key("ollama", "qwen3:4b"), test_only);
        assert_eq!(rate(&models(), &[], &laptop, &speeds)[0].seconds, Some(66));
    }
}
