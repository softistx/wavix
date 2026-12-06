//! Text to phonemes for the voices.
//!
//! Both voices were trained on the phonemes of **espeak-ng** (GPL-3.0). Its
//! phonemizer is not linked into the agent: it runs as a separate program
//! (`espeak-ng -q --ipa`), text in on its standard input, IPA out on its
//! standard output. A process boundary keeps the agent (MIT) free of GPL code;
//! the trade-off is that `espeak-ng` must be installed beside it (the Docker
//! image does so, `brew install espeak-ng` on a Mac) and that a sentence costs
//! one process start, a few milliseconds.
//!
//! espeak-ng leaves punctuation out of its output, yet the voices pause on
//! it, so the text is cut at `, . ; : ? !` first, each part phonemized, and
//! the mark put back after its part.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;

/// Turns text into the IPA phonemes of a voice.
pub trait Phonemizer: Send + Sync {
    /// Phonemes of `text`, parts separated by a space, punctuation kept.
    fn phonemize(&self, text: &str) -> anyhow::Result<String>;
}

/// The `espeak-ng` program as a phonemizer.
#[derive(Clone, Debug)]
pub struct EspeakCli {
    program: String,
    voice: String,
    timeout: Duration,
}

/// How long one run of the program may take before it is killed (a hung
/// `espeak-ng` would otherwise hold a synthesis thread for ever).
const RUN_TIMEOUT: Duration = Duration::from_secs(10);

impl EspeakCli {
    /// `program` is the `espeak-ng` executable; `voice` its voice (`fr`,
    /// `en-us`).
    pub fn new(program: impl Into<String>, voice: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            voice: voice.into(),
            timeout: RUN_TIMEOUT,
        }
    }

    /// The same, with another limit on one run.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Checks the program runs, so a missing install fails at start.
    pub fn check(&self) -> anyhow::Result<()> {
        let out = self
            .run("test")
            .with_context(|| format!("running {} (is espeak-ng installed?)", self.program))?;
        anyhow::ensure!(
            !out.trim().is_empty(),
            "{} gave no phonemes for voice {}",
            self.program,
            self.voice
        );
        Ok(())
    }

    fn run(&self, input: &str) -> anyhow::Result<String> {
        let mut child = Command::new(&self.program)
            .args(["-q", "--ipa", "-v", &self.voice, "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("starting {}", self.program))?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        // The final newline matters: without it espeak-ng reads the last
        // word as if in English.
        let mut text = input.to_string();
        text.push('\n');
        // Written from a thread: a long text must not block on a full pipe
        // while the program waits for its output to be read.
        let writer = std::thread::spawn(move || stdin.write_all(text.as_bytes()));
        let mut stdout = child.stdout.take().expect("piped stdout");
        let reader = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stdout.read_to_end(&mut bytes);
            bytes
        });
        let deadline = Instant::now() + self.timeout;
        let status = loop {
            if let Some(status) = child.try_wait().context("waiting for espeak-ng")? {
                break status;
            }
            if Instant::now() >= deadline {
                // Killing it closes its pipes, which ends both threads.
                let _ = child.kill();
                let _ = child.wait();
                let _ = writer.join();
                let _ = reader.join();
                anyhow::bail!("{} did not answer within {:?}", self.program, self.timeout);
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = writer.join();
        let stdout = reader.join().unwrap_or_default();
        anyhow::ensure!(status.success(), "espeak-ng failed: {status}");
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }
}

impl Phonemizer for EspeakCli {
    fn phonemize(&self, text: &str) -> anyhow::Result<String> {
        let parts = split_punctuation(text);
        if parts.is_empty() {
            return Ok(String::new());
        }
        let input: String = parts
            .iter()
            .map(|(part, _)| part.replace('\n', " "))
            .collect::<Vec<_>>()
            .join("\n");
        let out = self.run(&input)?;
        let lines: Vec<&str> = out.lines().collect();
        let phonemes: Vec<String> = if lines.len() == parts.len() {
            lines.iter().map(|l| clean(l)).collect()
        } else {
            // A part came back as several lines (or none): ask one at a time.
            parts
                .iter()
                .map(|(part, _)| {
                    let out = self.run(part)?;
                    Ok(out.lines().map(clean).collect::<Vec<_>>().join(" "))
                })
                .collect::<anyhow::Result<_>>()?
        };
        Ok(join(&parts, &phonemes))
    }
}

/// Removes espeak-ng's language-switch tags (`(en)`) and joins its pieces.
fn clean(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        let tail = &rest[open + 1..];
        match tail.find(')') {
            Some(close)
                if (2..=5).contains(&close)
                    && tail[..close]
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-') =>
            {
                out.push_str(&rest[..open]);
                rest = &tail[close + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Cuts `text` after each `, . ; : ? !` that ends a word (followed by a space
/// or the end, so `3.5` stays whole): the part and its mark.
pub(crate) fn split_punctuation(text: &str) -> Vec<(String, Option<char>)> {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let mark = matches!(c, ',' | '.' | ';' | ':' | '?' | '!' | '\u{2026}')
            && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if mark {
            let part = current.trim().to_string();
            current.clear();
            if part.chars().any(char::is_alphanumeric) {
                parts.push((part, Some(if c == '\u{2026}' { '.' } else { c })));
            }
        } else {
            current.push(c);
        }
    }
    let rest = current.trim();
    if rest.chars().any(char::is_alphanumeric) {
        parts.push((rest.to_string(), None));
    }
    parts
}

fn join(parts: &[(String, Option<char>)], phonemes: &[String]) -> String {
    let mut out = String::new();
    for ((_, mark), ph) in parts.iter().zip(phonemes) {
        if ph.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(ph);
        if let Some(mark) = mark {
            out.push(*mark);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_hung_espeak_is_killed_after_the_timeout() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("wavix-espeak-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("hang.sh");
        std::fs::write(&script, "#!/bin/sh\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let espeak = EspeakCli::new(script.to_string_lossy(), "en-us")
            .with_timeout(Duration::from_millis(300));
        let start = Instant::now();
        let err = espeak.phonemize("hello there").unwrap_err();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
        assert!(err.to_string().contains("did not answer"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punctuation_ends_a_part_and_is_kept() {
        assert_eq!(
            split_punctuation("Bonjour, je suis là. Et vous ?"),
            [
                ("Bonjour".to_string(), Some(',')),
                ("je suis là".to_string(), Some('.')),
                ("Et vous".to_string(), Some('?')),
            ]
        );
    }

    #[test]
    fn decimals_stay_inside_a_part() {
        assert_eq!(
            split_punctuation("It costs 3.5 euros"),
            [("It costs 3.5 euros".to_string(), None)]
        );
    }

    #[test]
    fn a_text_without_words_has_no_parts() {
        assert!(split_punctuation(" ... ! ").is_empty());
    }

    #[test]
    fn language_tags_are_removed_from_the_phonemes() {
        assert_eq!(clean("(en)həlˈoʊ (fr)bɔ̃ʒˈuʁ"), "həlˈoʊ bɔ̃ʒˈuʁ");
        assert_eq!(clean("a (b) c"), "a (b) c");
        assert_eq!(clean("  x   y "), "x y");
    }

    #[test]
    fn marks_go_back_after_their_part() {
        let parts = split_punctuation("Hi, you.");
        let ph = vec!["hˈaɪ".to_string(), "jˈuː".to_string()];
        assert_eq!(join(&parts, &ph), "hˈaɪ, jˈuː.");
    }

    #[test]
    fn a_missing_program_is_an_error_naming_it() {
        let e = EspeakCli::new("/nonexistent/espeak-ng", "fr")
            .check()
            .unwrap_err();
        assert!(format!("{e:#}").contains("espeak-ng"), "{e:#}");
    }

    /// Runs only where espeak-ng is installed.
    #[test]
    fn espeak_phonemizes_with_punctuation_when_installed() {
        let espeak = EspeakCli::new("espeak-ng", "fr");
        if espeak.check().is_err() {
            eprintln!("SKIPPED: espeak-ng is not installed");
            return;
        }
        let ph = espeak.phonemize("Bonjour, ça va ?").unwrap();
        assert!(ph.contains(','), "{ph}");
        assert!(ph.ends_with('?'), "{ph}");
        assert!(ph.contains("bɔ̃ʒˈu"), "{ph}");
    }
}
