//! The knowledge bank (ADR 0022) fed from work Backsight already does (the words heard while
//! finding highlights, the overlay learned while making a short, the highlights sheet) and read
//! back as rules: names for the caption model, voice lines left out, the game's overlay map, the
//! kind of video, and a short note for the AI helper. Any failure leaves things as they were
//! without a bank: it is logged, never shown.

use backsight_captions::cues::{self, Segment};
use backsight_encode::framing::Hud;
use backsight_knowledge::{self as kb, Bank, Fact, Fixes, How, Used, Video, brief::Brief, game_subject, kinds};
use std::path::{Path, PathBuf};

/// The bank's file. Tests share one of their own per run.
fn path() -> Option<PathBuf> {
    if cfg!(test) {
        static RUN: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
        let run = RUN.get_or_init(|| {
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        });
        return Some(std::env::temp_dir().join(format!("backsight-knowledge-{}-{run}.db", std::process::id())));
    }
    kb::default_path()
}

fn settings() -> backsight_config::Settings {
    backsight_config::Settings::load().unwrap_or_default()
}

fn clips() -> PathBuf {
    settings().general.video_dir().unwrap_or_default()
}

/// The bank, opened (made when missing), with its weekly copy and size cap: for the background
/// jobs that feed it. `None` when it can't be used: logged.
pub fn bank() -> Option<Bank> {
    open(true)
}

/// The bank for the window's quick reads and small notes ([`Bank::open_light`]).
fn light() -> Option<Bank> {
    open(false)
}

fn open(full: bool) -> Option<Bank> {
    opened(full).ok()
}

/// [`open`], saying why there is no bank (already logged).
fn opened(full: bool) -> Result<Bank, kb::Unavailable> {
    let path = path().ok_or_else(|| kb::Unavailable::Failed("no folder for Backsight's data".into()))?;
    let now = kb::now_ms();
    let opened = if full { Bank::open(&path, kb::cap_bytes(&settings()), now) } else { Bank::open_light(&path, now) };
    match opened {
        Ok(bank) => {
            if bank.meta("kinds_imported").is_none() {
                import_kinds(&bank, crate::shorts::kinds_path().as_deref());
            }
            Ok(bank)
        }
        Err(e) => {
            tracing::warn!("knowledge: the bank at {} isn't used: {e:?}", path.display());
            Err(e)
        }
    }
}

/// The game and owner chosen for `source` on the Learn page, if it is listed there. Read from an
/// existing bank only.
pub fn chosen(source: &Path) -> Option<(String, bool)> {
    Bank::open_existing(&path()?, kb::now_ms())?.chosen(&source.to_string_lossy())
}

/// The game `source` is of, as its facts are kept: the one chosen on the Learn page, else read
/// from its folder or name ([`kb::game_of`]).
pub fn game(source: &Path) -> String {
    chosen(source).map_or_else(|| kb::game_of(source, &clips()), |(game, _)| game)
}

/// Whether `source` is the user's own when nobody said: in the clips folder, a short Backsight
/// made, or named by Backsight. Anything else (a downloaded video) is someone else's.
fn own_by_place(source: &Path, clips: &Path) -> bool {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    // Downloaded to learn from: someone else's, wherever the user put that folder (unless it holds
    // the clips folder and this is in there).
    let in_clips_below = |l: &Path| kb::inside(clips, l) && kb::inside(source, clips);
    if settings().general.learn_dir().is_some_and(|l| kb::inside(source, &l) && !in_clips_below(&l)) {
        return false;
    }
    kb::inside(source, clips) || crate::shorts::is_short(source) || kb::game::stamp_at(&stem).is_some()
}

/// `source`'s row in the bank, and whether it is the user's own: in the clips folder, named by
/// Backsight or a short Backsight made. Anything else (a downloaded video) is inspiration.
fn video(bank: &Bank, source: &Path) -> Option<(i64, bool)> {
    let ident =
        kb::ident(source).map_err(|e| tracing::warn!("knowledge: can't read {}: {e}", source.display())).ok()?;
    let clips = clips();
    let (game, own) = bank
        .chosen(&source.to_string_lossy())
        .unwrap_or_else(|| (kb::game_of(source, &clips), own_by_place(source, &clips)));
    let name = source.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let v = Video { ident, name, game, own };
    bank.video(&v, kb::now_ms()).map(|id| (id, own)).map_err(|e| tracing::warn!("knowledge: {e}")).ok()
}

/// Learns from the words heard in `source` (times from its start): each sentence of 3 to 12 words
/// may be one of its game's voice lines, and names said with a capital spell better next time.
/// `game_sound`: the words came from the game or the mix; from the microphone alone every repeated
/// phrase is the player's own, so no voice lines are learned from them.
/// Whether it was kept (nothing to keep counts as kept).
pub fn learn_words(source: &Path, said: &[Segment], game_sound: bool) -> bool {
    if said.is_empty() {
        return true;
    }
    let Some(bank) = bank() else { return false };
    let Some((id, own)) = video(&bank, source) else { return false };
    let subject = game_subject(&game(source));
    let now = kb::now_ms();
    let sentences = cues::sentences(said);
    let learned = bank.in_one(|b| {
        for s in sentences.iter().filter(|_| game_sound) {
            if let Some(line) = kb::words::phrase(&s.text) {
                let fact = Fact { subject: &subject, kind: kinds::VOICE_LINE, key: &line, value: "{}" };
                b.add(Some(id), fact, s.start_ms, How::of(own, How::Own), now)?;
            }
        }
        for name in kb::words::names(sentences.iter().map(|s| s.text.as_str())) {
            let fact = Fact { subject: &subject, kind: kinds::CAPTION_WORD, key: &name, value: "{}" };
            b.add(Some(id), fact, 0, How::of(own, How::Own), now)?;
        }
        Ok(())
    });
    if let Err(e) = &learned {
        tracing::warn!("knowledge: the words of {} weren't learned: {e}", source.display());
    }
    learned.is_ok()
}

/// Keeps the style `measures` of the short video `source` (`backsight_knowledge::learn::style`).
/// Whether they were kept.
pub fn learn_style(source: &Path, measures: &[(&str, f64)]) -> bool {
    let Some(bank) = bank() else { return false };
    let Some((id, own)) = video(&bank, source) else { return false };
    let subject = game_subject(&game(source));
    let now = kb::now_ms();
    let learned = bank.in_one(|b| {
        for (measure, v) in measures {
            let (key, value) = (kb::learn::style::key(measure, id), serde_json::json!({ "v": v }).to_string());
            let fact = Fact { subject: &subject, kind: kinds::STYLE, key: &key, value: &value };
            b.add(Some(id), fact, 0, How::of(own, How::Own), now)?;
        }
        Ok(())
    });
    if let Err(e) = &learned {
        tracing::warn!("knowledge: the style of {} wasn't learned: {e}", source.display());
    }
    learned.is_ok()
}

/// How long before the action shorts of `source`'s game open, learned from the short videos of the
/// game on the Learn page (1-10 s), and the line saying so; `None` until 3 of them say.
pub fn learned_lead(source: &Path) -> Option<(u64, Used)> {
    let bank = bank()?;
    let game = game(source);
    let values = bank.style_values(&game_subject(&game), kb::learn::style::LEAD).ok()?;
    let (median, facts) = kb::learn::style::pick(&values)?;
    let ms = (median.round() as u64).clamp(1_000, kb::learn::style::LEAD_MOST_MS);
    let text = format!(
        "Opened {:.1} s before the action, like the {} short videos of {game} you added",
        ms as f64 / 1000.0,
        facts.len()
    );
    Some((ms, Used { text, facts }))
}

/// What the bank knows of `source`'s game (empty without a bank or facts).
pub fn brief(source: &Path) -> Brief {
    bank().map(|b| Brief::of(&b, &game(source), kb::now_ms())).unwrap_or_default()
}

/// `said` without the game's known voice lines, and the line saying so (none when nothing was left out).
pub fn without_voice_lines<T>(
    said: Vec<T>,
    text: impl Fn(&T) -> &str,
    brief: &Brief,
    what: &str,
) -> (Vec<T>, Option<Used>) {
    let lines = brief.lines();
    if lines.is_empty() {
        return (said, None);
    }
    let texts: Vec<&str> = said.iter().map(&text).collect();
    let (drop, heard) = kb::words::voice_lines_in(&texts, &lines);
    if heard == 0 {
        return (said, None);
    }
    // Only the lines heard here: "This was wrong" on this line stops those, not every line of the game.
    let facts = brief
        .voice_lines
        .iter()
        .filter(|s| kb::words::voice_lines_in(&texts, std::slice::from_ref(&s.key)).1 > 0)
        .map(|s| s.id)
        .collect();
    let kept = said.into_iter().zip(drop).filter(|(_, d)| !d).map(|(s, _)| s).collect();
    let plural = if heard == 1 { "" } else { "s" };
    let used = Used { text: format!("Left {heard} game voice line{plural} out of {what}"), facts };
    (kept, Some(used))
}

/// The line saying the caption model was told the game's names, when it was.
pub fn names_used(brief: &Brief) -> Option<Used> {
    (!brief.names.is_empty()).then(|| Used {
        text: format!("Spelled {} names the way earlier videos of this game did", brief.names.len()),
        facts: brief.names.iter().map(|s| s.id).collect(),
    })
}

/// The overlay map of `game` (images beside the bank, one per game).
fn hud_file(game: &str) -> Option<PathBuf> {
    hud_file_of(&game_subject(game))
}

fn hud_file_of(subject: &str) -> Option<PathBuf> {
    Some(path()?.with_file_name("knowledge-hud").join(format!("{}.pgm", kb::short_hash(subject))))
}

/// After `change` to video `id`: when it no longer counts towards the overlay map it added to,
/// that map goes (it can't be taken apart), learned again from the game's next shorts.
fn change_keeping_hud_honest(
    bank: &Bank,
    id: i64,
    change: impl FnOnce(&Bank) -> kb::rusqlite::Result<bool>,
) -> kb::rusqlite::Result<bool> {
    let before = bank.hud_learned_from(id);
    let changed = bank.in_one(change)?;
    if let Some(subject) = before.filter(|_| bank.hud_learned_from(id).is_none()) {
        bank.drop_facts(&subject, kinds::HUD)?;
        if let Some(file) = hud_file_of(&subject)
            && let Err(e) = std::fs::remove_file(&file)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!("knowledge: the overlay map {} wasn't removed: {e}", file.display());
        }
    }
    Ok(changed)
}

/// Merges the overlay one short of `source` learned into its game's map. Only the user's own
/// videos: another creator's overlay may sit elsewhere, and inspiration never overrides their own.
pub fn learn_hud(source: &Path, hud: Hud) {
    let Some(bank) = bank() else { return };
    let Some((id, true)) = video(&bank, source) else { return };
    let game = game(source);
    let Some(file) = hud_file(&game) else { return };
    let subject = game_subject(&game);
    let old = kb::hud::Map::read(&file);
    // A video of another size starts the map again: so does what it says it was learned from, or
    // "from 3 earlier videos" would be said of a map made from one.
    // shortcut: one map per game, so recording at two sizes restarts it at each switch; keep one per
    // size if users mix them.
    if old.as_ref().is_some_and(|m| (m.cols, m.rows) != (hud.cols, hud.rows))
        && let Err(e) = bank.drop_facts(&subject, kinds::HUD)
    {
        return tracing::warn!("knowledge: the overlay map of {game} wasn't started again: {e}");
    }
    let Some(map) = kb::hud::Map::merge(old, hud.cols, hud.rows, &hud.still()) else { return };
    if let Err(e) = map.write(&file) {
        return tracing::warn!("knowledge: the overlay map of {game} wasn't kept: {e}");
    }
    let fact = Fact { subject: &subject, kind: kinds::HUD, key: "map", value: "{}" };
    if let Err(e) = bank.add(Some(id), fact, 0, How::Kept, kb::now_ms()) {
        tracing::warn!("knowledge: {e}");
    }
}

/// The overlay map of `source`'s game, once strong enough, and the line saying it was used.
pub fn known_hud(source: &Path) -> Option<(Hud, Used)> {
    let bank = bank()?;
    let game = game(source);
    let fact = bank.strongest(&game_subject(&game), kinds::HUD, kb::now_ms())?;
    let map = kb::hud::Map::read(&hud_file(&game)?)?;
    let hud = Hud::new(map.cols, map.rows, &map.mask())?;
    let used =
        Used { text: format!("Overlay map from {} earlier videos of {game}", fact.videos), facts: vec![fact.id] };
    Some((hud, used))
}

/// The kind of video last chosen for `game`; `None` when never chosen or without a bank.
pub fn video_kind(game: &str) -> Option<Option<String>> {
    Some(light()?.latest(&game_subject(game), kinds::VIDEO_KIND).map(|(_, k)| k))
}

/// Remembers the kind chosen for `game`. `false` when there is no bank to keep it in.
pub fn choose_video_kind(game: &str, kind: &str) -> bool {
    let Some(bank) = light() else { return false };
    let subject = game_subject(game);
    let now = kb::now_ms();
    let fact = Fact { subject: &subject, kind: kinds::VIDEO_KIND, key: kind, value: "{}" };
    let kept = bank.in_one(|b| {
        b.unwrong(&subject, kinds::VIDEO_KIND, kind)?;
        // A new piece of evidence each time (its time, made unique), so the last choice is the latest fact.
        let mut at = now;
        while !b.add(None, fact, at, How::Fix, now)? {
            at += 1;
        }
        Ok(())
    });
    kept.map_err(|e| tracing::warn!("knowledge: the kind of {game} wasn't kept: {e}")).is_ok()
}

/// Brings the kinds of video remembered before the bank (`video-kinds.json`, read once, never
/// changed) into it.
fn import_kinds(bank: &Bank, file: Option<&Path>) {
    let kinds: Vec<serde_json::Value> =
        file.and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let now = kb::now_ms();
    let done = bank.in_one(|b| {
        for (i, k) in kinds.iter().enumerate() {
            let (Some(game), Some(kind)) = (k["game"].as_str(), k["kind"].as_str()) else { continue };
            let subject = game_subject(game);
            b.add(
                None,
                Fact { subject: &subject, kind: kinds::VIDEO_KIND, key: kind, value: "{}" },
                i as u64,
                How::Fix,
                now,
            )?;
        }
        b.set_meta("kinds_imported", &now.to_string())
    });
    if let Err(e) = done {
        tracing::warn!("knowledge: the kinds of video weren't brought over: {e}");
    }
}

/// "This was wrong" for `facts`: each stops steering at once. An error says, in plain words, that it wasn't kept.
pub fn wrong(facts: &[i64]) -> Result<(), String> {
    const NOT_KEPT: &str = "Backsight couldn't note that just now. Close the sheet and try again.";
    let bank = light().ok_or(NOT_KEPT)?;
    let now = kb::now_ms();
    let kept = bank.in_one(|b| facts.iter().try_fold(true, |all, &id| Ok(b.wrong(id, now)? && all)));
    match kept {
        Ok(true) => Ok(()),
        Ok(false) => Err("Backsight no longer uses that, so there was nothing to stop.".into()),
        Err(e) => {
            tracing::warn!("knowledge: {e}");
            Err(NOT_KEPT.into())
        }
    }
}

/// How much the user still fixed in the highlights sheet `sheet` of `source` (`manual`: Make a
/// short's own): picks unticked from the first three, edges moved off the found ones, titles typed.
pub fn fixes_of(sheet: &serde_json::Value, manual: bool) -> Fixes {
    let rows = sheet["rows"].as_array().map(Vec::as_slice).unwrap_or_default();
    // The moments the sheet was made from: "start-end,start-end" (a manual sheet has none).
    let from: Vec<(u64, u64)> = if manual {
        Vec::new()
    } else {
        let parse = |p: &str| -> Option<(u64, u64)> {
            let (s, e) = p.split_once('-')?;
            Some((s.parse().ok()?, e.parse().ok()?))
        };
        sheet["from"].as_str().unwrap_or_default().split(',').filter_map(parse).collect()
    };
    let mut f = Fixes::default();
    for (i, row) in rows.iter().enumerate() {
        let keep = row["keep"].as_bool().unwrap_or(false);
        // The first three start ticked (the sheet's KEEP_FIRST).
        f.unticks += u32::from(!manual && i < 3 && !keep);
        if let Some(&(start, end)) = from.get(i) {
            f.edges +=
                u32::from(row["start_ms"].as_u64() != Some(start)) + u32::from(row["end_ms"].as_u64() != Some(end));
        }
        f.titles += u32::from(row["edited"].as_bool().unwrap_or(false));
    }
    f
}

fn sheet_name(manual: bool) -> &'static str {
    if manual { "manual" } else { "highlights" }
}

/// Counts what the user still fixed in `source`'s sheet (on every save).
pub fn feed_sheet(source: &Path, manual: bool, sheet: &serde_json::Value) {
    if sheet["rows"].as_array().is_none_or(Vec::is_empty) {
        return;
    }
    let Some(bank) = light() else { return };
    let Some((id, _)) = video(&bank, source) else { return };
    if let Err(e) = bank.note_fixes(id, sheet_name(manual), fixes_of(sheet, manual), kb::now_ms()) {
        tracing::warn!("knowledge: {e}");
    }
}

/// The webcam box was moved in `source`'s sheet.
pub fn crop_moved(source: &Path) {
    let Some(bank) = light() else { return };
    let Some((id, _)) = video(&bank, source) else { return };
    if let Err(e) = bank.note_crop_move(id, sheet_name(false), kb::now_ms()) {
        tracing::warn!("knowledge: {e}");
    }
}

/// The Learn page (ADR 0024): its videos and the games to choose from.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Learn {
    pub videos: Vec<kb::learn::Listed>,
    pub games: Vec<String>,
}

const LEARN_UNAVAILABLE: &str = "Backsight can't open what it learned just now. Close the window and try again.";

/// The bank for the Learn page, or what to tell the user.
fn learn_bank() -> Result<Bank, String> {
    opened(false).map_err(|e| match e {
        kb::Unavailable::Newer(_) => {
            "What Backsight learned was saved by a newer Backsight. Update Backsight to use it.".to_owned()
        }
        kb::Unavailable::Failed(_) => LEARN_UNAVAILABLE.to_owned(),
    })
}

/// What the Learn page shows.
pub fn learn_list() -> Result<Learn, String> {
    let bank = learn_bank()?;
    let videos = bank.learn_list().map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })?;
    Ok(Learn { videos, games: bank.games() })
}

/// The game guessed for `source`: its Backsight folder or name, else a known game its title
/// names; empty when there is no guess.
fn guess(source: &Path, title: &str, clips: &Path, known: &[String]) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let named = kb::game::stamp_at(&stem).is_some()
        || (kb::inside(source, clips) && source.parent().is_some_and(|p| !p.eq(clips)));
    if named {
        let game = kb::game_of(source, clips);
        // Recorded when no game was known: no guess.
        return if game == crate::game::FALLBACK_NAME { String::new() } else { game };
    }
    let title = if title.is_empty() { stem.as_ref() } else { title };
    kb::learn::guess_game(title, known).unwrap_or_default()
}

/// Lists the video file `source` on the Learn page, with a guessed game (the user confirms it).
pub fn learn_add_file(source: &Path) -> Result<(), String> {
    let name = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    crate::library::picked_file(source)?;
    let meta = std::fs::metadata(source).ok().filter(std::fs::Metadata::is_file);
    let Some(meta) = meta else { return Err(format!("Backsight can't find {name} any more.")) };
    let bank = learn_bank()?;
    let ident = kb::ident(source).map_err(|e| {
        tracing::warn!("knowledge: can't read {}: {e}", source.display());
        format!("Backsight couldn't read {name}.")
    })?;
    let clips = clips();
    let game = guess(source, "", &clips, &bank.games());
    let path = source.to_string_lossy();
    let added = kb::learn::Added {
        ident: &ident,
        path: &path,
        name: &name,
        title: "",
        source_url: "",
        game: &game,
        own: own_by_place(source, &clips),
        bytes: meta.len(),
    };
    bank.learn_add(&added, kb::now_ms()).map(|_| ()).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// Lists the link `url` on the Learn page, to be downloaded. Returns its id.
pub fn learn_add_link(url: &str) -> Result<i64, String> {
    let url = url.trim();
    if !crate::download::is_link(url) {
        return Err("Paste the video's address. It starts with https://".into());
    }
    let bank = learn_bank()?;
    if bank.learn_has_link(url) {
        return Err("That video is already on the list.".into());
    }
    bank.learn_add_link(url, kb::now_ms()).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// The links to download, oldest first.
pub fn learn_to_download() -> Vec<(i64, String)> {
    light().and_then(|b| b.learn_to_download().map_err(|e| tracing::warn!("knowledge: {e}")).ok()).unwrap_or_default()
}

/// Link `id`'s state and why it failed.
pub fn learn_state(id: i64, state: &str, error: &str) {
    if let Some(b) = light()
        && let Err(e) = b.learn_state(id, state, error)
    {
        tracing::warn!("knowledge: {e}");
    }
}

/// The videos to learn from, oldest first: id, file and the stages done.
pub fn learn_to_learn() -> Vec<(i64, PathBuf, u32, bool)> {
    let rows = light().and_then(|b| b.learn_to_learn().map_err(|e| tracing::warn!("knowledge: {e}")).ok());
    rows.unwrap_or_default().into_iter().map(|(id, path, done, was)| (id, PathBuf::from(path), done, was)).collect()
}

/// Video file `id`'s learning state and why it failed. Whether it was kept.
pub fn learn_stage_state(id: i64, state: &str, error: &str) -> bool {
    let kept = light().map(|b| b.learn_stage_state(id, state, error).map_err(|e| tracing::warn!("knowledge: {e}")));
    matches!(kept, Some(Ok(())))
}

/// Stage `done` of video `id` is learned. Whether it was kept.
pub fn learn_stage_done(id: i64, done: u32) -> bool {
    let kept = light().map(|b| b.learn_stage_done(id, done).map_err(|e| tracing::warn!("knowledge: {e}")));
    matches!(kept, Some(Ok(())))
}

/// **Start over**: what was learned from video `id` goes, and it is learned again from the start.
pub fn learn_start_over(id: i64) -> Result<(), String> {
    let bank = learn_bank()?;
    change_keeping_hud_honest(&bank, id, |b| b.learn_start_over(id).map(|()| true)).map(|_| ()).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// What yt-dlp said link `id` is: its title, and its game guessed from the title or the tags.
pub fn learn_titled(id: i64, info: &crate::download::Info) {
    let Some(b) = light() else { return };
    let known = b.games();
    let game = kb::learn::guess_game(&info.title, &known)
        .or_else(|| kb::learn::guess_game(&info.tags.join(", "), &known))
        .unwrap_or_default();
    if let Err(e) = b.learn_titled(id, &info.title, &game) {
        tracing::warn!("knowledge: {e}");
    }
}

/// Link `id` was downloaded to `path`.
pub fn learn_downloaded(id: i64, path: &Path) -> Result<(), String> {
    let bank = learn_bank()?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ident = kb::ident(path).map_err(|e| {
        tracing::warn!("knowledge: can't read {}: {e}", path.display());
        format!("Backsight couldn't read {name}.")
    })?;
    let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let p = path.to_string_lossy();
    let added = kb::learn::Added {
        ident: &ident,
        path: &p,
        name: &name,
        title: "",
        source_url: "",
        game: "",
        own: false,
        bytes,
    };
    bank.learn_downloaded(id, &added, kb::now_ms()).map(|_| ()).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// The user's answer to "Which game is this?" and "Whose video?" for Learn page video `id`.
pub fn learn_choose(id: i64, game: &str, own: bool) -> Result<(), String> {
    let game = game.trim();
    if game.is_empty() || game.chars().count() > 100 {
        return Err("Type the game's name (up to 100 letters).".into());
    }
    let bank = learn_bank()?;
    match change_keeping_hud_honest(&bank, id, |b| b.choose(id, game, own)) {
        Ok(true) => Ok(()),
        Ok(false) => Err("That video is no longer on the list.".into()),
        Err(e) => {
            tracing::warn!("knowledge: {e}");
            Err(LEARN_UNAVAILABLE.into())
        }
    }
}

/// **Forget this video**: it leaves the Learn page and everything learned only from it goes. The
/// file itself stays.
pub fn learn_forget(id: i64) -> Result<(), String> {
    let bank = learn_bank()?;
    change_keeping_hud_honest(&bank, id, |b| b.forget_video(id).map(|()| true)).map(|_| ()).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// What was learned from Learn page video `id`.
pub fn learned_from(id: i64) -> Result<Vec<kb::learn::Learned>, String> {
    learn_bank()?.learned_from(id).map_err(|e| {
        tracing::warn!("knowledge: {e}");
        LEARN_UNAVAILABLE.to_owned()
    })
}

/// Whether `path` is still the file Learn page video `id` was learned from (not another file
/// since saved under its name).
pub fn learn_same_file(id: i64, path: &Path) -> bool {
    let row = learn_bank().ok().and_then(|b| b.learn_ident(id));
    row.is_some_and(|r| kb::ident(path).is_ok_and(|now| now == r))
}

/// Learn page video `id`'s file was deleted: what was learned from it stays.
pub fn learn_kept(id: i64) -> Result<(), String> {
    match learn_bank()?.learn_kept(id) {
        Ok(_) => Ok(()),
        Err(e) => {
            tracing::warn!("knowledge: {e}");
            Err(LEARN_UNAVAILABLE.into())
        }
    }
}

/// Words said as captions' segments.
pub fn segments(said: &[backsight_ai::Said]) -> Vec<Segment> {
    said.iter()
        .map(|s| Segment { start_ms: s.start_ms, end_ms: s.end_ms, text: s.text.clone(), no_speech: 0.0 })
        .collect()
}

/// Once: what Backsight kept before the bank existed (the words heard in `words` files and the
/// sheets), read and never changed, so the bank doesn't start empty.
pub fn backfill(words: &[(PathBuf, Vec<backsight_ai::Said>)], sheets: &[(PathBuf, bool, serde_json::Value)]) {
    let Some(bank) = bank() else { return };
    if bank.meta("backfilled").is_some() {
        return;
    }
    drop(bank);
    for (source, said) in words.iter().filter(|(s, _)| s.is_file()) {
        // Which track these were heard on wasn't kept: names only, voice lines come from the next search.
        learn_words(source, &segments(said), false);
    }
    for (source, manual, sheet) in sheets.iter().filter(|(s, ..)| s.is_file()) {
        feed_sheet(source, *manual, sheet);
    }
    if let Some(bank) = self::bank()
        && let Err(e) = bank.set_meta("backfilled", &kb::now_ms().to_string())
    {
        tracing::warn!("knowledge: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(start_ms: u64, text: &str) -> Segment {
        Segment { start_ms, end_ms: start_ms + 900, text: text.into(), no_speech: 0.0 }
    }

    #[test]
    fn voice_lines_heard_in_three_videos_leave_captions_and_picks() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Voice Test {}", std::process::id());
        let (mut sources, mut mics) = (Vec::new(), Vec::new());
        for n in 0..3u8 {
            let p = dir.path().join(format!("{game} 2026-11-0{} 10.00.00.mp4", n + 1));
            std::fs::write(&p, [n; 64]).unwrap();
            let said = [
                seg(1_000 + u64::from(n) * 7_000, "Spike planted, defend it!"),
                seg(20_000, &format!("I went in with Jett number {n} there.")),
                seg(30_000 + u64::from(n) * 5_000, "Enemy spotted on the left."),
            ];
            learn_words(&p, &said, true);
            // The same heard on the microphone alone, in another game: names, never voice lines.
            let q = dir.path().join(format!("Mic {game} 2026-11-0{} 10.00.00.mp4", n + 1));
            std::fs::write(&q, [n + 10; 64]).unwrap();
            learn_words(&q, &said, false);
            mics.push(q);
            sources.push(p);
        }
        let b = brief(&sources[0]);
        let mut lines = b.lines();
        lines.sort();
        assert_eq!(lines, ["enemy spotted on the left", "spike planted defend it"]);
        assert_eq!(b.name_list(), ["Jett"]);
        let mic = brief(&mics[0]);
        assert!(mic.lines().is_empty(), "the player's own phrase");
        assert_eq!(mic.name_list(), ["Jett"]);
        let said = vec!["Spike", "planted,", "defend", "it!", "nice"];
        let (kept, used) = without_voice_lines(said, |s| s, &b, "the captions");
        assert_eq!(kept, ["nice"]);
        let used = used.unwrap();
        assert_eq!(used.text, "Left 1 game voice line out of the captions");
        let spike = b.voice_lines.iter().find(|s| s.key == "spike planted defend it").unwrap().id;
        assert_eq!(used.facts, [spike], "only the line heard here");
        assert!(names_used(&b).is_some());
        // "This was wrong" stops it at once.
        wrong(&used.facts).unwrap();
        assert_eq!(brief(&sources[0]).lines(), ["enemy spotted on the left"], "only the one said to be wrong");
        wrong(&b.voice_lines.iter().map(|s| s.id).collect::<Vec<_>>()).unwrap();
        assert!(brief(&sources[0]).lines().is_empty());
        assert!(wrong(&[i64::MAX]).is_err(), "a fact that's gone isn't 'noted'");
        let (kept, used) = without_voice_lines(vec!["Spike planted, defend it!"], |s| s, &brief(&sources[0]), "x");
        assert_eq!((kept.len(), used), (1, None), "nothing left out");
    }

    #[test]
    fn an_empty_bank_changes_nothing() {
        let other = Path::new(r"C:\nowhere\Never Seen 2026-01-01 00.00.00.mp4");
        let b = brief(other);
        assert!(b.is_empty());
        assert_eq!(b.note(400), (String::new(), vec![]));
        let said = vec!["a b c", "d"];
        assert_eq!(without_voice_lines(said.clone(), |s| s, &b, "x"), (said, None));
        assert_eq!(names_used(&b), None);
        assert!(known_hud(other).is_none());
    }

    #[test]
    fn an_overlay_map_steers_once_two_videos_made_shorts() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Hud Test {}", std::process::id());
        let still: Vec<bool> = (0..160 * 90).map(|i| i % 160 < 20).collect();
        let hud = Hud::new(160, 90, &still).unwrap();
        let a = dir.path().join(format!("{game} 2026-11-01 10.00.00.mp4"));
        let b = dir.path().join(format!("{game} 2026-11-02 10.00.00.mp4"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        learn_hud(&a, hud);
        assert!(known_hud(&a).is_none(), "one video: too weak");
        learn_hud(&b, hud);
        let (known, used) = known_hud(&a).unwrap();
        assert_eq!(known, hud);
        assert!(used.text.starts_with("Overlay map from 2 earlier videos"), "{}", used.text);
        wrong(&used.facts).unwrap();
        assert!(known_hud(&a).is_none());
    }

    #[test]
    fn a_video_of_another_size_starts_the_overlay_map_again() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Hud Size Test {}", std::process::id());
        let wide = Hud::new(160, 90, &(0..160 * 90).map(|i| i % 160 < 20).collect::<Vec<_>>()).unwrap();
        let laptop = Hud::new(151, 85, &(0..151 * 85).map(|i| i % 151 < 20).collect::<Vec<_>>()).unwrap();
        let v: Vec<_> = (1..=3).map(|n| dir.path().join(format!("{game} 2026-11-0{n} 10.00.00.mp4"))).collect();
        v.iter().for_each(|p| std::fs::write(p, p.to_str().unwrap()).unwrap());
        learn_hud(&v[0], wide);
        learn_hud(&v[1], wide);
        assert!(known_hud(&v[0]).is_some());
        learn_hud(&v[2], laptop);
        assert!(known_hud(&v[2]).is_none(), "a map made from one video isn't said to be from three");
    }

    #[test]
    fn kinds_chosen_before_the_bank_are_brought_over_once() {
        let dir = tempfile::tempdir().unwrap();
        let bank = Bank::open(&dir.path().join("k.db"), u64::MAX, kb::now_ms()).unwrap();
        let file = dir.path().join("video-kinds.json");
        let json = r#"[{"game":"Valorant","kind":"fps"},{"game":"Dota 2","kind":"strategy"},{"nope":1}]"#;
        std::fs::write(&file, json).unwrap();
        import_kinds(&bank, Some(&file));
        assert_eq!(bank.latest(&game_subject("valorant"), kinds::VIDEO_KIND).unwrap().1, "fps");
        assert_eq!(bank.latest(&game_subject("Dota 2"), kinds::VIDEO_KIND).unwrap().1, "strategy");
        assert!(bank.meta("kinds_imported").is_some());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), json, "never changed");
    }

    #[test]
    fn a_video_added_on_the_learn_page_is_of_the_game_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Learn Test {}", std::process::id());
        let stamped = dir.path().join(format!("{game} 2026-11-01 10.00.00.mp4"));
        let download = dir.path().join(format!("{game} - full match, no commentary {}.mp4", std::process::id()));
        std::fs::write(&stamped, b"one").unwrap();
        std::fs::write(&download, b"two").unwrap();
        learn_add_file(&stamped).unwrap();
        // Named by Backsight: its game and the user's own; the download's title names a known game.
        learn_add_file(&download).unwrap();
        let list = learn_list().unwrap();
        let row = |p: &Path| list.videos.iter().find(|v| v.path == p.to_string_lossy()).unwrap().clone();
        assert_eq!((row(&stamped).game, row(&stamped).own), (game.clone(), true));
        assert_eq!((row(&download).game, row(&download).own), (game.clone(), false), "guessed from the known games");
        assert!(list.games.contains(&game));
        assert_eq!(game_of_chosen(&download), game);
        learn_choose(row(&download).id, "Other Game", true).unwrap();
        assert_eq!(chosen(&download), Some(("Other Game".into(), true)));
        assert_eq!(super::game(&download), "Other Game", "every lookup asks the bank first");
        assert!(learn_choose(row(&download).id, "  ", true).is_err(), "a name is needed");
        assert!(learn_add_file(&dir.path().join("gone.mp4")).is_err());
        let clips = Path::new(r"C:\V\Backsight");
        let none = clips.join("Backsight 2026-11-01 10.00.00.mp4");
        assert_eq!(guess(&none, "", clips, &[]), "", "recorded with no known game: no guess");
        learn_forget(row(&download).id).unwrap();
        assert_eq!(chosen(&download), None);
        assert!(learn_list().unwrap().videos.iter().all(|v| v.path != download.to_string_lossy()));
    }

    #[test]
    fn forgetting_a_video_drops_the_overlay_map_it_added_to() {
        let dir = tempfile::tempdir().unwrap();
        let game = format!("Forget Hud Test {}", std::process::id());
        let video = dir.path().join(format!("{game} 2026-11-02 10.00.00.mp4"));
        std::fs::write(&video, b"forget hud").unwrap();
        learn_add_file(&video).unwrap();
        let id = learn_list().unwrap().videos.iter().find(|v| v.path == video.to_string_lossy()).unwrap().id;
        let bank = light().unwrap();
        let subject = game_subject(&game);
        let fact = Fact { subject: &subject, kind: kinds::HUD, key: "map", value: "{}" };
        bank.add(Some(id), fact, 0, How::Kept, kb::now_ms()).unwrap();
        let map = hud_file(&game).unwrap();
        std::fs::create_dir_all(map.parent().unwrap()).unwrap();
        std::fs::write(&map, b"P5").unwrap();
        learn_choose(id, &game, true).unwrap();
        assert!(map.exists(), "the same game and owner: the map stays");
        learn_forget(id).unwrap();
        assert!(!map.exists(), "it can't be taken apart: it goes");
        assert!(bank.strongest(&subject, kinds::HUD, u64::MAX).is_none());
    }

    fn game_of_chosen(p: &Path) -> String {
        chosen(p).unwrap().0
    }

    #[test]
    fn the_fix_counter_reads_the_sheet() {
        let sheet = serde_json::json!({
            "from": "0-30000,60000-90000,100000-130000,200000-230000",
            "rows": [
                { "start_ms": 0, "end_ms": 30000, "keep": true },
                { "start_ms": 61000, "end_ms": 90000, "keep": false, "edited": true },
                { "start_ms": 99000, "end_ms": 131000, "keep": true },
                { "start_ms": 200000, "end_ms": 230000, "keep": true },
            ],
        });
        assert_eq!(fixes_of(&sheet, false), Fixes { unticks: 1, edges: 3, titles: 1, captions: 0 });
        let manual = serde_json::json!({ "from": "manual", "rows": [{ "start_ms": 5, "end_ms": 9, "keep": false }] });
        assert_eq!(fixes_of(&manual, true), Fixes::default(), "a manual sheet has nothing found to move");
        assert_eq!(fixes_of(&serde_json::json!("nonsense"), false), Fixes::default());
    }
}
