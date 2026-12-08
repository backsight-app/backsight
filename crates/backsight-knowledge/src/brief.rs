//! The brief for one video: what the bank knows of its game, as rules applied in code and as a
//! short note for the AI helper, sized to the model's text room. An empty bank gives an empty brief.

use crate::{Bank, Strong, Used, game_subject, kinds};

/// The note is at most this many words.
pub const MOST_WORDS: usize = 400;
/// The least text room (tokens) Backsight gives a model on this PC (Ollama's `num_ctx`); it grows
/// with the question, so the note is sized for the least.
pub const OLLAMA_CTX: u64 = 8_192;

/// The words the note may have for a model reading `num_ctx` tokens (`None`: an online one):
/// [`MOST_WORDS`], and at most 5 % of the text room at about 3.3 tokens a word.
pub fn words_for(num_ctx: Option<u64>) -> usize {
    num_ctx.map_or(MOST_WORDS, |ctx| ((ctx as f64 * 0.05 / 3.3) as usize).min(MOST_WORDS))
}

/// What the bank knows of one game.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Brief {
    pub voice_lines: Vec<Strong>,
    pub names: Vec<Strong>,
}

impl Brief {
    pub fn of(bank: &Bank, game: &str, now_ms: u64) -> Brief {
        let subject = game_subject(game);
        let voice_lines = bank
            .strong(&subject, kinds::VOICE_LINE, now_ms)
            .into_iter()
            // Heard at two or more different times, so it isn't one stretch of a recording seen again.
            .filter(|s| s.videos >= crate::words::VOICE_VIDEOS && bank.times_heard(s.id) >= 2)
            .collect();
        Brief { voice_lines, names: bank.strong(&subject, kinds::CAPTION_WORD, now_ms) }
    }

    pub fn is_empty(&self) -> bool {
        self.voice_lines.is_empty() && self.names.is_empty()
    }

    /// The voice lines, as compared ([`crate::words::normalise`]).
    pub fn lines(&self) -> Vec<String> {
        self.voice_lines.iter().map(|s| s.key.clone()).collect()
    }

    /// The names, strongest first.
    pub fn name_list(&self) -> Vec<String> {
        self.names.iter().map(|s| s.key.clone()).collect()
    }

    /// The note for the AI helper in at most `limit` words, strongest facts first; empty when the
    /// bank knows nothing of the game.
    pub fn note(&self, limit: usize) -> (String, Vec<Used>) {
        let mut picked: Vec<&Strong> = self.voice_lines.iter().chain(&self.names).collect();
        picked.sort_by(|a, b| b.strength.total_cmp(&a.strength));
        const LINES_HEAD: &str = "Lines the game itself says, not the player:";
        const NAMES_HEAD: &str = "Names often said in this game:";
        let mut words = 0;
        let (mut lines, mut names) = (Vec::new(), Vec::new());
        for s in picked {
            let is_line = self.voice_lines.iter().any(|v| v.id == s.id);
            let (list, head) = if is_line { (&mut lines, LINES_HEAD) } else { (&mut names, NAMES_HEAD) };
            let cost = s.key.split_whitespace().count() + if list.is_empty() { head.split(' ').count() } else { 0 };
            if words + cost > limit {
                continue;
            }
            words += cost;
            list.push(s);
        }
        let mut note = Vec::new();
        let mut used = Vec::new();
        if !lines.is_empty() {
            let quoted: Vec<String> = lines.iter().map(|s| format!("\"{}\"", s.key)).collect();
            note.push(format!("{LINES_HEAD} {}.", quoted.join("; ")));
        }
        if !names.is_empty() {
            let list = format!("{NAMES_HEAD} {}.", names.iter().map(|s| s.key.as_str()).collect::<Vec<_>>().join(", "));
            // The group with the strongest fact goes first.
            let first = lines.first().is_none_or(|l| names[0].strength > l.strength);
            note.insert(if first { 0 } else { note.len() }, list);
            used.push(Used {
                text: format!("Told the AI helper {} names from earlier videos of this game", names.len()),
                facts: names.iter().map(|s| s.id).collect(),
            });
        }
        (note.join(" "), used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strong(id: i64, key: &str, strength: f64) -> Strong {
        Strong { id, key: key.into(), value: "{}".into(), strength, videos: 3, last_ms: 0 }
    }

    #[test]
    fn the_stronger_group_goes_first_and_the_limit_is_exact() {
        let line = || vec![strong(1, "spike planted", 2.0)];
        let names = |s| Brief { voice_lines: line(), names: vec![strong(2, "Jett", s)] };
        assert!(names(3.0).note(400).0.starts_with("Names"), "names stronger");
        assert!(names(1.0).note(400).0.starts_with("Lines"), "lines stronger");
        assert!(names(2.0).note(400).0.starts_with("Lines"), "a tie: lines first");
        let only = Brief { voice_lines: vec![], names: vec![strong(2, "Jett", 1.0)] };
        // "Names often said in this game:" is 6 words, Jett 1.
        assert_eq!(only.note(7).0, "Names often said in this game: Jett.");
        assert_eq!(only.note(6), (String::new(), vec![]));
        assert!(!only.is_empty() && !Brief { voice_lines: line(), names: vec![] }.is_empty());
        assert!(Brief::default().is_empty());
        assert_eq!(only.name_list(), ["Jett"]);
    }
}
