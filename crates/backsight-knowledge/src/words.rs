//! Words said: the plain form phrases are compared in, the phrases that may be a game's voice
//! lines, names for the caption model's starting prompt, and which captions are a known voice line.

/// A voice line is at least this many words long, and at most this many (longer sentences are
/// the player talking).
pub const LINE_WORDS: (usize, usize) = (3, 12);
/// A phrase is a voice line once heard in this many videos of one game.
pub const VOICE_VIDEOS: usize = 3;
/// The starting prompt the caption model gets stays under this many characters: whisper reads at
/// most 224 tokens of it, and a game's names take about 3 characters a token, so about 150 tokens.
pub const PROMPT_CHARS: usize = 450;
/// Words that are capitalised in the middle of a sentence without being a name.
const NOT_NAMES: &[&str] = &["God", "Okay", "Yeah", "Bro", "Dude", "Man", "Mom", "Dad", "Sir", "Mister"];

/// The words of `text` as compared: lowercase letters and digits of any script, apostrophes kept
/// inside a word, everything else between words.
pub fn words(text: &str) -> Vec<String> {
    // Lowercase first: some capitals lowercase to a letter and a mark ("İ" to "i" and a dot above),
    // and splitting after would change a plain phrase when it is made plain again.
    text.to_lowercase()
        .split(|c: char| !(c.is_alphanumeric() || c == '\'' || c == '\u{2019}'))
        .map(|w| w.replace('\u{2019}', "'").trim_matches('\'').to_owned())
        .filter(|w| !w.is_empty())
        .collect()
}

/// `text` as compared ([`words`], one space apart).
pub fn normalise(text: &str) -> String {
    words(text).join(" ")
}

/// The phrase one sentence said is, when it is long enough to be a voice line ([`LINE_WORDS`]).
pub fn phrase(sentence: &str) -> Option<String> {
    let w = words(sentence);
    (LINE_WORDS.0..=LINE_WORDS.1).contains(&w.len()).then(|| w.join(" "))
}

/// The names in `sentences` (each one sentence or caption line): words written with a capital
/// in the middle of a sentence, letters only, 3 or more of them, not all capitals, each once.
pub fn names<'a>(sentences: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in sentences {
        let mut after_end = true;
        for token in s.split_whitespace() {
            let word = token.trim_matches(|c: char| !c.is_alphanumeric());
            let starts = after_end;
            after_end = token.ends_with(['.', '!', '?']);
            let mut chars = word.chars();
            let capital = chars.next().is_some_and(char::is_uppercase);
            let name = !starts
                && capital
                && word.chars().count() >= 3
                && word.chars().all(char::is_alphabetic)
                && chars.any(char::is_lowercase)
                && !NOT_NAMES.contains(&word);
            if name && !out.iter().any(|n| n == word) {
                out.push(word.to_owned());
            }
        }
    }
    out
}

/// Whisper's starting prompt: `base` and as many of `names` (strongest first) as fit in
/// [`PROMPT_CHARS`]. No names: `base` as it is.
pub fn prompt(base: &str, names: &[String]) -> String {
    let mut out = base.to_owned();
    let mut added = 0;
    for n in names {
        let piece = if added == 0 { format!(" {n}") } else { format!(", {n}") };
        if out.len() + piece.len() + 1 > PROMPT_CHARS {
            break;
        }
        out.push_str(&piece);
        added += 1;
    }
    if added > 0 {
        out.push('.');
    }
    out
}

/// Which of `said` (captions or single words, in order) are inside a known voice line `lines`
/// (normalised phrases), and how many times a line was heard. A caption is left out only when
/// every word of it is part of a voice line.
pub fn voice_lines_in(said: &[&str], lines: &[String]) -> (Vec<bool>, usize) {
    let mut flat: Vec<(usize, String)> = Vec::new();
    for (i, s) in said.iter().enumerate() {
        flat.extend(words(s).into_iter().map(|w| (i, w)));
    }
    let mut covered = vec![false; flat.len()];
    let mut heard = 0;
    for line in lines {
        let line: Vec<&str> = line.split(' ').filter(|w| !w.is_empty()).collect();
        if line.is_empty() || line.len() > flat.len() {
            continue;
        }
        let mut at = 0;
        while at + line.len() <= flat.len() {
            if flat[at..at + line.len()].iter().zip(&line).all(|((_, w), l)| w == l) {
                covered[at..at + line.len()].iter_mut().for_each(|c| *c = true);
                heard += 1;
                at += line.len();
            } else {
                at += 1;
            }
        }
    }
    let mut drop = vec![false; said.len()];
    let mut any = vec![false; said.len()];
    let mut all = vec![true; said.len()];
    for ((i, _), c) in flat.iter().zip(&covered) {
        any[*i] = true;
        all[*i] &= *c;
    }
    for i in 0..said.len() {
        drop[i] = any[i] && all[i];
    }
    (drop, heard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_are_compared_without_case_or_punctuation() {
        assert_eq!(normalise("  Watch   OUT, I'm  here! "), "watch out i'm here");
        assert_eq!(normalise("Don\u{2019}t 'quote' me"), "don't quote me");
        assert_eq!(normalise("Ça marche — 勝った"), "ça marche 勝った");
        assert_eq!(phrase("Get out of my way!").as_deref(), Some("get out of my way"));
        assert_eq!(phrase("Nice shot"), None, "two words: too short");
        assert_eq!(phrase(&"word ".repeat(13)), None, "too long: the player talking");
        assert_eq!(normalise("..."), "");
        // Found by fuzzing: plain stays plain, also for a capital that lowercases to two characters.
        let plain = normalise("Aİ dbb db dbd");
        assert_eq!(normalise(&plain), plain);
    }

    #[test]
    fn names_are_capitalised_inside_a_sentence() {
        let n = names(["Then Jett went in. Sova saw her", "I told Reyna, okay? OK God", "Jett again", "NASA rocks"]);
        assert_eq!(n, ["Jett", "Reyna"], "not at a sentence's start, not God, not all capitals, each once");
        assert!(names(["the Big3 won", "an X here"]).is_empty(), "letters only, 3 or more");
    }

    #[test]
    fn the_prompt_takes_names_until_it_is_full() {
        assert_eq!(prompt("A Backsight clip of Valorant.", &[]), "A Backsight clip of Valorant.", "unchanged");
        assert_eq!(prompt("A Backsight clip.", &["Jett".into(), "Sova".into()]), "A Backsight clip. Jett, Sova.");
        let many: Vec<String> = (0..200).map(|i| format!("Name{i}")).collect();
        let p = prompt("A Backsight clip.", &many);
        assert!(p.len() <= PROMPT_CHARS && p.len() > PROMPT_CHARS - 12 && p.ends_with('.'), "{}", p.len());
        // " Jett." takes 6 characters: it fits a base 6 short of the limit, not one 5 short.
        let exact = "x".repeat(PROMPT_CHARS - 6);
        assert_eq!(prompt(&exact, &["Jett".into()]).len(), PROMPT_CHARS);
        assert_eq!(prompt(&format!("{exact}x"), &["Jett".into()]), format!("{exact}x"));
    }

    #[test]
    fn a_voice_line_is_found_across_captions_and_words() {
        let lines = vec!["get out of my way".to_owned()];
        let said = ["Okay.", "Get", "out", "of", "my", "way!", "nice"];
        let (drop, heard) = voice_lines_in(&said, &lines);
        assert_eq!(drop, [false, true, true, true, true, true, false]);
        assert_eq!(heard, 1);
        let (drop, heard) = voice_lines_in(&["get out of my way get out", "of my way now"], &lines);
        assert_eq!((drop, heard), (vec![true, false], 2), "a caption with other words in it stays");
        assert_eq!(voice_lines_in(&["Get out of my way."], &lines), (vec![true], 1));
        assert_eq!(voice_lines_in(&["get out"], &lines), (vec![false], 0), "half a line is the player");
        assert_eq!(voice_lines_in(&["...", "x"], &[String::new()]), (vec![false, false], 0));
    }
}
