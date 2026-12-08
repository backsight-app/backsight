//! What a highlights search is doing right now, in plain words: its stages, one live line for the
//! stage running (with the time left, from speeds measured on this PC and remembered), and a
//! watchdog that notices when nothing moves: after a minute the line says it still works and why,
//! after three minutes of listening without progress it stops that step (asked once more by the
//! caller). The AI helper's own answers stop themselves the same way (`backsight_ai::STALL`).

use backsight_ai::Heard;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The steps of a search, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Reading the sound for loud moments (seconds).
    Sound,
    /// Listening to what was said (Whisper, the long one).
    Listen,
    /// Ollama loading the model into memory.
    Load,
    /// Asking the AI helper, part by part.
    Ask,
    /// Checking and saving the picks.
    Check,
    /// Learning a short video's style (the Learn page): when it gets loud, how often the shot changes.
    Style,
}

/// What the window shows while a search works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Live {
    /// This search's stages, in order.
    pub stages: Vec<Stage>,
    pub stage: Stage,
    /// What is happening, in one line.
    pub line: String,
    /// Nothing moved for a minute: `line` says it still works, and why.
    pub slow: bool,
}

/// No progress for this long: the line says it still works.
pub const SLOW: Duration = Duration::from_secs(60);
/// No progress for this long: the step is stopped.
pub const STUCK: Duration = backsight_ai::STALL;

/// How long since anything moved. Times are passed in, so tests set the clock.
#[derive(Debug, Clone, Copy)]
pub struct Watchdog {
    last: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Moving,
    Slow,
    Stuck,
}

impl Watchdog {
    pub fn new(now: Instant) -> Self {
        Watchdog { last: now }
    }

    pub fn moved(&mut self, now: Instant) {
        self.last = self.last.max(now);
    }

    pub fn verdict(&self, now: Instant) -> Verdict {
        match now.saturating_duration_since(self.last) {
            q if q >= STUCK => Verdict::Stuck,
            q if q >= SLOW => Verdict::Slow,
            _ => Verdict::Moving,
        }
    }
}

/// Speeds measured on this PC, kept in `%APPDATA%\Backsight\speeds.json` for the next search's
/// time left. Each new measure counts as much as all the earlier ones together.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Speeds {
    /// Seconds of listening per minute of video, per listening model and threads.
    #[serde(default)]
    pub listen: BTreeMap<String, f64>,
    /// Per AI service and model.
    #[serde(default)]
    pub ai: BTreeMap<String, Ai>,
}

/// One AI model's speeds (0: not measured yet).
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Ai {
    /// Loading it into memory.
    #[serde(default)]
    pub load_s: f64,
    /// From asking to its first words (it reads the question first).
    #[serde(default)]
    pub first_s: f64,
    /// Pieces of text (about tokens) a second while it writes.
    #[serde(default)]
    pub chunks_per_s: f64,
    /// Pieces of text in one answer.
    #[serde(default)]
    pub chunks: f64,
    /// The percent of it Ollama put on the graphics card when last used.
    #[serde(default)]
    pub on_card: Option<u8>,
}

/// `old` and `new` blended, `new` when nothing was measured before.
pub fn blend(old: f64, new: f64) -> f64 {
    if old > 0.0 && old.is_finite() { (old + new) / 2.0 } else { new }
}

impl Speeds {
    fn path() -> Option<PathBuf> {
        if cfg!(test) {
            return Some(std::env::temp_dir().join(format!("backsight-speeds-{}.json", std::process::id())));
        }
        backsight_config::app_dir().ok().map(|d| d.join("speeds.json"))
    }

    /// The speeds kept; none when there are none or the file is damaged (it is only a guide).
    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        let written =
            serde_json::to_vec_pretty(self).map_err(std::io::Error::other).and_then(|b| super::write_atomic(&path, &b));
        if let Err(e) = written {
            tracing::warn!("couldn't keep the measured speeds: {e}");
        }
    }
}

/// The listening speed's key: the model file and the threads it ran on.
pub fn listen_key(model: &str, threads: usize) -> String {
    format!("{model}, {threads} threads")
}

/// The AI speed's key.
pub fn ai_key(provider: &str, model: &str) -> String {
    format!("{provider} {model}")
}

/// Seconds of listening left: `total_ms` of video, `done_ms` listened; this run listened to
/// `heard_ms` in `elapsed` (its own speed counts once it is measurable), else `remembered`
/// seconds per minute. `None` when nothing tells.
pub fn listen_left(total_ms: u64, done_ms: u64, heard_ms: u64, elapsed: Duration, remembered: f64) -> Option<u64> {
    let measured = elapsed >= Duration::from_secs(20) && heard_ms >= 30_000;
    let per_min = if measured { elapsed.as_secs_f64() * 60_000.0 / heard_ms as f64 } else { remembered };
    (per_min > 0.0 && per_min.is_finite())
        .then(|| (total_ms.saturating_sub(done_ms) as f64 / 60_000.0 * per_min).round() as u64)
}

/// Seconds of asking left: on part `part` (from 0) of `parts`, `since` it was asked, `chunks`
/// written so far, with the model's speeds `ai`. `None` before they are measured.
pub fn ask_left(ai: Ai, part: usize, parts: usize, since: Duration, chunks: usize) -> Option<u64> {
    if ai.chunks_per_s <= 0.0 || ai.chunks <= 0.0 {
        return None;
    }
    let writing = ai.chunks / ai.chunks_per_s;
    let this = if chunks == 0 {
        (ai.first_s - since.as_secs_f64()).max(0.0) + writing
    } else {
        (ai.chunks - chunks as f64).max(0.0) / ai.chunks_per_s
    };
    let later = parts.saturating_sub(part + 1) as f64 * (ai.load_s.min(5.0) + ai.first_s + writing);
    Some((this + later).round() as u64)
}

/// "about 8 min left", "less than a minute left".
pub fn left(secs: u64) -> String {
    match secs {
        0..60 => "less than a minute left".into(),
        s => format!("about {} min left", s.div_ceil(60)),
    }
}

/// `754_000` → `12:34`; `1:02:03` from an hour on.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    match s / 3600 {
        0 => format!("{}:{:02}", s / 60, s % 60),
        h => format!("{h}:{:02}:{:02}", s / 60 % 60, s % 60),
    }
}

/// How much of the whole percent each stage takes, when there.
fn weight(stage: Stage) -> f64 {
    match stage {
        Stage::Sound => 5.0,
        Stage::Listen => 70.0,
        // Loading is part of asking.
        Stage::Load => 0.0,
        Stage::Ask => 24.0,
        Stage::Check => 1.0,
        Stage::Style => 10.0,
    }
}

/// The AI helper being asked.
#[derive(Debug, Clone)]
struct Asking {
    model: String,
    local: bool,
    speed: Ai,
    part: usize,
    parts: usize,
    since: Instant,
    words: usize,
    chunks: usize,
    retry: bool,
    loading: bool,
    /// "Too many requests": asking again then.
    waiting: Option<Instant>,
}

/// Listening, this run.
#[derive(Debug, Clone)]
struct Listening {
    total_ms: u64,
    /// Listened before the piece now heard, and that piece's length.
    base_ms: u64,
    piece_ms: u64,
    /// When this run started listening, and how far it was then.
    started: Instant,
    from_ms: u64,
    remembered: f64,
    percent: i32,
}

#[derive(Debug)]
struct Now {
    stages: Vec<Stage>,
    stage: Stage,
    /// How far the stage is, 0-1 (sound and checking).
    frac: f64,
    dog: Watchdog,
    listen: Option<Listening>,
    ask: Option<Asking>,
    /// Listening was stopped for getting nowhere; the caller asks once more.
    stopped: bool,
    finished: bool,
    /// Waiting between two steps while a clip's captions or a vertical clip go first.
    paused: bool,
}

/// Where a search stands, shared by the search and the thread that prints its progress.
#[derive(Debug)]
pub struct Board {
    now: Mutex<Now>,
    /// whisper.cpp's percent of the piece listened to, and the flag that stops it.
    pub listening: backsight_captions::Listening,
}

impl Board {
    pub fn new(stages: Vec<Stage>) -> Self {
        let stage = stages.first().copied().unwrap_or(Stage::Sound);
        let now = Instant::now();
        Board {
            now: Mutex::new(Now {
                stages,
                stage,
                frac: 0.0,
                dog: Watchdog::new(now),
                listen: None,
                ask: None,
                stopped: false,
                finished: false,
                paused: false,
            }),
            listening: Default::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The stages this search goes through (known once the settings are read).
    pub fn plan(&self, stages: Vec<Stage>) {
        self.lock().stages = stages;
    }

    /// `stage` starts.
    pub fn stage(&self, stage: Stage) {
        let mut n = self.lock();
        if !n.stages.contains(&stage) {
            n.stages.push(stage);
        }
        (n.stage, n.frac) = (stage, 0.0);
        n.dog.moved(Instant::now());
    }

    /// The stage is this far, 0-1.
    pub fn frac(&self, frac: f64) {
        let mut n = self.lock();
        n.frac = frac.clamp(0.0, 1.0);
        n.dog.moved(Instant::now());
    }

    /// Listening to `piece_ms` of video starts, `base_ms` of `total_ms` heard already, with the
    /// `remembered` speed (seconds per minute, 0 when never measured).
    pub fn listen_piece(&self, total_ms: u64, base_ms: u64, piece_ms: u64, remembered: f64) {
        self.listening.percent.store(0, Relaxed);
        self.listening.stop.store(false, Relaxed);
        let now = Instant::now();
        let mut n = self.lock();
        let (started, from_ms) = n.listen.as_ref().map_or((now, base_ms), |l| (l.started, l.from_ms));
        n.listen = Some(Listening { total_ms, base_ms, piece_ms, started, from_ms, remembered, percent: 0 });
        (n.stage, n.stopped) = (Stage::Listen, false);
        n.dog.moved(now);
    }

    /// Whether listening was stopped for getting nowhere.
    pub fn listening_stopped(&self) -> bool {
        self.lock().stopped
    }

    /// The AI helper `model` (on this PC or the home network: `local`) is about to be asked.
    pub fn asking(&self, model: &str, local: bool, speed: Ai) {
        let mut n = self.lock();
        n.ask = Some(Asking {
            model: model.to_owned(),
            local,
            speed,
            part: 0,
            parts: 1,
            since: Instant::now(),
            words: 0,
            chunks: 0,
            retry: false,
            loading: false,
            waiting: None,
        });
        n.stage = Stage::Ask;
        n.dog.moved(Instant::now());
    }

    /// What the AI helper's answer to part `part` of `parts` is doing.
    pub fn heard(&self, part: usize, parts: usize, heard: &Heard) {
        let now = Instant::now();
        let mut n = self.lock();
        n.dog.moved(now);
        let Some(a) = n.ask.as_mut() else { return };
        (a.part, a.parts) = (part, parts.max(1));
        let mut stage = Stage::Ask;
        match *heard {
            Heard::Asking { retry } => {
                (a.since, a.words, a.chunks, a.retry, a.waiting) = (now, 0, 0, retry, None);
            }
            Heard::Loading => {
                a.loading = true;
                stage = Stage::Load;
            }
            Heard::Loaded { .. } => (a.loading, a.since) = (false, now),
            Heard::Waiting { seconds } => a.waiting = Some(now + Duration::from_secs(seconds)),
            Heard::Writing { words, chunks } => (a.words, a.chunks, a.waiting) = (words, chunks, None),
            Heard::Answered { .. } => {}
        }
        n.stage = stage;
    }

    /// Waiting between two steps (`true`) or going on: the wait isn't being stuck.
    pub fn pause(&self, paused: bool) {
        let mut n = self.lock();
        n.paused = paused;
        n.dog.moved(Instant::now());
    }

    /// The search is done: nothing more is printed.
    pub fn finish(&self) {
        self.lock().finished = true;
    }

    pub fn finished(&self) -> bool {
        self.lock().finished
    }

    /// The percent done and the live line at `now`. Also the watchdog: listening that got
    /// nowhere for [`STUCK`] is stopped here.
    pub fn render(&self, now: Instant) -> (u8, Live) {
        let mut n = self.lock();
        let heard_percent = self.listening.percent.load(Relaxed).clamp(0, 100);
        if let Some(l) = n.listen.as_mut()
            && heard_percent != l.percent
        {
            l.percent = heard_percent;
            n.dog.moved(now);
        }
        // A "too many requests" wait isn't being stuck.
        let waiting = n.ask.as_ref().and_then(|a| a.waiting).is_some_and(|until| now < until + SLOW);
        if n.paused {
            n.dog.moved(now);
        }
        let verdict = if waiting { Verdict::Moving } else { n.dog.verdict(now) };
        // Whisper reports once per 30 s of speech: a PC seen to listen slowly gets 3 times that.
        let limit = n.listen.as_ref().map_or(STUCK, |l| {
            Duration::try_from_secs_f64(l.remembered * 1.5).unwrap_or(STUCK).clamp(STUCK, Duration::from_secs(3600))
        });
        if verdict == Verdict::Stuck
            && now.saturating_duration_since(n.dog.last) >= limit
            && n.stage == Stage::Listen
            && !n.stopped
        {
            n.stopped = true;
            self.listening.stop.store(true, Relaxed);
            tracing::warn!("highlights: listening got nowhere for {} s: stopped", STUCK.as_secs());
        }
        let slow = verdict != Verdict::Moving;
        let frac = match n.stage {
            Stage::Listen => n.listen.as_ref().map_or(0.0, |l| done_ms(l) as f64 / l.total_ms.max(1) as f64),
            Stage::Load | Stage::Ask => n.ask.as_ref().map_or(0.0, |a| {
                let expect = if a.speed.chunks > 0.0 { a.speed.chunks } else { 600.0 };
                let within = 0.05 + 0.9 * (a.chunks as f64 / expect).min(1.0);
                (a.part as f64 + within) / a.parts as f64
            }),
            _ => n.frac,
        };
        let percent = percent(&n.stages, n.stage, frac);
        let line = line(&n, now, slow);
        (percent, Live { stages: n.stages.clone(), stage: n.stage, line, slow })
    }
}

fn done_ms(l: &Listening) -> u64 {
    (l.base_ms + l.piece_ms * l.percent as u64 / 100).min(l.total_ms)
}

/// The whole search's percent: the stages before `stage`, and `frac` of it.
fn percent(stages: &[Stage], stage: Stage, frac: f64) -> u8 {
    // Loading counts with asking.
    let at = if stage == Stage::Load { Stage::Ask } else { stage };
    let total: f64 = stages.iter().map(|s| weight(*s)).sum::<f64>().max(1.0);
    let before: f64 = stages.iter().take_while(|s| **s != at).map(|s| weight(*s)).sum();
    let p = (before + weight(at) * frac.clamp(0.0, 1.0)) / total * 100.0;
    // 100 only once the answer is there.
    (p.floor() as u8).min(99)
}

/// The live line for `n` at `now`; `slow`: nothing moved for a minute.
fn line(n: &Now, now: Instant, slow: bool) -> String {
    if n.paused {
        return "Waiting while a saved clip's captions or a vertical clip are made first".into();
    }
    match (n.stage, &n.listen, &n.ask) {
        (Stage::Listen, Some(l), _) => {
            let done = done_ms(l);
            let at = format!("{} of {}", clock(done), clock(l.total_ms));
            if slow {
                return format!("Still listening, {at}. Your PC is busy, so this goes slowly.");
            }
            let heard = done.saturating_sub(l.from_ms);
            match listen_left(l.total_ms, done, heard, now.saturating_duration_since(l.started), l.remembered) {
                Some(s) => format!("Listening to what's said: {at}, {}", left(s)),
                None => format!("Listening to what's said: {at}"),
            }
        }
        (Stage::Load, _, Some(a)) => {
            if slow {
                return format!(
                    "Still loading {} into memory. A big model takes a few minutes from a slow drive.",
                    a.model
                );
            }
            match a.speed.load_s {
                s if s >= 5.0 => format!("Loading {} into memory (about {} s last time)", a.model, s.round()),
                _ => format!("Loading {} into memory. The first answer is the slowest.", a.model),
            }
        }
        (Stage::Ask, _, Some(a)) => {
            let part = if a.parts > 1 { format!(", part {} of {}", a.part + 1, a.parts) } else { String::new() };
            if let Some(until) = a.waiting {
                let s = until.saturating_duration_since(now).as_secs();
                return format!("The service is busy. Asking {} again in {s} s{part}.", a.model);
            }
            if slow {
                let why = if a.local {
                    "On this PC a model takes a while to read a long video."
                } else {
                    "The service is slow right now."
                };
                return format!("Still waiting for {}{part}. {why}", a.model);
            }
            let doing = match (a.chunks, a.retry) {
                (0, true) => "asked once more, it reads the words first".to_owned(),
                (0, false) => "it reads the words first".to_owned(),
                (_, _) => format!("writing… {} words", a.words),
            };
            let eta = ask_left(a.speed, a.part, a.parts, now.saturating_duration_since(a.since), a.chunks);
            match eta {
                Some(s) => format!("Asking {}{part}: {doing}, {}", a.model, left(s)),
                None => format!("Asking {}{part}: {doing}", a.model),
            }
        }
        (Stage::Check, ..) => "Checking and saving the picks".into(),
        (Stage::Style, ..) => "Measuring the style: when it gets loud and how often the shot changes".into(),
        (Stage::Listen, None, _) => "Getting ready to listen to what's said".into(),
        _ if slow => "Still checking the sound. Your PC is busy, so this goes slowly.".into(),
        _ => "Checking the sound for loud moments".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_watchdog_says_slow_after_a_minute_and_stuck_after_three() {
        let t0 = Instant::now();
        let mut dog = Watchdog::new(t0);
        let at = |s: u64| t0 + Duration::from_secs(s);
        assert_eq!(dog.verdict(at(59)), Verdict::Moving);
        assert_eq!(dog.verdict(at(60)), Verdict::Slow);
        assert_eq!(dog.verdict(at(179)), Verdict::Slow);
        assert_eq!(dog.verdict(at(180)), Verdict::Stuck);
        dog.moved(at(170));
        assert_eq!(dog.verdict(at(180)), Verdict::Moving, "progress resets it");
        dog.moved(at(100));
        assert_eq!(dog.verdict(at(231)), Verdict::Slow, "an older time doesn't move it back");
    }

    #[test]
    fn time_left_comes_from_this_runs_speed_once_measured_else_the_remembered_one() {
        // 33:50 of video, 12:30 heard; 44 s per minute remembered.
        let (total, done) = (2_030_000, 750_000);
        assert_eq!(listen_left(total, done, 10_000, Duration::from_secs(5), 44.0), Some(939), "remembered");
        assert_eq!(listen_left(total, done, 10_000, Duration::from_secs(5), 0.0), None, "nothing to tell");
        // This run: 6 minutes heard in 3 minutes, 30 s a minute.
        assert_eq!(listen_left(total, done, 360_000, Duration::from_secs(180), 44.0), Some(640));
        assert_eq!(left(640), "about 11 min left");
        assert_eq!(left(59), "less than a minute left");
        assert_eq!(left(60), "about 1 min left");
        let ai = Ai { load_s: 40.0, first_s: 20.0, chunks_per_s: 10.0, chunks: 600.0, on_card: None };
        assert_eq!(ask_left(Ai::default(), 0, 2, Duration::ZERO, 0), None);
        assert_eq!(ask_left(ai, 0, 2, Duration::from_secs(5), 0), Some(15 + 60 + 85), "reading, then one more part");
        assert_eq!(ask_left(ai, 1, 2, Duration::from_secs(30), 300), Some(30), "half written, the last part");
        assert_eq!(clock(754_000), "12:34");
        assert_eq!(clock(3_723_000), "1:02:03");
    }

    #[test]
    fn speeds_blend_and_survive_a_restart() {
        assert_eq!(blend(0.0, 30.0), 30.0);
        assert_eq!(blend(40.0, 30.0), 35.0);
        let mut s = Speeds::default();
        s.listen.insert(listen_key("ggml-base.bin", 2), 12.5);
        s.ai.insert(ai_key("ollama", "qwen3:8b"), Ai { load_s: 40.0, ..Ai::default() });
        s.save();
        assert_eq!(Speeds::load(), s);
        std::fs::write(Speeds::path().unwrap(), b"{damaged").unwrap();
        assert_eq!(Speeds::load(), Speeds::default(), "a damaged file is only a guide gone");
        let _ = std::fs::remove_file(Speeds::path().unwrap());
    }

    #[test]
    fn the_percent_follows_the_stages_and_never_reaches_100_early() {
        use Stage::*;
        let all = [Sound, Listen, Load, Ask, Check];
        assert_eq!(percent(&all, Sound, 1.0), 5);
        assert_eq!(percent(&all, Listen, 0.5), 40);
        assert_eq!(percent(&all, Load, 0.0), 75, "loading is part of asking");
        assert_eq!(percent(&all, Check, 1.0), 99);
        assert_eq!(percent(&[Sound, Check], Sound, 0.5), 41, "without the helper the sound is nearly all");
    }

    #[test]
    fn the_plan_and_progress_reach_the_board_and_each_speed_has_its_own_key() {
        use Stage::*;
        let b = Board::new(Vec::new());
        b.plan(vec![Sound, Check]);
        b.frac(0.5);
        let (p, live) = b.render(Instant::now());
        assert_eq!((p, live.stages), (41, vec![Sound, Check]));
        b.frac(7.0);
        assert_eq!(b.lock().frac, 1.0, "held to 0-1");
        assert!(!b.finished());
        b.finish();
        assert!(b.finished());
        // Asking: 5% for sending, 90% over the answer's expected length (600 chunks if never
        // measured), split over the parts; asking is 96% of [Ask, Check].
        let at = |speed: f64, part, parts, chunks| {
            let b = Board::new(vec![Ask, Check]);
            b.asking("m", true, Ai { chunks: speed, ..Ai::default() });
            b.heard(part, parts, &Heard::Writing { words: 0, chunks });
            b.render(Instant::now()).0
        };
        assert_eq!(at(0.0, 0, 1, 0), 4);
        assert_eq!(at(600.0, 1, 2, 300), 72);
        assert_eq!(at(200.0, 0, 1, 100), 48, "the measured length counts");
        assert_eq!(at(600.0, 0, 1, 1_200), 91, "a longer answer than expected stops short");
        let said = |load_s: f64, part, parts, heard: Heard| {
            let b = Board::new(vec![Load, Ask, Check]);
            b.asking("m", true, Ai { load_s, ..Ai::default() });
            b.heard(part, parts, &heard);
            b.render(Instant::now()).1.line
        };
        assert_eq!(said(40.0, 0, 1, Heard::Loading), "Loading m into memory (about 40 s last time)");
        assert_eq!(said(5.0, 0, 1, Heard::Loading), "Loading m into memory (about 5 s last time)");
        assert_eq!(said(4.9, 0, 1, Heard::Loading), "Loading m into memory. The first answer is the slowest.");
        let writing = Heard::Writing { words: 12, chunks: 3 };
        assert_eq!(said(0.0, 1, 2, writing.clone()), "Asking m, part 2 of 2: writing… 12 words");
        assert_eq!(said(0.0, 0, 1, writing), "Asking m: writing… 12 words");
        let sound = Board::new(vec![Sound]);
        assert!(sound.render(Instant::now() + SLOW).1.line.starts_with("Still checking the sound"));
        assert_ne!(listen_key("ggml-base.bin", 2), listen_key("ggml-base.bin", 4));
        assert_ne!(listen_key("ggml-base.bin", 2), listen_key("ggml-small.bin", 2));
        assert_ne!(ai_key("ollama", "qwen3:8b"), ai_key("ollama", "qwen3:4b"));
        assert_ne!(ai_key("ollama", "m"), ai_key("openai", "m"));
    }

    #[test]
    fn a_pc_seen_to_listen_slowly_gets_longer_before_listening_is_stopped() {
        let b = Board::new(vec![Stage::Listen]);
        // 300 s per minute: one 30 s report takes 150 s, so the limit is 450 s, not 180.
        b.listen_piece(600_000, 0, 300_000, 300.0);
        b.render(Instant::now() + STUCK);
        assert!(!b.listening.stop.load(Relaxed), "still listening at 3 minutes");
        b.render(Instant::now() + Duration::from_secs(400));
        assert!(!b.listening.stop.load(Relaxed), "nor at 400 s");
        b.render(Instant::now() + Duration::from_secs(451));
        assert!(b.listening.stop.load(Relaxed), "stopped past 3 reports' time");
    }

    #[test]
    fn the_board_says_what_happens_in_each_stage() {
        use Stage::*;
        let b = Board::new(vec![Sound, Listen, Load, Ask, Check]);
        let now = Instant::now();
        assert_eq!(b.render(now).1.line, "Checking the sound for loud moments");
        let learn = Board::new(vec![Listen]);
        assert_eq!(learn.render(now).1.line, "Getting ready to listen to what's said");
        b.listen_piece(2_030_000, 600_000, 300_000, 44.0);
        b.listening.percent.store(50, Relaxed);
        let (p, live) = b.render(Instant::now());
        assert_eq!(live.line, "Listening to what's said: 12:30 of 33:50, about 16 min left");
        assert_eq!((live.stage, live.slow, p), (Listen, false, 30));
        let later = Instant::now() + SLOW;
        let live = b.render(later).1;
        assert!(live.slow && live.line.starts_with("Still listening, 12:30 of 33:50."), "{}", live.line);
        assert!(!b.listening.stop.load(Relaxed));
        let (_, live) = b.render(Instant::now() + STUCK);
        assert!(live.slow && b.listening.stop.load(Relaxed) && b.listening_stopped(), "stuck: stopped");
        b.listen_piece(2_030_000, 600_000, 300_000, 44.0);
        assert!(!b.listening.stop.load(Relaxed) && !b.listening_stopped(), "asked once more");

        b.asking("qwen3:8b", true, Ai { load_s: 40.0, ..Ai::default() });
        b.heard(1, 4, &Heard::Asking { retry: false });
        b.heard(1, 4, &Heard::Loading);
        let live = b.render(Instant::now()).1;
        assert_eq!((live.stage, live.line.as_str()), (Load, "Loading qwen3:8b into memory (about 40 s last time)"));
        b.heard(1, 4, &Heard::Loaded { ms: 1 });
        assert_eq!(b.render(Instant::now()).1.line, "Asking qwen3:8b, part 2 of 4: it reads the words first");
        b.heard(1, 4, &Heard::Writing { words: 340, chunks: 500 });
        assert_eq!(b.render(Instant::now()).1.line, "Asking qwen3:8b, part 2 of 4: writing… 340 words");
        let live = b.render(Instant::now() + SLOW).1;
        assert_eq!(
            live.line,
            "Still waiting for qwen3:8b, part 2 of 4. On this PC a model takes a while to read a long video."
        );
        b.heard(1, 4, &Heard::Waiting { seconds: 60 });
        let live = b.render(Instant::now() + Duration::from_secs(90)).1;
        assert!(!live.slow && live.line.starts_with("The service is busy."), "a long wait isn't slow: {}", live.line);
        b.heard(1, 4, &Heard::Asking { retry: true });
        assert!(b.render(Instant::now()).1.line.contains("asked once more"));
        b.pause(true);
        let live = b.render(Instant::now() + STUCK).1;
        assert!(!live.slow && live.line.starts_with("Waiting while"), "{}", live.line);
        b.pause(false);
        b.stage(Check);
        assert_eq!(
            b.render(Instant::now()),
            (
                99,
                Live {
                    stages: vec![Sound, Listen, Load, Ask, Check],
                    stage: Check,
                    line: "Checking and saving the picks".into(),
                    slow: false
                }
            )
        );
    }
}
