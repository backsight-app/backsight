//! Titles from the first words said in a pick (the highlights sheet's default titles), read in a
//! process of its own at background priority (`backsight.exe --first-words <file> <ranges>`), so
//! the window never waits on Whisper and the replay buffer keeps the CPU. The app runs one at a
//! time per video, waits while you record and stops it when the sheet closes.

use crate::system;
use std::{
    io::{self, BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, Stdio},
};

/// The start mode that reads the first words of each pick.
pub const CHILD_FLAG: &str = "--first-words";
/// One answer line: `TITLE <row> <title>`.
const TITLE: &str = "TITLE ";
/// Only the start of each pick is read: the first words are there, and it keeps the job short.
// shortcut: a pick whose first 12 s are silent gets no title, read the whole pick if users miss them.
const READ_MS: u64 = 12_000;
/// A title is at most this many words and characters.
const MOST_WORDS: usize = 8;
const MOST_CHARS: usize = 60;
/// Sounds people make before the words, left off the front of a title.
const FILLERS: &[&str] = &["um", "umm", "uh", "uhh", "uhm", "erm", "er", "hmm", "mm", "ah"];

/// Whether this PC can read words at all (captions downloaded, a processor that runs them).
pub fn possible() -> bool {
    backsight_captions::cpu_supported()
        && backsight_captions::model::dir().is_ok_and(|m| backsight_captions::model::installed(&m))
}

/// Starts reading the first words of each of `ranges` (ms) of `video`, spoken in `language` (the setting); ended with Backsight even
/// if Backsight crashes. Read its answer with [`answer`].
pub fn spawn(exe: &Path, video: &Path, ranges: &[(u64, u64)], language: &str) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let list = ranges.iter().map(|(s, e)| format!("{s}-{e}")).collect::<Vec<_>>().join(",");
    let child = Command::new(exe)
        .arg(CHILD_FLAG)
        .arg(video)
        .arg(list)
        .arg(language)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(BELOW_NORMAL_PRIORITY_CLASS | CREATE_NO_WINDOW)
        .spawn()?;
    crate::job::kill_on_exit(&child);
    Ok(child)
}

/// The title for each of `rows` picks from the process's output (until it ends or is killed),
/// `None` where nothing is said.
pub fn answer(stdout: impl Read, rows: usize) -> Vec<Option<String>> {
    let mut titles = vec![None; rows];
    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
        if let Some((row, title)) = line.strip_prefix(TITLE).and_then(|l| l.split_once(' '))
            && let Some(slot) = row.parse::<usize>().ok().and_then(|r| titles.get_mut(r))
        {
            *slot = Some(title.trim_end().to_owned());
        }
    }
    titles
}

/// `backsight.exe --first-words <file> <start-end,…> <language>`: prints `TITLE <row> <title>` for each pick
/// something is said in. The picks' sound is read as one piece, so the models load once.
/// Returns the exit code.
pub fn child_process() -> i32 {
    let _background = system::background_mode();
    let args: Vec<String> = std::env::args().skip(2).collect();
    let [video, list, language] = args.as_slice() else { return 2 };
    let video = Path::new(video);
    let Ok(models) = backsight_captions::model::dir() else { return 1 };
    let tracks = backsight_encode::media::probe(video).map_or(0, |i| i.audio_tracks as usize);
    let track = crate::shorts::speech_track(tracks);
    // Names spelled the way earlier videos of the game did (titles never feed the bank back).
    let names = crate::knowledge::brief(video).name_list();
    // Each pick on its own: joined with silence between, Whisper's timing drifts across the joins
    // and words land in the wrong pick. shortcut: the model loads once per pick (a few seconds
    // each, in the background), load it once if sheets with many rows feel slow.
    for (row, range) in list.split(',').enumerate() {
        let Some((s, e)) =
            range.split_once('-').and_then(|(s, e)| Some((s.parse::<u64>().ok()?, e.parse::<u64>().ok()?)))
        else {
            continue;
        };
        let audio = match backsight_encode::media::read_speech_range(video, track, (s, e.min(s + READ_MS))) {
            Ok(piece) => piece,
            Err(e) => {
                tracing::warn!("titles: sound of {} not read: {e}", video.display());
                continue;
            }
        };
        let said = match backsight_captions::words_in(video, &audio, &models, language, false, &names) {
            Ok(said) => said,
            Err(e) => {
                tracing::warn!("titles: words of {} not read: {e}", video.display());
                return 1;
            }
        };
        let text: Vec<String> = backsight_captions::cues::cues(&said).into_iter().map(|c| c.lines.join(" ")).collect();
        if let Some(title) = title_from(&text.join(" ")) {
            println!("{TITLE}{row} {title}");
        }
    }
    0
}

/// A short, clean title from what was said: sound tags and leading "um"s off, up to the first
/// sentence's end, at most [`MOST_WORDS`] words and [`MOST_CHARS`] characters, first letter
/// capital. `None` when no word is left.
pub fn title_from(said: &str) -> Option<String> {
    // Sound tags (`[Music]`, `(laughs)`, `*sigh*`, `♪`) and line breaks out.
    let mut text = String::new();
    let mut inside: Option<char> = None;
    for c in said.chars() {
        match (inside, c) {
            (None, '[') => inside = Some(']'),
            (None, '(') => inside = Some(')'),
            (None, '*') => inside = Some('*'),
            (None, '♪') => {}
            (Some(close), c) if c == close => inside = None,
            (Some(_), _) => {}
            (None, c) => text.push(if c.is_whitespace() { ' ' } else { c }),
        }
    }
    let bare = |w: &str| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    let text =
        text.split_whitespace().skip_while(|w| FILLERS.contains(&bare(w).as_str())).collect::<Vec<_>>().join(" ");
    // Up to the first sentence's end, keeping it: `.` `!` `?` before a space or the end (not "3.5"),
    // and the full-width ends of languages written without spaces anywhere.
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let end = chars.iter().enumerate().find_map(|(k, &(i, c))| {
        let before_space = chars.get(k + 1).is_none_or(|&(_, n)| n.is_whitespace());
        (matches!(c, '。' | '！' | '？') || (matches!(c, '.' | '!' | '?' | '…') && before_space))
            .then_some(i + c.len_utf8())
    });
    let sentence = &text[..end.unwrap_or(text.len())];
    let mut title = String::new();
    for w in sentence.split_whitespace().take(MOST_WORDS) {
        let room = MOST_CHARS.saturating_sub(title.chars().count() + usize::from(!title.is_empty()));
        if w.chars().count() > room {
            // A first word longer than a title (a language without spaces): cut it.
            if title.is_empty() {
                title.extend(w.chars().take(MOST_CHARS));
            }
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(w);
    }
    let title = title.trim_end_matches(|c: char| {
        matches!(c, '.' | ',' | ';' | ':' | '-' | '…' | '—' | '。' | '、' | '，') || c.is_whitespace()
    });
    if !title.chars().any(char::is_alphanumeric) {
        return None;
    }
    let mut chars = title.chars();
    let first = chars.next()?;
    Some(first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_the_first_sentence_cleaned_up() {
        assert_eq!(
            title_from(" um, uh no way he's still alive! Get him.").as_deref(),
            Some("No way he's still alive!")
        );
        assert_eq!(title_from("[Music] okay we push now. Go go go").as_deref(), Some("Okay we push now"));
        assert_eq!(title_from("(laughs) did you see that?").as_deref(), Some("Did you see that?"));
        assert_eq!(
            title_from("so we go left and then we wait for them by the big door and then").as_deref(),
            Some("So we go left and then we wait"),
            "at most eight words"
        );
        assert_eq!(title_from("Ich habe ihn erwischt.").as_deref(), Some("Ich habe ihn erwischt"));
        assert_eq!(title_from("élan, ").as_deref(), Some("Élan"));
        assert_eq!(title_from("it costs 3.5 coins. Buy it").as_deref(), Some("It costs 3.5 coins"));
    }

    #[test]
    fn languages_without_spaces_get_a_title() {
        assert_eq!(title_from("我们赢了。太好了").as_deref(), Some("我们赢了"));
        assert_eq!(title_from("やった！すごい").as_deref(), Some("やった！"));
        let long = title_from(&"长".repeat(100)).unwrap();
        assert_eq!(long.chars().count(), MOST_CHARS, "an over-long first word is cut, not dropped");
    }

    #[test]
    fn nothing_said_is_no_title() {
        for said in ["", "   ", "[BLANK_AUDIO]", "♪ ♪", "um... uh.", "*sigh*", "..."] {
            assert_eq!(title_from(said), None, "{said:?}");
        }
    }

    #[test]
    fn a_title_fills_up_to_sixty_characters() {
        // Twelve characters each: four fit (4 × 12 + 3 spaces = 51), five would be 64.
        let t = title_from(&"abcdefghijkl ".repeat(6)).unwrap();
        assert_eq!(t.chars().count(), 51, "{t}");
        // A first word of exactly 60 fits (no space before it is counted).
        assert_eq!(title_from(&"x".repeat(MOST_CHARS)).unwrap().chars().count(), MOST_CHARS);
        assert_eq!(title_from(&format!("{} ab", "x".repeat(57))).unwrap().chars().count(), 60);
    }

    #[test]
    fn answers_are_read_by_row() {
        let out = "noise\nTITLE 2 Third one\nTITLE 9 out of range\nTITLE 0 First\n";
        assert_eq!(answer(out.as_bytes(), 3), vec![Some("First".into()), None, Some("Third one".into())]);
    }
}
