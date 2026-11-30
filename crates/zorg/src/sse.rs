//! The server-sent event stream of Zorg's prompt enhancer (`POST /skills-agent/enhance-prompt`):
//! `data: {json}` events separated by a blank line. `token` events carry the rephrased prompt a
//! piece at a time, `done` ends it, `error` fails it; tool and status events are progress only.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Token(String),
    /// Progress worth showing (the agent reading a skill, thinking).
    Status(String),
    Done {
        credits: Option<f64>,
    },
    Error(String),
}

/// Splits a byte stream into events. Feed it chunks as they arrive; it keeps a partial event
/// until its blank line comes.
#[derive(Default)]
pub struct Parser {
    buf: String,
}

/// An event larger than this is dropped (a broken stream must not grow the buffer forever).
const MAX_EVENT: usize = 1 << 20;

impl Parser {
    pub fn push(&mut self, chunk: &str) -> Vec<Event> {
        self.buf.push_str(&chunk.replace("\r\n", "\n"));
        let mut out = Vec::new();
        while let Some(i) = self.buf.find("\n\n") {
            let raw: String = self.buf.drain(..i + 2).collect();
            out.extend(parse_event(&raw));
        }
        if self.buf.len() > MAX_EVENT {
            self.buf.clear();
        }
        out
    }

    /// The event left without its blank line when the stream ended.
    pub fn finish(&mut self) -> Vec<Event> {
        let raw = std::mem::take(&mut self.buf);
        parse_event(&raw).into_iter().collect()
    }
}

fn parse_event(raw: &str) -> Option<Event> {
    // one event may span several `data:` lines, joined with newlines
    let data: Vec<&str> = raw.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
    if data.is_empty() {
        return None;
    }
    let v: Value = serde_json::from_str(&data.join("\n")).ok()?;
    let text = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    match v["type"].as_str()? {
        "token" => Some(Event::Token(text("content"))).filter(|e| !matches!(e, Event::Token(t) if t.is_empty())),
        "done" => Some(Event::Done { credits: v["credits_used"].as_f64() }),
        "error" => Some(Event::Error(v["error"].as_str().or(v["message"].as_str()).unwrap_or("the enhancer failed").to_string())),
        "tool_start" => Some(Event::Status(match v["tool"].as_str().or(v["name"].as_str()) {
            Some("read_skill") => "Reading your skills…".to_string(),
            _ => "Working…".to_string(),
        })),
        "status" => Some(Event::Status(text("message"))).filter(|e| !matches!(e, Event::Status(s) if s.is_empty())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_split_across_chunks_arrive_whole() {
        let mut p = Parser::default();
        assert!(p.push("data: {\"type\":\"tok").is_empty());
        let ev = p.push("en\",\"content\":\"Hello\"}\n\ndata: {\"type\":\"token\",\"content\":\" world\"}\n\n");
        assert_eq!(ev, vec![Event::Token("Hello".into()), Event::Token(" world".into())]);
    }

    #[test]
    fn the_stream_ends_with_done_or_error_and_ignores_noise() {
        let mut p = Parser::default();
        let ev = p.push(": keep-alive\n\ndata: not json\n\ndata: {\"type\":\"done\",\"credits_used\":2}\r\n\r\n");
        assert_eq!(ev, vec![Event::Done { credits: Some(2.0) }]);
        let ev = p.push("data: {\"type\":\"error\",\"error\":\"quota\"}");
        assert!(ev.is_empty());
        assert_eq!(p.finish(), vec![Event::Error("quota".into())], "a last event without its blank line still counts");
    }

    #[test]
    fn a_runaway_event_does_not_grow_the_buffer_forever() {
        let mut p = Parser::default();
        p.push(&"x".repeat(MAX_EVENT + 1));
        assert!(p.buf.is_empty());
    }
}
