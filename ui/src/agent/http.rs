//! HTTPS to the AI providers: plain requests and event streams.

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Connecting and the first answer; models can think for minutes before they write.
const FIRST_ANSWER: Duration = Duration::from_secs(300);
/// A stream that says nothing for this long is dead (providers send keep-alives).
const SILENCE: Duration = Duration::from_secs(300);
const MAX_TEXT: u64 = 8 * 1024 * 1024;
const MAX_STREAM: u64 = 64 * 1024 * 1024;

pub struct Request {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
    /// `POST` with this body, otherwise `GET`.
    pub body: Option<String>,
}

pub struct Response {
    pub status: u16,
    pub retry_after: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

pub trait Http: Send + Sync {
    fn send(&self, request: &Request) -> Result<Response, String>;
}

pub const OFF: &str = "The agent is turned off.";

/// Every request of the agent goes through this. While the agent is off nothing is sent, and an
/// answer that is still arriving is dropped.
pub struct Switched {
    pub http: Box<dyn Http>,
    pub on: Arc<AtomicBool>,
}

struct SwitchedBody {
    body: Box<dyn Read + Send>,
    on: Arc<AtomicBool>,
}

impl Read for SwitchedBody {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if !self.on.load(Ordering::SeqCst) {
            return Err(std::io::Error::other(OFF));
        }
        self.body.read(buffer)
    }
}

impl Http for Switched {
    fn send(&self, request: &Request) -> Result<Response, String> {
        if !self.on.load(Ordering::SeqCst) {
            return Err(OFF.to_string());
        }
        let response = self.http.send(request)?;
        Ok(Response {
            body: Box::new(SwitchedBody {
                body: response.body,
                on: self.on.clone(),
            }),
            ..response
        })
    }
}

/// The real transport. No redirects, so a key is only ever sent to the address it is meant for.
pub struct Net(ureq::Agent);

impl Net {
    pub fn new() -> Net {
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(FIRST_ANSWER))
            .timeout_per_read(Some(SILENCE))
            .user_agent("agent-saifu-ui/0.0")
            .build();
        Net(config.into())
    }
}

impl Http for Net {
    fn send(&self, request: &Request) -> Result<Response, String> {
        let failed = |e: ureq::Error| format!("The AI provider could not be reached: {e}");
        let response = match &request.body {
            Some(body) => {
                let mut call = self.0.post(&request.url);
                for (name, value) in &request.headers {
                    call = call.header(*name, value);
                }
                call.send(body.as_str()).map_err(failed)?
            }
            None => {
                let mut call = self.0.get(&request.url);
                for (name, value) in &request.headers {
                    call = call.header(*name, value);
                }
                call.call().map_err(failed)?
            }
        };
        let retry_after = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        Ok(Response {
            status: response.status().as_u16(),
            retry_after,
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

impl Response {
    pub fn text(self) -> Result<String, String> {
        let mut text = String::new();
        self.body
            .take(MAX_TEXT)
            .read_to_string(&mut text)
            .map_err(|e| format!("The answer could not be read: {e}"))?;
        Ok(text)
    }
}

/// Calls `on_data` with the data of each server-sent event until the stream ends or `stop` is set.
pub fn each_event(
    body: Box<dyn Read + Send>,
    stop: &AtomicBool,
    mut on_data: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut lines = BufReader::new(body.take(MAX_STREAM));
    let mut data = String::new();
    let mut line = Vec::new();
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        line.clear();
        let read = lines
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("The connection was lost while the answer arrived: {e}"))?;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if let Some(more) = text.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(more.strip_prefix(' ').unwrap_or(more));
        }
        if (text.is_empty() || read == 0) && !data.is_empty() {
            if data != "[DONE]" {
                on_data(&data)?;
            }
            data.clear();
        }
        if read == 0 {
            return Ok(());
        }
    }
}

/// `application/x-www-form-urlencoded`, also used for query strings.
pub fn form(pairs: &[(&str, &str)]) -> String {
    let encode = |text: &str| -> String {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(b).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The parameters of a query string.
pub fn parse_query(query: &str) -> Vec<(String, String)> {
    let decode = |text: &str| -> String {
        let bytes = text.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            let escaped = (bytes[i] == b'%')
                .then(|| bytes.get(i + 1..i + 3))
                .flatten()
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            match (escaped, bytes[i]) {
                (Some(b), _) => {
                    out.push(b);
                    i += 2;
                }
                (None, b'+') => out.push(b' '),
                (None, b) => out.push(b),
            }
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    };
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (decode(k), decode(v)))
        .collect()
}

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::sync::Mutex;

    /// Address, headers and body.
    type Asked = (String, Vec<(&'static str, String)>, String);

    /// Answers in order and records what was asked.
    #[derive(Default)]
    pub struct Script {
        answers: Mutex<Vec<(u16, String)>>,
        pub asked: Mutex<Vec<Asked>>,
    }

    impl Script {
        pub fn new(answers: Vec<(u16, String)>) -> Script {
            Script {
                answers: Mutex::new(answers.into_iter().rev().collect()),
                asked: Mutex::default(),
            }
        }
    }

    impl Http for Script {
        fn send(&self, request: &Request) -> Result<Response, String> {
            self.asked.lock().unwrap().push((
                request.url.clone(),
                request.headers.clone(),
                request.body.clone().unwrap_or_default(),
            ));
            let next = self.answers.lock().unwrap().pop();
            let (status, body) = next.ok_or("nothing left to answer")?;
            Ok(Response {
                status,
                retry_after: Some(0),
                body: Box::new(std::io::Cursor::new(body.into_bytes())),
            })
        }
    }

    impl Http for std::sync::Arc<Script> {
        fn send(&self, request: &Request) -> Result<Response, String> {
            self.as_ref().send(request)
        }
    }

    /// Events as a provider streams them.
    pub fn stream(events: &[&str]) -> String {
        events
            .iter()
            .map(|e| format!("event: x\ndata: {e}\n\n"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(text: &'static str) -> Vec<String> {
        let mut seen = vec![];
        let body = Box::new(std::io::Cursor::new(text.as_bytes()));
        each_event(body, &AtomicBool::new(false), |d| {
            seen.push(d.to_string());
            Ok(())
        })
        .unwrap();
        seen
    }

    #[test]
    fn events_are_separated_by_blank_lines() {
        assert_eq!(
            events(
                ": ping\n\nevent: a\r\ndata: {\"x\":1}\r\n\r\ndata: one\ndata:two\n\ndata: [DONE]\n\n"
            ),
            ["{\"x\":1}", "one\ntwo"]
        );
        assert_eq!(
            events("data: last"),
            ["last"],
            "also without a final blank line"
        );
    }

    #[test]
    fn a_stopped_stream_is_not_read_further() {
        let body = Box::new(std::io::Cursor::new(b"data: a\n\n".as_slice()));
        each_event(body, &AtomicBool::new(true), |_| Err("read".into())).unwrap();
    }

    #[test]
    fn forms_and_queries_round_trip() {
        let text = form(&[("scope", "openid email"), ("u", "http://127.0.0.1/a?b=ü&c")]);
        assert!(text.starts_with("scope=openid%20email&u=http%3A%2F%2F"));
        assert_eq!(parse_query(&text)[1].1, "http://127.0.0.1/a?b=ü&c");
        assert_eq!(parse_query("scope=a+b&x=%zz")[0].1, "a b");
    }
}
