//! The wake name: whether an utterance is said *to* the agent. Pure text work,
//! tolerant of how a speech to text spells a name.

/// A name is looked for in this many words from the start of an utterance.
const WINDOW: usize = 4;
/// Names with at least this many letters may be off by one of them; a shorter
/// name is too close to ordinary words.
const FUZZY_FROM: usize = 5;

/// How a session is addressed (`address` in the start body).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// The names the agent answers to.
    pub names: Vec<String>,
    /// How long after a reply its speaker may go on without a name.
    pub follow_up_ms: u64,
}

impl Address {
    /// The configured name `text` is addressed to, if any.
    pub fn named(&self, text: &str) -> Option<&str> {
        let heard = words(text);
        let heard = &heard[..heard.len().min(WINDOW)];
        self.names
            .iter()
            .find(|name| says(heard, &words(name)))
            .map(String::as_str)
    }
}

/// Whether `name` can ever be matched: it has a word and fits the window.
pub fn is_matchable(name: &str) -> bool {
    (1..=WINDOW).contains(&words(name).len())
}

fn says(heard: &[String], name: &[String]) -> bool {
    if name.is_empty() || name.len() > heard.len() {
        return false;
    }
    let wanted = name.concat();
    let fuzzy = wanted.chars().count() >= FUZZY_FROM;
    heard.windows(name.len()).any(|window| {
        let said = window.concat();
        said == wanted || (fuzzy && one_edit_apart(&said, &wanted))
    })
}

/// The words of `text`, without case or diacritics.
fn words(text: &str) -> Vec<String> {
    let folded: String = text
        .chars()
        .flat_map(char::to_lowercase)
        // Combining marks (decomposed input) go with their letter.
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(unaccented)
        .collect();
    folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

/// The base letter of a lowercase Latin letter with a diacritic.
fn unaccented(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => 'c',
        'ď' | 'đ' => 'd',
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => 'e',
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => 'g',
        'ĥ' | 'ħ' => 'h',
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => 'i',
        'ĵ' => 'j',
        'ķ' => 'k',
        'ĺ' | 'ļ' | 'ľ' | 'ł' => 'l',
        'ñ' | 'ń' | 'ņ' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => 'o',
        'ŕ' | 'ŗ' | 'ř' => 'r',
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => 's',
        'ţ' | 'ť' | 'ŧ' | 'ț' => 't',
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => 'u',
        'ŵ' => 'w',
        'ý' | 'ÿ' | 'ŷ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        other => other,
    }
}

/// At most one letter added, removed or changed.
fn one_edit_apart(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    if long.len() - short.len() > 1 {
        return false;
    }
    let same = short.iter().zip(long).take_while(|(x, y)| x == y).count();
    // Past the first difference, the rest must agree once it is skipped.
    let skip = usize::from(short.len() == long.len());
    short.get(same + skip..).unwrap_or_default() == long.get(same + 1..).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(names: &[&str]) -> Address {
        Address {
            names: names.iter().map(|n| n.to_string()).collect(),
            follow_up_ms: 0,
        }
    }

    #[test]
    fn a_name_among_the_first_four_words_is_heard_whatever_its_case_or_accents() {
        let agent = address(&["Zoé", "Marvin"]);
        for text in [
            "Zoe, what time is it?",
            "ZOÉ stop",
            "hey there my zoe",
            "Ok Marvin.",
            "zoe\u{301}",
        ] {
            assert!(agent.named(text).is_some(), "{text}");
        }
        assert_eq!(agent.named("Hello MARVIN"), Some("Marvin"));
        assert_eq!(agent.named("I was telling her about Marvin"), None);
        assert_eq!(agent.named(""), None);
    }

    #[test]
    fn a_long_name_may_be_one_letter_off() {
        let agent = address(&["Marvin"]);
        for said in ["Marven", "Marvi", "Marvins", "Narvin"] {
            assert!(agent.named(said).is_some(), "{said}");
        }
        for said in ["Martian", "Mar", "Morven"] {
            assert_eq!(agent.named(said), None, "{said}");
        }
    }

    #[test]
    fn a_short_name_must_be_exact() {
        let agent = address(&["Nova"]);
        assert!(agent.named("nova?").is_some());
        assert_eq!(agent.named("now what"), None);
        assert_eq!(agent.named("novas"), None);
    }

    #[test]
    fn a_name_of_several_words_is_matched_as_a_whole() {
        let agent = address(&["Big Ben"]);
        assert!(agent.named("so big-ben, tell me").is_some());
        assert_eq!(agent.named("Ben is big"), None);
        assert_eq!(agent.named("one two three big ben"), None);
    }

    #[test]
    fn a_name_without_a_word_or_longer_than_the_window_never_matches() {
        assert!(is_matchable("Ada"));
        assert!(!is_matchable("??"));
        assert!(!is_matchable("a b c d e"));
    }
}
