//! The answer's `text/event-stream`.

use super::{BrainEvent, code};

/// Incremental parser of the stream: `event:` and `data:` lines, a blank line
/// ends an event. Only `delta`, `done` and `error` mean anything.
pub struct SseParser {
    max_line: usize,
    line: Vec<u8>,
    name: Option<String>,
    data: String,
    skip_lf: bool,
}

impl SseParser {
    pub fn new(max_line: usize) -> Self {
        Self {
            max_line,
            line: Vec::new(),
            name: None,
            data: String::new(),
            skip_lf: false,
        }
    }

    /// Feeds bytes; returns the events completed, or the code of a refusal.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<BrainEvent>, String> {
        let mut out = Vec::new();
        for &b in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if b == b'\n' {
                    continue;
                }
            }
            match b {
                b'\r' | b'\n' => {
                    self.skip_lf = b == b'\r';
                    let line = std::mem::take(&mut self.line);
                    if let Some(event) = self.on_line(&line)? {
                        out.push(event);
                    }
                }
                _ => {
                    if self.line.len() >= self.max_line {
                        return Err(code::OVERSIZED.to_string());
                    }
                    self.line.push(b);
                }
            }
        }
        Ok(out)
    }

    fn on_line(&mut self, line: &[u8]) -> Result<Option<BrainEvent>, String> {
        if line.is_empty() {
            return self.dispatch();
        }
        let Ok(line) = std::str::from_utf8(line) else {
            return Err(code::PROTOCOL.to_string());
        };
        if line.starts_with(':') {
            return Ok(None);
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.name = Some(value.to_string()),
            "data" => {
                if self.data.len() + value.len() + 1 > self.max_line {
                    return Err(code::OVERSIZED.to_string());
                }
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
            }
            _ => {}
        }
        Ok(None)
    }

    fn dispatch(&mut self) -> Result<Option<BrainEvent>, String> {
        let name = self.name.take().unwrap_or_else(|| "message".into());
        let data = std::mem::take(&mut self.data);
        match name.as_str() {
            "delta" => {
                let v: serde_json::Value =
                    serde_json::from_str(&data).map_err(|_| code::PROTOCOL.to_string())?;
                let text = v
                    .get("text")
                    .and_then(|t| t.as_str())
                    .ok_or_else(|| code::PROTOCOL.to_string())?;
                Ok(Some(BrainEvent::Delta(text.to_string())))
            }
            "done" => Ok(Some(BrainEvent::Done)),
            "error" => {
                // Only the code travels; whatever else the brain says is dropped.
                let code = serde_json::from_str::<serde_json::Value>(&data)
                    .ok()
                    .and_then(|v| v.get("code").and_then(|c| c.as_str().map(str::to_string)))
                    .filter(|c| plain_code(c))
                    .unwrap_or_else(|| code::FAILED.to_string());
                Ok(Some(BrainEvent::Error(code)))
            }
            _ => Ok(None),
        }
    }
}

/// A code is a short identifier: letters, digits, `-`, `_`, `.`.
fn plain_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 64
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(chunks: &[&str]) -> Vec<BrainEvent> {
        let mut p = SseParser::new(1024);
        chunks
            .iter()
            .flat_map(|c| p.feed(c.as_bytes()).unwrap())
            .collect()
    }

    #[test]
    fn deltas_done_and_error_are_parsed_across_chunk_boundaries() {
        let events = parse(&[
            "event: delta\ndata: {\"text\":\"Bon\"}\n",
            "\nevent: delta\r\ndata: {\"text\":\"jour\"}\r\n\r\n: keep-alive\n\n",
            "event: done\ndata: {}\n\n",
        ]);
        assert_eq!(
            events,
            [
                BrainEvent::Delta("Bon".into()),
                BrainEvent::Delta("jour".into()),
                BrainEvent::Done
            ]
        );
    }

    #[test]
    fn an_error_event_keeps_the_code_and_drops_the_message() {
        let events = parse(&[
            "event: error\ndata: {\"code\":\"rate-limited\",\"message\":\"secret detail\"}\n\n",
        ]);
        assert_eq!(events, [BrainEvent::Error("rate-limited".into())]);
        let weird = parse(&["event: error\ndata: {\"code\":\"has spaces and <b>\"}\n\n"]);
        assert_eq!(weird, [BrainEvent::Error(code::FAILED.into())]);
        let none = parse(&["event: error\ndata: not json\n\n"]);
        assert_eq!(none, [BrainEvent::Error(code::FAILED.into())]);
    }

    #[test]
    fn unknown_events_are_ignored_and_bad_deltas_are_refused() {
        assert!(parse(&["event: ping\ndata: x\n\n"]).is_empty());
        let mut p = SseParser::new(1024);
        assert_eq!(
            p.feed(b"event: delta\ndata: nope\n\n"),
            Err(code::PROTOCOL.into())
        );
    }

    #[test]
    fn a_line_over_the_cap_is_refused() {
        let mut p = SseParser::new(16);
        assert_eq!(p.feed(&[b'a'; 17]), Err(code::OVERSIZED.into()));
    }
}
