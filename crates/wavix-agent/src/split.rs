//! Cuts the brain's streamed text into the pieces the agent speaks
//! (architecture 7.4): the first clause early, then whole sentences.
//!
//! The rules know the language only for its abbreviations (`Dr.`, `M.`,
//! `e.g.`): a full stop after one does not end a sentence. Decimals (`3.5`,
//! `3,5`), initials (`J. Smith`), list numbers (`1. Item`) and ellipses are
//! handled the same way in both languages.

use crate::tts::Language;

/// Words after which the first piece is cut even without punctuation.
const FIRST_PIECE_WORDS: usize = 8;

/// The longest stretch scanned for a boundary (bytes). Text with no
/// boundary in it is cut at its last space, so one piece is never longer and a
/// long run of text costs a bounded scan per piece, not a rescan of everything
/// received so far.
const MAX_PIECE_BYTES: usize = 600;

const EN_ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "dr", "prof", "sr", "jr", "st", "mt", "vs", "etc", "inc", "ltd", "co", "no",
    "fig", "approx", "dept", "gen", "col", "capt", "sgt", "rev", "hon", "gov", "sen", "rep", "lt",
    "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
];

const FR_ABBREVIATIONS: &[&str] = &[
    "m", "mm", "mme", "mmes", "mlle", "mlles", "dr", "pr", "me", "st", "ste", "cf", "env", "etc",
    "vs", "av", "bd", "fig", "no", "tel", "tél", "janv", "févr", "avr", "juil", "sept", "oct",
    "nov", "déc", "adj", "min", "max", "ex", "éd", "vol", "chap", "cie", "sté",
];

/// Characters that close a quote or a bracket after a sentence stop.
fn is_closer(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | ')' | ']' | '\u{201d}' | '\u{bb}' | '\u{2019}'
    )
}

fn is_stop(c: char) -> bool {
    matches!(c, '.' | '!' | '?' | '\u{2026}')
}

/// Cuts streamed text into the pieces the agent speaks.
#[derive(Debug)]
pub struct SentenceSplitter {
    language: Language,
    buffer: String,
    emitted: usize,
}

impl SentenceSplitter {
    pub fn new(language: Language) -> Self {
        Self {
            language,
            buffer: String::new(),
            emitted: 0,
        }
    }

    /// Adds a delta; returns the pieces it completed.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buffer.push_str(delta);
        let mut out = Vec::new();
        while let Some(end) = self.cut().or_else(|| self.forced_cut()) {
            let piece: String = self.buffer.drain(..end).collect();
            let piece = piece.trim();
            if !piece.is_empty() {
                out.push(piece.to_string());
                self.emitted += 1;
            }
        }
        out
    }

    /// The text left at the end of the answer.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buffer);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| {
            self.emitted += 1;
            rest.to_string()
        })
    }

    fn is_abbreviation(&self, word: &str) -> bool {
        let word = word.trim_start_matches(|c: char| !c.is_alphanumeric());
        if word.is_empty() {
            return false;
        }
        let lower = word.to_lowercase();
        let list = match self.language {
            Language::En => EN_ABBREVIATIONS,
            Language::Fr => FR_ABBREVIATIONS,
        };
        if list.contains(&lower.as_str()) {
            return true;
        }
        // `e.g`, `i.e`, `p.ex`, `U.S`: short letter groups joined by dots.
        if lower.contains('.') {
            return lower.split('.').all(|s| {
                !s.is_empty() && s.chars().count() <= 2 && s.chars().all(char::is_alphabetic)
            });
        }
        // An initial: `J. Smith`.
        let mut chars = word.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_uppercase())
    }

    /// The scanned window: the buffer's first `MAX_PIECE_BYTES`, on a char boundary.
    fn window(&self) -> &str {
        let mut end = self.buffer.len().min(MAX_PIECE_BYTES);
        while !self.buffer.is_char_boundary(end) {
            end -= 1;
        }
        &self.buffer[..end]
    }

    /// A boundary for a buffer longer than the window with none in it: its
    /// last space, or the window's end.
    fn forced_cut(&self) -> Option<usize> {
        if self.buffer.len() <= MAX_PIECE_BYTES {
            return None;
        }
        let window = self.window();
        Some(
            window
                .rfind(char::is_whitespace)
                .filter(|&i| i > 0)
                .unwrap_or(window.len()),
        )
    }

    /// Byte index where the next piece ends, when the buffer holds one. A
    /// boundary needs the character after it, so `3.5` and `Dr.` mid-stream
    /// wait for what follows.
    fn cut(&self) -> Option<usize> {
        let first = self.emitted == 0;
        let text = self.window();
        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut words = 0;
        let mut in_word = false;
        let mut word_start = 0usize;
        let mut line_start = 0usize;
        for (idx, &(i, c)) in chars.iter().enumerate() {
            let end = i + c.len_utf8();
            let next = chars.get(idx + 1).map(|(_, n)| *n);
            if c.is_whitespace() {
                if in_word {
                    words += 1;
                    in_word = false;
                    if first && words >= FIRST_PIECE_WORDS {
                        return Some(end);
                    }
                }
                if c == '\n' {
                    if text[..i].chars().any(|x| !x.is_whitespace()) {
                        return Some(end);
                    }
                    line_start = end;
                }
                continue;
            }
            if !in_word {
                word_start = i;
            }
            in_word = true;
            if is_stop(c) {
                // Closers after the stop belong to the piece.
                let mut j = idx + 1;
                while chars.get(j).is_some_and(|(_, x)| is_closer(*x)) {
                    j += 1;
                }
                // A closing guillemet after a space (`« stop. »`) is the piece's.
                if chars.get(j).is_some_and(|(_, x)| *x == ' ')
                    && chars.get(j + 1).is_some_and(|(_, x)| is_closer(*x))
                {
                    let mut m = j + 1;
                    while chars.get(m).is_some_and(|(_, x)| is_closer(*x)) {
                        m += 1;
                    }
                    if chars.get(m).is_some_and(|(_, x)| x.is_whitespace()) {
                        j = m;
                    }
                }
                let after = chars.get(j).map(|(_, x)| *x);
                let boundary = after.is_some_and(char::is_whitespace);
                if boundary {
                    if c == '.' {
                        let word = &text[word_start..i];
                        let list_marker = !word.is_empty()
                            && word.chars().all(|x| x.is_ascii_digit())
                            && text[line_start..word_start].trim().is_empty();
                        if self.is_abbreviation(word) || list_marker {
                            continue;
                        }
                    }
                    let cut = chars.get(j).map_or(text.len(), |(b, _)| *b);
                    return Some(cut);
                }
                continue;
            }
            let clause = first && matches!(c, ',' | ';' | ':' | '\u{2014}' | '\u{2013}');
            let ascii_dash = first
                && c == '-'
                && idx > 0
                && chars[idx - 1].1.is_whitespace()
                && next.is_some_and(char::is_whitespace);
            if (clause || ascii_dash) && next.is_some_and(char::is_whitespace) {
                return Some(end);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(language: Language, deltas: &[&str]) -> Vec<String> {
        let mut s = SentenceSplitter::new(language);
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.finish());
        out
    }

    fn en(deltas: &[&str]) -> Vec<String> {
        all(Language::En, deltas)
    }

    fn fr(deltas: &[&str]) -> Vec<String> {
        all(Language::Fr, deltas)
    }

    #[test]
    fn english_first_piece_ends_at_a_comma_then_whole_sentences() {
        assert_eq!(
            en(&["Sure, I can ", "help. Here is the ", "answer! And the rest"]),
            [
                "Sure,",
                "I can help.",
                "Here is the answer!",
                "And the rest"
            ]
        );
    }

    #[test]
    fn french_first_piece_ends_at_a_comma_then_whole_sentences() {
        assert_eq!(
            fr(&[
                "Bien sûr, je peux ",
                "t'aider. Voici la ",
                "réponse ! Et la suite"
            ]),
            [
                "Bien sûr,",
                "je peux t'aider.",
                "Voici la réponse !",
                "Et la suite"
            ]
        );
    }

    #[test]
    fn french_spaced_punctuation_ends_a_sentence() {
        assert_eq!(
            fr(&["Quoi ? Vraiment ! Oui ; non : peut-être."]),
            ["Quoi ?", "Vraiment !", "Oui ; non : peut-être."]
        );
    }

    #[test]
    fn the_first_piece_is_cut_after_eight_words_without_punctuation() {
        assert_eq!(
            en(&["one two three four five six seven eight nine ten."]),
            ["one two three four five six seven eight", "nine ten."]
        );
    }

    #[test]
    fn later_commas_do_not_cut() {
        assert_eq!(
            en(&["Hello. A, b, c. Done"]),
            ["Hello.", "A, b, c.", "Done"]
        );
    }

    #[test]
    fn dashes_cut_the_first_piece_only() {
        assert_eq!(
            en(&["Well - that works. A - b. End"]),
            ["Well -", "that works.", "A - b.", "End"]
        );
        assert_eq!(
            fr(&["Alors \u{2014} voilà. X \u{2014} y. Fin"]),
            ["Alors \u{2014}", "voilà.", "X \u{2014} y.", "Fin"]
        );
    }

    #[test]
    fn decimals_wait_for_the_next_character() {
        let mut s = SentenceSplitter::new(Language::En);
        assert!(s.push("It costs 3.").is_empty());
        assert!(s.push("5 euros").is_empty());
        assert_eq!(s.push(". Next"), ["It costs 3.5 euros."]);
        assert_eq!(s.finish().as_deref(), Some("Next"));
        assert_eq!(s.finish(), None);
    }

    #[test]
    fn french_decimal_commas_do_not_cut_the_first_piece() {
        assert_eq!(
            fr(&["Il coûte 3,5 euros. Voilà"]),
            ["Il coûte 3,5 euros.", "Voilà"]
        );
    }

    #[test]
    fn a_sentence_ending_in_a_number_ends() {
        assert_eq!(
            en(&["He is 30. Then he left."]),
            ["He is 30.", "Then he left."]
        );
    }

    #[test]
    fn list_numbers_do_not_end_a_sentence() {
        assert_eq!(
            en(&["Steps:\n1. First thing.\n2. Second thing."]),
            ["Steps:", "1. First thing.", "2. Second thing."]
        );
    }

    #[test]
    fn english_abbreviations_do_not_end_a_sentence() {
        assert_eq!(
            en(&["Dr. Smith met Mr. Jones, e.g. at noon. Then they left."]),
            [
                "Dr. Smith met Mr. Jones,",
                "e.g. at noon.",
                "Then they left."
            ]
        );
    }

    #[test]
    fn french_abbreviations_do_not_end_a_sentence() {
        assert_eq!(
            fr(&["M. Dupont et Mme Martin arrivent, cf. la note. Ensuite ils partent."]),
            [
                "M. Dupont et Mme Martin arrivent,",
                "cf. la note.",
                "Ensuite ils partent."
            ]
        );
    }

    #[test]
    fn initials_do_not_end_a_sentence() {
        assert_eq!(
            en(&["J. K. Rowling wrote it. Fine."]),
            ["J. K. Rowling wrote it.", "Fine."]
        );
    }

    #[test]
    fn a_stop_waits_for_the_character_after_the_closers() {
        let mut s = SentenceSplitter::new(Language::En);
        assert!(s.push("He said \"stop.").is_empty());
        assert!(s.push("\"").is_empty());
        assert_eq!(s.push(" Then"), ["He said \"stop.\""]);
        assert_eq!(
            fr(&["Il dit « stop. » Puis il part."]),
            ["Il dit « stop. »", "Puis il part."]
        );
    }

    #[test]
    fn ellipses_and_question_marks_end_a_sentence() {
        assert_eq!(
            en(&["Hmm... Okay? Yes\u{2026} Fine"]),
            ["Hmm...", "Okay?", "Yes\u{2026}", "Fine"]
        );
    }

    #[test]
    fn a_newline_ends_a_piece() {
        assert_eq!(en(&["Line one\nLine two"]), ["Line one", "Line two"]);
    }

    #[test]
    fn text_without_a_boundary_is_cut_by_length_not_rescanned_for_ever() {
        let mut s = SentenceSplitter::new(Language::En);
        // 200 KB with no stop, comma or newline, in 50-byte deltas.
        let word = "abcdefghi ";
        let start = std::time::Instant::now();
        let mut pieces = Vec::new();
        for _ in 0..4_000 {
            pieces.extend(s.push(&word.repeat(5)));
        }
        pieces.extend(s.finish());
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert!(
            pieces.iter().all(|p| p.len() <= MAX_PIECE_BYTES),
            "a piece is capped"
        );
        let total: usize = pieces.iter().map(|p| p.split_whitespace().count()).sum();
        assert_eq!(total, 4_000 * 5, "nothing is lost");
    }

    #[test]
    fn one_huge_delta_of_short_sentences_is_linear() {
        let mut s = SentenceSplitter::new(Language::En);
        let text = "Yes. ".repeat(40_000);
        let start = std::time::Instant::now();
        let pieces = s.push(&text);
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(pieces.len(), 40_000);
    }
}
