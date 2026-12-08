//! Finds the big moments of a recording from its sound and markers, and lively talk in videos that
//! are mostly talking (ADR 0018). Pure Rust: the
//! sound levels come from `backsight_encode::media::audio_levels`, the markers from the file's
//! chapters and the clips saved while recording. No pictures, no network, no game reading.

use serde::{Deserialize, Serialize};

/// The time between two sound levels.
pub const STEP_MS: u64 = 500;
/// How far around a moment its "normal" loudness is measured: a minute each way.
const BASELINE_STEPS: usize = 120;
/// Levels at or below this are silence and don't count toward the normal loudness.
const SILENCE_DB: f32 = -90.0;
/// Louder than normal by less than this is ordinary.
const NOTICE_DB: f32 = 3.0;
/// A track this much louder than normal at a moment names it in the reasons.
const REASON_DB: f32 = 4.0;
/// A sound moment must be at least this much louder than normal (weighted) to be offered.
const PICK_DB: f32 = 6.0;
/// A moment must stay loud this many steps (2 s), so a single bang isn't a highlight.
const SMOOTH_STEPS: usize = 4;
/// A moment's edges move to the quietest point at most this many steps (2 s) away, so it doesn't
/// cut into a word or a bang.
const PAUSE_STEPS: u64 = 4;
/// Talk is judged over stretches this many steps long (10 s).
const TALK_STEPS: usize = 20;
/// A step this much below the track's usual level is a pause in the talking.
const TALK_PAUSE_DB: f32 = 12.0;
/// A stretch is talk when at least this share of it isn't a pause.
const TALK_SHARE: f32 = 0.6;
/// Talk this much livelier than the track's usual talk (dB louder plus dB more up and down) is offered.
const LIVELY_DB: f32 = 2.5;
/// The best score lively talk gets: under the weakest loud moment's (5 points per dB, from [`PICK_DB`]).
const LIVELY_BEST: f32 = PICK_DB * 5.0 - 1.0;
/// How long before a loud stretch begins its moment opens. The stretch is found 1.5 s late
/// (excitement holds for 2 s first), so this is about 3.5 s of lead-in.
pub const LEAD_IN_MS: u64 = 5_000;

/// What a sound track holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Everything mixed (the only track without separate tracks).
    Mix,
    /// The game or desktop sound on its own.
    Game,
    /// The microphone on its own.
    Voice,
}

impl Source {
    fn weight(self) -> f32 {
        match self {
            Source::Voice => 1.5,
            Source::Mix | Source::Game => 1.0,
        }
    }

    fn reason(self) -> Reason {
        match self {
            Source::Mix => Reason::Loud,
            Source::Game => Reason::LoudGame,
            Source::Voice => Reason::LoudVoice,
        }
    }
}

/// What each of a Backsight file's `count` audio tracks holds: the mix first, then (with separate
/// tracks) game sound, and the microphone last.
// shortcut: with exactly 2 tracks the second may be the game or the microphone (only one source
// was on); it's counted as game sound. Note the sources at record time if that matters.
pub fn sources(count: usize) -> Vec<Source> {
    match count {
        0 => Vec::new(),
        1 | 2 => [Source::Mix, Source::Game].into_iter().take(count).collect(),
        n => std::iter::once(Source::Mix)
            .chain(std::iter::repeat_n(Source::Game, n - 2))
            .chain([Source::Voice])
            .collect(),
    }
}

/// One sound track's loudness, a level (dBFS) every [`STEP_MS`] from the file's start.
#[derive(Debug, Clone)]
pub struct Track {
    pub source: Source,
    pub levels: Vec<f32>,
}

/// Why a moment was picked, shown to the user in plain words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The user pressed the marker key here.
    Marker,
    /// The user saved a clip here while recording.
    SavedClip,
    /// Everything got louder (one mixed track).
    Loud,
    LoudGame,
    LoudVoice,
    /// Louder, more up-and-down talk than usual: laughs, fast exchanges, excitement.
    LivelyTalk,
}

/// A suggested short: where it starts and ends, how good it looks (0-100) and why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Moment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub score: u32,
    pub reasons: Vec<Reason>,
}

/// What the user wants.
#[derive(Debug, Clone, Copy)]
pub struct Ask {
    /// The length of each short.
    pub length_ms: u64,
    /// At most this many moments.
    pub most: usize,
    /// How long before a loud stretch begins its moment opens: [`LEAD_IN_MS`], or what the user's
    /// favourite shorts of the game do ([`action_onset_ms`]).
    pub lead_ms: u64,
}

/// A moment before it gets its window: when it peaks, how good it is, why.
struct Peak {
    at_ms: u64,
    /// Where the loud stretch around `at_ms` begins; `None` for the user's own picks, which are
    /// pressed after the moment and so open on its build-up.
    onset_ms: Option<u64>,
    score: f32,
    reasons: Vec<Reason>,
}

/// The best moments of a file `duration_ms` long, best first, none overlapping another by more
/// than half: the user's markers and saved clips first, then where the sound gets much louder
/// than its own normal (so a quiet game and a loud one are judged alike). Each moment is
/// `ask.length_ms` long (the whole file if shorter). A marker or saved clip (pressed after the
/// moment) peaks two thirds of the way in, so it opens on the build-up; a loud moment opens just
/// before its loud stretch begins.
pub fn find(tracks: &[Track], markers_ms: &[u64], saved_ms: &[u64], duration_ms: u64, ask: Ask) -> Vec<Moment> {
    if duration_ms == 0 || ask.most == 0 {
        return Vec::new();
    }
    let excited: Vec<(Source, Vec<f32>)> = tracks.iter().map(|t| (t.source, excitement(&t.levels))).collect();
    let steps = excited.iter().map(|(_, e)| e.len()).max().unwrap_or(0);
    let at = |i: usize| -> f32 { excited.iter().map(|(s, e)| s.weight() * e.get(i).copied().unwrap_or(0.0)).sum() };
    let reasons_at = |i: usize| -> Vec<Reason> {
        excited.iter().filter(|(_, e)| e.get(i).is_some_and(|v| *v >= REASON_DB)).map(|(s, _)| s.reason()).collect()
    };

    // The user's own picks.
    let mut peaks: Vec<Peak> = Vec::new();
    for (list, reason, score) in [(markers_ms, Reason::Marker, 100.0), (saved_ms, Reason::SavedClip, 90.0)] {
        for &ms in list.iter().filter(|ms| **ms <= duration_ms) {
            peaks.push(Peak { at_ms: ms, onset_ms: None, score, reasons: vec![reason] });
        }
    }

    // The loudest moments, strongest first, one per window.
    let mut order: Vec<usize> = (0..steps).filter(|&i| at(i) >= PICK_DB).collect();
    order.sort_by(|a, b| at(*b).total_cmp(&at(*a)).then(a.cmp(b)));
    let half = ask.length_ms / 2;
    for i in order {
        let ms = i as u64 * STEP_MS;
        if let Some(near) = peaks.iter_mut().find(|p| p.at_ms.abs_diff(ms) <= half) {
            // The sound backs up a moment already chosen: add its reasons once.
            if near.reasons.iter().all(|r| matches!(r, Reason::Marker | Reason::SavedClip)) {
                near.reasons.extend(reasons_at(i));
            }
            continue;
        }
        if peaks.len() >= ask.most * 3 {
            break;
        }
        // About 5 points per dB louder than normal, at most 80: the user's picks stay on top.
        let score = (at(i) * 5.0).min(80.0);
        let onset = onset(&excited, i);
        peaks.push(Peak { at_ms: ms, onset_ms: Some(onset as u64 * STEP_MS), score, reasons: reasons_at(i) });
    }

    // Lively talk fills in where the sound found little (a podcast never gets loud enough), below
    // the loud moments. Pauses in the talking when the voice has its own track, else in the mix.
    // shortcut: levels can't tell talk from other sound, so busy game sound in a mix can read as
    // lively talk; use voice activity (Silero, already shipped) or words if such picks show up.
    let quiet = tracks.iter().find(|t| t.source == Source::Voice).or(tracks.first()).map_or(&[][..], |t| &t.levels);
    let lively = liveliness(quiet);
    let mut order: Vec<usize> = (0..lively.len()).filter(|&i| lively[i] >= LIVELY_DB).collect();
    order.sort_by(|a, b| lively[*b].total_cmp(&lively[*a]).then(a.cmp(b)));
    for i in order {
        // Talk has no build-up to open on: the moment is centred on its liveliest point.
        let ms = (i as u64 * STEP_MS + ask.length_ms / 6).min(duration_ms);
        // A lively stretch is long: one moment from it.
        if peaks.iter().any(|p| p.at_ms.abs_diff(ms) < ask.length_ms) {
            continue;
        }
        if peaks.len() >= ask.most * 3 {
            break;
        }
        // Always below the weakest loud moment, so lively talk never pushes a fight out.
        let score = (lively[i] * 8.0).min(LIVELY_BEST);
        peaks.push(Peak { at_ms: ms, onset_ms: None, score, reasons: vec![Reason::LivelyTalk] });
    }

    peaks.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.at_ms.cmp(&b.at_ms)));
    let mut out: Vec<Moment> = Vec::new();
    for p in peaks {
        let (start_ms, end_ms) = window(p.at_ms, p.onset_ms, duration_ms, ask.length_ms, ask.lead_ms);
        let (start_ms, end_ms) = (quietest(quiet, start_ms, duration_ms), quietest(quiet, end_ms, duration_ms));
        // Never longer than asked (a 3-minute highlight must stay a short).
        let end_ms = end_ms.min(start_ms + ask.length_ms);
        if out.iter().any(|m| {
            overlap(m.start_ms, m.end_ms, start_ms, end_ms) * 2 > (end_ms - start_ms).min(m.end_ms - m.start_ms)
        }) {
            continue;
        }
        let mut reasons = p.reasons;
        reasons.dedup();
        // "Loud fight" or "You shouted" already says it got loud.
        if reasons.iter().any(|r| matches!(r, Reason::LoudGame | Reason::LoudVoice)) {
            reasons.retain(|r| *r != Reason::Loud);
        }
        out.push(Moment { start_ms, end_ms, score: p.score.round().clamp(0.0, 100.0) as u32, reasons });
        if out.len() == ask.most {
            break;
        }
    }
    out
}

/// When the first loud stretch of a (short) video begins, loud the way [`find`] means it, so in a
/// short someone made it is the lead-in they gave its action (not its loudest point: a clutch
/// short builds to its last kill); `None` when nothing gets loud (music or loud sound throughout).
pub fn action_onset_ms(tracks: &[Track]) -> Option<u64> {
    let excited: Vec<(Source, Vec<f32>)> = tracks.iter().map(|t| (t.source, excitement(&t.levels))).collect();
    let steps = excited.iter().map(|(_, e)| e.len()).max().unwrap_or(0);
    let at = |i: usize| -> f32 { excited.iter().map(|(s, e)| s.weight() * e.get(i).copied().unwrap_or(0.0)).sum() };
    let first = (0..steps).find(|&i| at(i) >= PICK_DB)?;
    Some(onset(&excited, first) as u64 * STEP_MS)
}

/// Where the loud stretch holding step `i` begins, on the tracks loud there (a voice talking
/// before a game-sound fight doesn't stretch it back); a lull of up to [`SMOOTH_STEPS`] steps,
/// which smoothing makes from a single quiet half second, doesn't end it.
fn onset(excited: &[(Source, Vec<f32>)], i: usize) -> usize {
    let loud: Vec<&Vec<f32>> =
        excited.iter().filter(|(_, e)| e.get(i).is_some_and(|v| *v > 0.0)).map(|(_, e)| e).collect();
    let at = |j: usize| loud.iter().any(|e| e.get(j).is_some_and(|v| *v > 0.0));
    let (mut start, mut quiet) = (i, 0);
    for j in (0..i).rev() {
        if at(j) {
            (start, quiet) = (j, 0);
        } else {
            quiet += 1;
            if quiet > SMOOTH_STEPS {
                break;
            }
        }
    }
    start
}

/// `length_ms` around `at_ms`, kept inside the file: two thirds before it, or, for a loud stretch
/// beginning at `onset_ms`, from [`LEAD_IN_MS`] before that (a short loses viewers in its first
/// seconds, so it opens just before the action, not on a long build-up).
fn window(at_ms: u64, onset_ms: Option<u64>, duration_ms: u64, length_ms: u64, lead_ms: u64) -> (u64, u64) {
    if length_ms >= duration_ms {
        return (0, duration_ms);
    }
    let build_up = at_ms.saturating_sub(length_ms * 2 / 3);
    let start = onset_ms.map_or(build_up, |o| o.saturating_sub(lead_ms).max(build_up));
    let start = start.min(duration_ms - length_ms);
    (start, start + length_ms)
}

/// The step boundary within [`PAUSE_STEPS`] of `at_ms` where `levels` are lowest (the nearest of
/// equals), kept inside the file; `at_ms` itself at the file's ends or without levels.
fn quietest(levels: &[f32], at_ms: u64, duration_ms: u64) -> u64 {
    if at_ms == 0 || at_ms >= duration_ms {
        return at_ms;
    }
    let at = at_ms / STEP_MS;
    (at.saturating_sub(PAUSE_STEPS)..=at + PAUSE_STEPS)
        .filter(|&i| i > 0 && i * STEP_MS < duration_ms)
        .filter_map(|i| levels.get(i as usize).map(|l| (i, *l)))
        .min_by(|(a, la), (b, lb)| la.total_cmp(lb).then(a.abs_diff(at).cmp(&b.abs_diff(at))))
        .map_or(at_ms, |(i, _)| i * STEP_MS)
}

fn overlap(a0: u64, a1: u64, b0: u64, b1: u64) -> u64 {
    a1.min(b1).saturating_sub(a0.max(b0))
}

/// How much livelier the talk around each step is than the track's usual talk, in dB (0 when not
/// livelier, or not talk): in the 10 s around it, how much louder the talking is plus how much more
/// it goes up and down from one half second to the next (laughs, fast exchanges and excited voices
/// do both), each the stretch's median (so one bang doesn't count) against the median of the talk
/// stretches a minute either side. A stretch is talk when it's mostly sound with short pauses; steady sound (music,
/// an engine) never goes up and down, so it's never livelier than itself.
fn liveliness(levels: &[f32]) -> Vec<f32> {
    let mut none = vec![0.0; levels.len()];
    let mut sounding: Vec<f32> = levels.iter().copied().filter(|l| *l > SILENCE_DB).collect();
    if sounding.is_empty() || levels.len() < TALK_STEPS {
        return none;
    }
    let mid = sounding.len() / 2;
    let usual = *sounding.select_nth_unstable_by(mid, f32::total_cmp).1;
    let talk = |l: f32| l > usual - TALK_PAUSE_DB;
    let median = |v: &mut Vec<f32>| {
        let mid = v.len() / 2;
        (!v.is_empty()).then(|| *v.select_nth_unstable_by(mid, f32::total_cmp).1)
    };
    // The level and the swing of the talk in each stretch, when it is talk.
    let (mut said, mut swings) = (Vec::with_capacity(TALK_STEPS), Vec::with_capacity(TALK_STEPS));
    let stretches: Vec<Option<(f32, f32)>> = (0..levels.len())
        .map(|i| {
            let from = i.saturating_sub(TALK_STEPS / 2).min(levels.len() - TALK_STEPS);
            let w = &levels[from..from + TALK_STEPS];
            said.clear();
            said.extend(w.iter().copied().filter(|l| talk(*l)));
            if (said.len() as f32) < TALK_SHARE * TALK_STEPS as f32 {
                return None;
            }
            swings.clear();
            swings.extend(w.windows(2).filter(|p| talk(p[0]) && talk(p[1])).map(|p| (p[1] - p[0]).abs()));
            Some((median(&mut said)?, median(&mut swings).unwrap_or(0.0)))
        })
        .collect();
    // Against the talk a minute either side (as `excitement`), so a lasting change (a lobby, then
    // the match; the volume turned up) is the new usual, not lively.
    let (mut levels_near, mut swings_near) = (Vec::new(), Vec::new());
    for (i, out) in none.iter_mut().enumerate() {
        let Some((level, swing)) = stretches[i] else { continue };
        let near = &stretches[i.saturating_sub(BASELINE_STEPS)..(i + BASELINE_STEPS + 1).min(stretches.len())];
        levels_near.clear();
        swings_near.clear();
        for (l, w) in near.iter().flatten() {
            levels_near.push(*l);
            swings_near.push(*w);
        }
        if let (Some(usual_level), Some(usual_swing)) = (median(&mut levels_near), median(&mut swings_near)) {
            *out = (level - usual_level + swing - usual_swing).max(0.0);
        }
    }
    none
}

/// How much louder than its own normal each step is (dB, 0 when ordinary), at least for the 2 s
/// up to it.
/// "Normal" is the median of the non-silent levels a minute either side.
fn excitement(levels: &[f32]) -> Vec<f32> {
    let mut window: Vec<f32> = Vec::with_capacity(2 * BASELINE_STEPS + 1);
    let raw: Vec<f32> = (0..levels.len())
        .map(|i| {
            if levels[i] <= SILENCE_DB {
                return 0.0;
            }
            window.clear();
            let (from, to) = (i.saturating_sub(BASELINE_STEPS), (i + BASELINE_STEPS + 1).min(levels.len()));
            window.extend(levels[from..to].iter().copied().filter(|l| *l > SILENCE_DB));
            let mid = window.len() / 2;
            let normal = *window.select_nth_unstable_by(mid, f32::total_cmp).1;
            (levels[i] - normal - NOTICE_DB).max(0.0)
        })
        .collect();
    (0..raw.len())
        .map(|i| {
            let from = (i + 1).saturating_sub(SMOOTH_STEPS);
            raw[from..=i].iter().copied().fold(f32::INFINITY, f32::min)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASK: Ask = Ask { length_ms: 30_000, most: 5, lead_ms: LEAD_IN_MS };

    /// `minutes` of steady sound at `db`, with `(second, seconds, louder by)` bursts.
    fn levels(minutes: u64, db: f32, bursts: &[(u64, u64, f32)]) -> Vec<f32> {
        let mut v = vec![db; (minutes * 60_000 / STEP_MS) as usize];
        for &(at, len, by) in bursts {
            let from = (at * 1000 / STEP_MS) as usize;
            v[from..from + (len * 1000 / STEP_MS) as usize].iter_mut().for_each(|l| *l += by);
        }
        v
    }

    fn game(levels: Vec<f32>) -> Track {
        Track { source: Source::Game, levels }
    }

    #[test]
    fn a_lull_in_a_fight_or_talk_before_it_doesnt_move_its_start() {
        // A fight from 80 s, a quiet half second at 90 s, loudest at 100 s.
        let mut l = levels(10, -30.0, &[(80, 40, 15.0), (100, 4, 5.0)]);
        l[180] = -30.0;
        let m = &find(&[game(l)], &[], &[], 600_000, ASK)[0];
        assert!((74_000..=80_000).contains(&m.start_ms), "opens just before 80 s, not after the lull: {m:?}");
        // Loud talking right before a game-sound fight at 82 s.
        let t = [
            Track { source: Source::Game, levels: levels(10, -30.0, &[(82, 4, 15.0)]) },
            Track { source: Source::Voice, levels: levels(10, -40.0, &[(60, 21, 7.0)]) },
        ];
        let got = find(&t, &[], &[], 600_000, ASK);
        let fight = got.iter().find(|m| m.reasons.contains(&Reason::LoudGame)).expect("the fight");
        assert!(fight.start_ms >= 75_000, "the talk doesn't pull the fight's start back: {got:?}");
    }

    #[test]
    fn a_loud_fight_is_found_and_opens_just_before_it() {
        let t = [game(levels(20, -30.0, &[(600, 4, 15.0)]))];
        let got = find(&t, &[], &[], 20 * 60_000, ASK);
        assert_eq!(got.len(), 1, "{got:?}");
        let m = &got[0];
        assert!(m.start_ms < 600_000 && m.end_ms > 604_000, "covers the fight: {m:?}");
        let lead = 600_000 - m.start_ms;
        assert!((2_000..=7_000).contains(&lead), "opens just before the fight, not 20 s early: {m:?}");
        assert_eq!(m.end_ms - m.start_ms, 30_000);
        assert_eq!(m.reasons, [Reason::LoudGame]);
    }

    #[test]
    fn quiet_and_loud_games_are_judged_alike() {
        let loud = [game(levels(10, -12.0, &[(200, 4, 12.0), (400, 4, 9.0)]))];
        let quiet = [game(levels(10, -45.0, &[(200, 4, 12.0), (400, 4, 9.0)]))];
        let (a, b) = (find(&loud, &[], &[], 600_000, ASK), find(&quiet, &[], &[], 600_000, ASK));
        assert_eq!(a.len(), 2);
        assert_eq!(a, b);
        assert!(a[0].start_ms < 200_000 && a[0].end_ms > 200_000, "the bigger one first: {a:?}");
    }

    #[test]
    fn steady_sound_and_single_bangs_are_not_highlights() {
        let t = [game(levels(10, -25.0, &[(300, 1, 30.0)]))];
        assert!(find(&t, &[], &[], 600_000, ASK).is_empty(), "a 1 s bang is smoothed away");
        let flat = [game(levels(10, -25.0, &[]))];
        assert!(find(&flat, &[], &[], 600_000, ASK).is_empty());
    }

    #[test]
    fn markers_come_first_and_gather_the_sound_reasons() {
        let t = [
            Track { source: Source::Mix, levels: levels(20, -30.0, &[(300, 4, 15.0), (900, 4, 20.0)]) },
            Track { source: Source::Voice, levels: levels(20, -40.0, &[(300, 4, 15.0)]) },
        ];
        let got = find(&t, &[302_000, 1_100_000], &[], 20 * 60_000, ASK);
        assert_eq!(got.len(), 3, "{got:?}");
        assert_eq!(got[0].score, 100);
        assert_eq!(
            got[0].reasons,
            [Reason::Marker, Reason::LoudVoice],
            "the mix's own reason goes when a track says more"
        );
        assert_eq!((got[1].score, got[1].reasons.as_slice()), (100, [Reason::Marker].as_slice()), "a quiet marker");
        assert!(got[2].start_ms < 900_000 && got[2].score < 100, "the louder sound, after the markers");
    }

    #[test]
    fn saved_clips_count_just_below_markers() {
        let t = [game(levels(10, -30.0, &[]))];
        let got = find(&t, &[100_000], &[400_000], 600_000, ASK);
        assert_eq!(
            got.iter().map(|m| (m.score, m.reasons[0])).collect::<Vec<_>>(),
            [(100, Reason::Marker), (90, Reason::SavedClip)]
        );
    }

    #[test]
    fn close_moments_become_one_and_the_count_is_kept() {
        let t = [game(levels(10, -30.0, &[(100, 4, 15.0), (108, 4, 14.0)]))];
        assert_eq!(find(&t, &[], &[], 600_000, ASK).len(), 1);
        let many: Vec<(u64, u64, f32)> = (0..9).map(|k| (40 + k * 60, 4, 12.0 + k as f32)).collect();
        let t = [game(levels(10, -30.0, &many))];
        let got = find(&t, &[], &[], 600_000, ASK);
        assert_eq!(got.len(), 5);
        assert!(got.windows(2).all(|w| w[0].score >= w[1].score), "best first: {got:?}");
    }

    #[test]
    fn the_action_of_a_short_begins_where_it_first_gets_loud() {
        // 45 s at -30 dB, loud from 12 s to 20 s, louder still from 38 s to 44 s (the last kill).
        let t = [game(levels(1, -30.0, &[(12, 8, 10.0), (38, 6, 16.0)])[..90].to_vec())];
        let onset = action_onset_ms(&t).unwrap();
        assert!((11_000..=14_000).contains(&onset), "{onset}");
        assert_eq!(action_onset_ms(&[game(levels(1, -30.0, &[]))]), None, "never loud");
    }

    #[test]
    fn windows_stay_inside_the_file() {
        assert_eq!(window(5_000, None, 600_000, 30_000, LEAD_IN_MS), (0, 30_000));
        assert_eq!(window(599_000, None, 600_000, 30_000, LEAD_IN_MS), (570_000, 600_000));
        assert_eq!(window(100_000, None, 20_000, 30_000, LEAD_IN_MS), (0, 20_000), "a short file is one moment");
        assert_eq!(
            window(100_000, Some(95_000), 600_000, 30_000, LEAD_IN_MS),
            (90_000, 120_000),
            "just before the loud part"
        );
        assert_eq!(
            window(100_000, Some(40_000), 600_000, 30_000, LEAD_IN_MS),
            (80_000, 110_000),
            "a long loud stretch still keeps its loudest point"
        );
        assert_eq!(window(599_000, Some(598_000), 600_000, 30_000, LEAD_IN_MS), (570_000, 600_000), "inside the file");
        assert_eq!(window(100_000, Some(95_000), 600_000, 30_000, 2_000), (93_000, 123_000), "a learned lead-in");
        let t = [game(levels(1, -30.0, &[]))];
        assert_eq!(find(&t, &[90_000], &[], 60_000, ASK), [], "a marker past the end is ignored");
        assert!(find(&[], &[], &[], 0, ASK).is_empty());
    }

    #[test]
    fn silence_doesnt_lower_the_normal() {
        // A quiet start (game loading) then steady play: the play isn't "louder than normal".
        let mut v = vec![-100.0; 240];
        v.extend(vec![-25.0; 960]);
        assert!(find(&[game(v)], &[], &[], 600_000, ASK).is_empty());
    }

    #[test]
    fn pauses_never_make_a_moment_longer_than_asked() {
        let mut l = levels(10, -30.0, &[(300, 5, 15.0)]);
        let ask = Ask { length_ms: 180_000, most: 1, lead_ms: LEAD_IN_MS };
        let m = find(&[game(l.clone())], &[], &[], 600_000, ask)[0].clone();
        // Quiet points 2 s outside both edges pull them apart.
        l[(m.start_ms / STEP_MS - 4) as usize] = -80.0;
        l[(m.end_ms / STEP_MS + 4) as usize] = -80.0;
        let wider = &find(&[game(l)], &[], &[], 600_000, ask)[0];
        assert_eq!(wider.start_ms, m.start_ms - 2_000, "the start still moves to its pause");
        assert_eq!(wider.end_ms - wider.start_ms, 180_000, "but the moment stays 3 minutes");
    }

    #[test]
    fn edges_move_to_a_nearby_pause() {
        let mut l = vec![-20.0; 40];
        l[13] = -60.0; // a pause 1.5 s after 5 s
        l[30] = -50.0; // and one 3 s from 15 s: too far
        assert_eq!(quietest(&l, 5_000, 20_000), 6_500);
        assert_eq!(quietest(&l, 15_000, 20_000), 15_000, "nothing quieter near: stays (nearest of equals)");
        assert_eq!(quietest(&l, 0, 20_000), 0, "the file's start stays");
        assert_eq!(quietest(&l, 20_000, 20_000), 20_000, "the file's end stays");
        assert_eq!(quietest(&[], 5_000, 20_000), 5_000, "no levels: stays");
        let mut late = vec![-20.0; 40];
        late[38] = -90.0;
        late[39] = -95.0;
        assert_eq!(quietest(&late, 18_500, 19_500), 19_000, "never at or past the end");
        let mut early = vec![-20.0; 40];
        early[0] = -90.0;
        assert_eq!(quietest(&early, 1_000, 20_000), 1_000, "never moved to the file's start");
    }

    /// `minutes` of talk: a level near `db` every step, varying by up to `swing` dB either way, and
    /// a pause (40 dB quieter) one step in four; `(second, seconds, louder by, swing, pauses)` change
    /// a part.
    fn talk(minutes: u64, db: f32, swing: f32, parts: &[(u64, u64, f32, f32, bool)]) -> Vec<f32> {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 2001) as f32 / 1000.0 - 1.0
        };
        let steps = (minutes * 60_000 / STEP_MS) as usize;
        (0..steps)
            .map(|i| {
                let ms = i as u64 * STEP_MS;
                let part = parts.iter().find(|p| (p.0 * 1000..(p.0 + p.1) * 1000).contains(&ms));
                let (louder, swing, pauses) = part.map_or((0.0, swing, true), |p| (p.2, p.3, p.4));
                let level = db + louder + swing * noise();
                if pauses && i % 4 == 3 { level - 40.0 } else { level }
            })
            .collect()
    }

    #[test]
    fn lively_talk_is_found_in_a_video_that_is_only_talking() {
        // A 20-minute podcast: a laugh-filled, excited minute at 10:00, fast back-and-forth at 15:00.
        let levels = talk(20, -24.0, 2.0, &[(600, 30, 3.0, 5.0, true), (900, 30, 0.0, 6.0, false)]);
        let got = find(&[Track { source: Source::Mix, levels }], &[], &[], 20 * 60_000, ASK);
        assert!(got.len() >= 2, "{got:?}");
        assert!(got.iter().all(|m| m.reasons == [Reason::LivelyTalk] && m.score < 30), "{got:?}");
        // Mostly inside the lively part.
        let covers = |at: u64| {
            got.iter()
                .position(|m| overlap(m.start_ms, m.end_ms, at * 1000, (at + 30) * 1000) * 2 > m.end_ms - m.start_ms)
        };
        assert_eq!(covers(600), Some(0), "the liveliest minute first: {got:?}");
        assert_eq!(covers(900), Some(1), "then the fast exchange: {got:?}");
    }

    #[test]
    fn even_talk_and_steady_sound_are_not_lively() {
        let even = [Track { source: Source::Mix, levels: talk(20, -24.0, 2.0, &[]) }];
        assert_eq!(find(&even, &[], &[], 20 * 60_000, ASK), [], "nothing stands out: nothing offered");
        assert!(liveliness(&levels(10, -25.0, &[])).iter().all(|l| *l == 0.0), "steady sound");
        assert!(liveliness(&[-30.0; 5]).iter().all(|l| *l == 0.0), "too short to judge");
        assert!(liveliness(&[-100.0; 100]).iter().all(|l| *l == 0.0), "silence");
        // 12 minutes of steady noise, then 8 minutes 5 dB louder (the volume turned up): no talk.
        let noise = talk(20, -30.0, 1.0, &[(720, 480, 5.0, 1.0, false), (0, 720, 0.0, 1.0, false)]);
        assert!(noise[..10].iter().all(|l| *l > -32.0), "no pauses");
        assert_eq!(find(&[Track { source: Source::Mix, levels: noise }], &[], &[], 20 * 60_000, ASK), []);
    }

    #[test]
    fn markers_and_loud_moments_stay_above_lively_talk() {
        let mut voice = talk(20, -30.0, 2.0, &[(600, 30, 3.0, 5.0, true)]);
        voice[300 * 2..304 * 2].fill(-10.0); // a shout at 5:00
        let t = [game(levels(20, -30.0, &[])), Track { source: Source::Voice, levels: voice }];
        let got = find(&t, &[1_000_000], &[], 20 * 60_000, ASK);
        let reasons: Vec<_> = got.iter().map(|m| m.reasons[0]).collect();
        assert_eq!(reasons, [Reason::Marker, Reason::LoudVoice, Reason::LivelyTalk], "{got:?}");
        assert!(got[2].start_ms <= 615_000 && 615_000 < got[2].end_ms, "{got:?}");
        // The weakest fight that counts (just past PICK_DB) still beats the liveliest talk.
        let voice = talk(20, -30.0, 2.0, &[(600, 30, 6.0, 8.0, true)]);
        let t = [game(levels(20, -30.0, &[(300, 4, 9.5)])), Track { source: Source::Voice, levels: voice }];
        let got = find(&t, &[], &[], 20 * 60_000, Ask { length_ms: 30_000, most: 1, lead_ms: LEAD_IN_MS });
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].reasons, [Reason::LoudGame], "{got:?}");
        let both = find(&t, &[], &[], 20 * 60_000, ASK);
        assert!(
            both.len() == 2 && both[1].reasons == [Reason::LivelyTalk] && both[1].score < both[0].score,
            "{both:?}"
        );
    }

    #[test]
    fn scores_come_out_exactly() {
        // 12 dB over normal is 9 dB of excitement: 45 points, half again for the voice.
        let burst = levels(10, -30.0, &[(200, 4, 12.0)]);
        let score = |source| find(&[Track { source, levels: burst.clone() }], &[], &[], 600_000, ASK)[0].score;
        assert_eq!((score(Source::Game), score(Source::Voice)), (45, 68));
        // Lively talk: 8 points per dB, at most 29.
        let a = talk(20, -24.0, 2.0, &[(600, 30, 3.0, 5.0, true), (900, 30, 0.0, 6.0, false)]);
        let got = find(&[Track { source: Source::Mix, levels: a }], &[], &[], 20 * 60_000, ASK);
        assert_eq!(got.iter().map(|m| m.score).collect::<Vec<_>>(), [29, 22]);
        assert!(
            find(
                &[game(burst.clone())],
                &[100_000],
                &[],
                600_000,
                Ask { length_ms: 30_000, most: 0, lead_ms: LEAD_IN_MS }
            )
            .is_empty()
        );
    }

    #[test]
    fn close_markers_are_one_moment_and_far_ones_two() {
        let flat = [game(levels(10, -30.0, &[]))];
        let count = |markers: &[u64]| find(&flat, markers, &[], 600_000, ASK).len();
        assert_eq!(count(&[100_000, 105_000]), 1, "mostly the same 30 s");
        assert_eq!(count(&[100_000, 115_000]), 2, "overlapping by exactly half");
        assert_eq!(count(&[100_000, 125_000]), 2, "overlapping a little");
        // A pause shortens one of them to 29 s: then exactly half (15 s) is more than half of it.
        for dip in [162, 248] {
            let mut l = levels(10, -30.0, &[]);
            l[dip] = -80.0;
            assert_eq!(find(&[game(l)], &[100_000, 115_000], &[], 600_000, ASK).len(), 1, "{dip}");
        }
        // A loud moment 40 s from a marker is its own moment.
        let t = [game(levels(10, -30.0, &[(140, 4, 15.0)]))];
        assert_eq!(find(&t, &[100_000], &[], 600_000, ASK).len(), 2);
    }

    #[test]
    fn a_loud_stretch_starts_where_its_own_tracks_got_loud() {
        let e = |game: &[f32], voice: &[f32]| vec![(Source::Game, game.to_vec()), (Source::Voice, voice.to_vec())];
        // The voice was loud before; the game only from step 5.
        assert_eq!(onset(&e(&[0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 5.0], &[3.0, 3.0, 3.0, 3.0, 3.0, 0.0, 0.0]), 6), 5);
        // A lull of five steps ends the stretch; one of four doesn't.
        assert_eq!(onset(&e(&[5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 5.0], &[0.0; 8]), 7), 6);
        assert_eq!(onset(&e(&[5.0, 0.0, 0.0, 0.0, 0.0, 5.0, 5.0], &[0.0; 7]), 6), 0);
    }

    #[test]
    fn silence_and_later_changes_dont_set_the_normal() {
        // A 4 s sound between minutes at exactly the silence level: nothing to compare it with.
        let mut v = vec![SILENCE_DB; 200];
        v.extend([-20.0; 8]);
        v.extend([SILENCE_DB; 200]);
        let got = find(&[game(v)], &[], &[], 204_000, ASK);
        assert!(got.is_empty(), "{got:?}");
        // A fight in a quiet first part, everything louder from 5:00: the later part doesn't hide it.
        let mut v = levels(5, -40.0, &[(200, 4, 12.0)]);
        v.extend(levels(15, -10.0, &[]));
        let got = find(&[game(v)], &[], &[], 20 * 60_000, ASK);
        assert!(got.iter().any(|m| m.start_ms < 200_000 && 200_000 < m.end_ms), "{got:?}");
    }

    /// A part of [`patterned`] talk: its steps and which of them are pauses.
    type Part = (usize, usize, fn(usize) -> bool);

    /// 10 minutes of talk at -24 dB going 1 dB up and down, a pause one step in four, with `parts`
    /// of louder talk (-20 dB, going 4 dB up and down) paused where `pause(step)` says.
    fn patterned(parts: &[Part]) -> Vec<f32> {
        (0..1200)
            .map(|i| {
                let part = parts.iter().find(|p| (p.0..p.1).contains(&i));
                let (level, swing, pause) = part.map_or((-24.0, 1.0, i % 4 == 3), |p| (-20.0, 4.0, (p.2)(i)));
                if pause {
                    -64.0
                } else if i % 2 == 0 {
                    level + swing
                } else {
                    level - swing
                }
            })
            .collect()
    }

    #[test]
    fn talk_needs_three_fifths_sound_and_is_judged_around_itself() {
        // Livelier talk with 12 steps in 20 sounding is talk; with 11 it isn't.
        let l = liveliness(&patterned(&[(300, 360, |i| i % 5 >= 3), (800, 860, |i| i % 20 < 9)]));
        assert!(l[330] > 0.0 && l[830] == 0.0, "{} {}", l[330], l[830]);
        assert!(l[315] > 0.0, "judged on the 10 s around it: {}", l[315]);
        // From 3:20 on, all the talk is livelier: the new usual, so only the first lively part stands out.
        let l = liveliness(&patterned(&[(200, 260, |i| i % 4 == 3), (400, 1200, |i| i % 4 == 3)]));
        assert!(l[230] > 0.0 && l[800] == 0.0, "{} {}", l[230], l[800]);
    }

    #[test]
    fn tracks_are_named_by_count() {
        assert_eq!(sources(1), [Source::Mix]);
        assert_eq!(sources(2), [Source::Mix, Source::Game]);
        assert_eq!(sources(3), [Source::Mix, Source::Game, Source::Voice]);
        assert_eq!(sources(4), [Source::Mix, Source::Game, Source::Game, Source::Voice]);
        assert_eq!(sources(5), [Source::Mix, Source::Game, Source::Game, Source::Game, Source::Voice]);
        assert!(sources(0).is_empty());
    }
}
