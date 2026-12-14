//! The agent's web browser. On desktop it is the operating system's own web view (WebKitGTK,
//! WebView2 or WKWebView) in a separate helper process (`helper`), so a page never shares a
//! process with decrypted keys. The agent sees a page as a text outline with numbered elements,
//! acts on it by number, and uses the tools a site offers through WebMCP.
//!
//! Users do not see this browser yet; `SAIFU_BROWSER_VISIBLE=1` shows its window for testing.
//! The mobile apps do not have it yet: their web views need native code of their own.

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub mod helper;

use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use agent_saifu_core::json::{self, Value};

/// Whether this build has the agent's browser; the phone apps do not yet.
pub const AVAILABLE: bool = cfg!(not(any(target_os = "android", target_os = "ios")));

/// Runs before every page's own scripts.
pub const PAGE_SCRIPT: &str = include_str!("page.js");
/// The argument that starts this program as the browser helper.
pub const HELPER_ARG: &str = "--browser-helper";

const MAX_ADDRESS_CHARS: usize = 2_048;
/// The longest outline handed to the agent.
const MAX_OUTLINE_CHARS: usize = 14_000;
const LOAD_TIMEOUT: Duration = Duration::from_secs(30);
const ORDER_TIMEOUT: Duration = Duration::from_secs(20);
/// Single-page apps keep drawing after the load event.
const SETTLE: Duration = Duration::from_millis(1_500);
const AFTER_ACTION: Duration = Duration::from_millis(900);
const POLL: Duration = Duration::from_millis(300);
/// How long a site tool call is waited for before it is handed back as pending.
pub const TOOL_WAIT: Duration = Duration::from_secs(15);
const MOST_WAIT_SECS: u64 = 60;

/// An address the browser may open: `http` or `https`, without a user name. A bare host name
/// gets `https://`.
pub fn allowed_address(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() || text.len() > MAX_ADDRESS_CHARS {
        return Err("give the address of a web page".to_string());
    }
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("a web address has no spaces".to_string());
    }
    let url = match text.split_once("://") {
        Some((scheme, _))
            if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") =>
        {
            text.to_string()
        }
        Some(_) => return Err("only http and https pages can be opened".to_string()),
        None if text.contains(':') && !text.contains('.') => {
            return Err("only http and https pages can be opened".to_string());
        }
        None => format!("https://{text}"),
    };
    let rest = &url[url.find("://").map_or(0, |at| at + 3)..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err("that is not a web address the browser opens".to_string());
    }
    Ok(url)
}

/// What the page script answers: `{"ok":true,"value":…}` or `{"ok":false,"error":"…"}`, as a
/// JSON string, which each web view hands back in its own wrapping.
fn unwrap_answer(raw: &str) -> Result<Value, String> {
    let mut value = json::parse(raw).map_err(|_| "the page gave no answer".to_string())?;
    // A string result arrives JSON-encoded once more.
    for _ in 0..2 {
        if let Value::String(inner) = &value {
            value = json::parse(inner).map_err(|_| "the page gave no answer".to_string())?;
        }
    }
    match value.get("ok") {
        Some(Value::Bool(true)) => Ok(value.get("value").cloned().unwrap_or(Value::Null)),
        Some(Value::Bool(false)) => Err(value
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("the page refused")
            .to_string()),
        _ => Err("the page is not ready yet; try again in a moment".to_string()),
    }
}

/// A call of the page script, or a note that the page has not loaded it.
fn page_call(call: &str) -> String {
    format!(
        "window.__saifuAgent ? window.__saifuAgent.{call} : JSON.stringify({{ok:false,error:\"the page is still loading; try again in a moment\"}})"
    )
}

fn shorten(mut page: Value) -> Value {
    if let Value::Object(pairs) = &mut page {
        for (key, value) in pairs.iter_mut() {
            if key == "outline"
                && let Value::String(text) = value
                && text.len() > MAX_OUTLINE_CHARS
            {
                let mut end = MAX_OUTLINE_CHARS;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
                text.push_str("\n… (more below: scroll and read again)");
            }
        }
    }
    page
}

/// The one browser of the app, started when the agent first needs it.
pub static BROWSER: LazyLock<Browser> = LazyLock::new(Browser::default);

#[derive(Default)]
pub struct Browser {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    helper: Mutex<Option<desktop::Helper>>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    helper: Mutex<Option<()>>,
}

impl Browser {
    /// Runs `work` with a started helper. A helper that stopped answering is replaced next time.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    fn with<T>(
        &self,
        work: impl FnOnce(&mut desktop::Helper) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self
            .helper
            .lock()
            .map_err(|_| "the browser is unavailable".to_string())?;
        if slot.as_mut().is_none_or(|h| !h.alive()) {
            *slot = Some(desktop::Helper::start()?);
        }
        let helper = slot.as_mut().ok_or("the browser is unavailable")?;
        let outcome = work(helper);
        if !helper.alive() {
            *slot = None;
        }
        outcome
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    fn with<T>(&self, _work: impl FnOnce(&mut ()) -> Result<T, String>) -> Result<T, String> {
        let _ = &self.helper;
        Err("The agent's browser is not available in the mobile app yet.".to_string())
    }

    /// Opens a page and gives its outline once it has loaded.
    pub fn open(&self, address: &str) -> Result<Value, String> {
        let url = allowed_address(address)?;
        self.with(|h| {
            h.navigate(&url)?;
            h.page()
        })
    }

    /// The outline of the page as it is now.
    pub fn read(&self) -> Result<Value, String> {
        self.with(|h| h.page())
    }

    /// Clicks, types, chooses, scrolls, presses a key or goes back, then reads the page again.
    pub fn act(&self, action: &Value) -> Result<Value, String> {
        self.with(|h| {
            let done = h.script(&page_call(&format!("act({})", action.to_json())))?;
            h.settle()?;
            let page = h.page()?;
            Ok(Value::object(vec![("done", done), ("page", page)]))
        })
    }

    /// The tools the page registered through WebMCP.
    pub fn site_tools(&self) -> Result<Value, String> {
        self.with(|h| {
            let tools = h.script(&page_call("tools()"))?;
            let url = h.script(&page_call("ready()"))?;
            Ok(Value::object(vec![
                ("url", url.get("url").cloned().unwrap_or(Value::Null)),
                ("tools", tools),
            ]))
        })
    }

    /// Calls a site tool and waits a while for its answer.
    pub fn call_site_tool(&self, name: &str, arguments: &Value) -> Result<Value, String> {
        self.start_site_tool(name, arguments, TOOL_WAIT)
    }

    /// Calls a site tool and waits up to `wait` for its answer; a call that needs longer comes
    /// back as pending with its call_id.
    pub fn start_site_tool(
        &self,
        name: &str,
        arguments: &Value,
        wait: Duration,
    ) -> Result<Value, String> {
        self.with(|h| {
            let call = format!(
                "call({}, {})",
                Value::str(name).to_json(),
                arguments.to_json()
            );
            let started = h.script(&page_call(&call))?;
            let id = started
                .get("call_id")
                .and_then(Value::as_u64)
                .ok_or("the site tool did not start")?;
            h.wait_for_call(id, wait)
        })
    }

    /// The answer of a site tool call that was still running.
    pub fn site_tool_result(&self, id: u64, wait_secs: u64) -> Result<Value, String> {
        let wait = Duration::from_secs(wait_secs.min(MOST_WAIT_SECS));
        self.with(|h| h.wait_for_call(id, wait))
    }

    /// The answer of a site tool call if it has one now, without waiting.
    pub fn site_tool_now(&self, id: u64) -> Result<Value, String> {
        self.with(|h| h.wait_for_call(id, Duration::ZERO))
    }

    /// WalletConnect links the page showed or copied, newest first.
    pub fn walletconnect_links(&self) -> Result<Value, String> {
        self.with(|h| h.script(&page_call("walletConnect()")))
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
    use std::time::Instant;

    use super::*;

    pub struct Helper {
        child: Child,
        stdin: ChildStdin,
        lines: Receiver<Value>,
        next: u64,
        /// Set by load events: whether a page is loading, and the last one that finished.
        loading: bool,
        finished: Option<String>,
        /// New windows the page tried to open since the agent last read it; none is opened.
        popups: Vec<String>,
        dead: bool,
    }

    impl Drop for Helper {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// This program. On Linux through `/proc/self/exe`, which still works after the file was
    /// replaced, for example by an update or a rebuild while the app runs.
    fn own_program() -> Result<std::path::PathBuf, String> {
        let proc_self = std::path::Path::new("/proc/self/exe");
        if cfg!(target_os = "linux") && proc_self.exists() {
            return Ok(proc_self.to_path_buf());
        }
        std::env::current_exe().map_err(|e| format!("cannot start the browser: {e}"))
    }

    impl Helper {
        pub fn start() -> Result<Helper, String> {
            // Tests run from a test binary, which is not the app.
            let program = match std::env::var_os("SAIFU_BROWSER_HELPER") {
                Some(path) => path.into(),
                None => own_program()?,
            };
            let mut command = Command::new(program);
            // Through /proc/self/exe the process would be called "exe" in window lists.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::arg0(&mut command, "agent-saifu-ui");
            let mut child = command
                .arg(HELPER_ARG)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
                .map_err(|e| format!("cannot start the browser: {e}"))?;
            let stdin = child.stdin.take().ok_or("cannot start the browser")?;
            let stdout = child.stdout.take().ok_or("cannot start the browser")?;
            let (tell, lines) = channel();
            std::thread::Builder::new()
                .name("saifu-browser".into())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        if let Ok(message) = json::parse(&line)
                            && tell.send(message).is_err()
                        {
                            break;
                        }
                    }
                })
                .map_err(|e| format!("cannot start the browser: {e}"))?;
            let mut helper = Helper {
                child,
                stdin,
                lines,
                next: 1,
                loading: false,
                finished: None,
                popups: vec![],
                dead: false,
            };
            helper.wait_for_ready()?;
            Ok(helper)
        }

        pub fn alive(&mut self) -> bool {
            !self.dead && matches!(self.child.try_wait(), Ok(None))
        }

        fn wait_for_ready(&mut self) -> Result<(), String> {
            let deadline = Instant::now() + ORDER_TIMEOUT;
            loop {
                let message = self.next_message(deadline)?;
                match message.get("event").and_then(Value::as_str) {
                    Some("ready") => return Ok(()),
                    Some("failed") => {
                        self.dead = true;
                        let why = message
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown");
                        return Err(format!("the browser could not start: {why}"));
                    }
                    _ => {}
                }
            }
        }

        fn next_message(&mut self, deadline: Instant) -> Result<Value, String> {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(message) => {
                    self.note(&message);
                    Ok(message)
                }
                Err(RecvTimeoutError::Timeout) => {
                    Err("the browser did not answer in time".to_string())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.dead = true;
                    let status = self.child.try_wait().ok().flatten();
                    Err(match status {
                        // It ended by itself, for example without a display to draw on.
                        Some(status) if !status.success() => {
                            "the browser could not run on this computer".to_string()
                        }
                        _ => "the browser stopped; it starts again with the next call".to_string(),
                    })
                }
            }
        }

        /// Keeps track of page loads.
        fn note(&mut self, message: &Value) {
            let url = message.get("url").and_then(Value::as_str);
            match message.get("event").and_then(Value::as_str) {
                Some("popup") => {
                    if let Some(url) = url
                        && self.popups.len() < 5
                    {
                        self.popups.push(url.to_string());
                    }
                    return;
                }
                Some("load") => {}
                _ => return,
            }
            match message.get("state").and_then(Value::as_str) {
                Some("started") => self.loading = true,
                Some("finished") => {
                    self.loading = false;
                    self.finished = message
                        .get("url")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                }
                _ => {}
            }
        }

        /// Handles what arrived without waiting.
        fn drain(&mut self) {
            while let Ok(message) = self.lines.try_recv() {
                self.note(&message);
            }
        }

        fn order(
            &mut self,
            op: &str,
            fields: Vec<(&str, Value)>,
            timeout: Duration,
        ) -> Result<Value, String> {
            let id = self.next;
            self.next += 1;
            let mut pairs = vec![
                ("id", Value::Number(id.to_string())),
                ("op", Value::str(op)),
            ];
            pairs.extend(fields);
            let line = Value::object(pairs).to_json();
            if writeln!(self.stdin, "{line}")
                .and_then(|_| self.stdin.flush())
                .is_err()
            {
                self.dead = true;
                return Err("the browser stopped; it starts again with the next call".to_string());
            }
            let deadline = Instant::now() + timeout;
            loop {
                let message = self.next_message(deadline)?;
                if message.get("id").and_then(Value::as_u64) != Some(id) {
                    continue;
                }
                return match message.get("ok") {
                    Some(Value::Bool(true)) => {
                        Ok(message.get("value").cloned().unwrap_or(Value::Null))
                    }
                    _ => Err(message
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("the browser refused")
                        .to_string()),
                };
            }
        }

        /// Runs a call of the page script.
        pub fn script(&mut self, js: &str) -> Result<Value, String> {
            let raw = self.order("eval", vec![("js", Value::str(js))], ORDER_TIMEOUT)?;
            match raw {
                Value::String(text) => unwrap_answer(&text),
                other => unwrap_answer(&other.to_json()),
            }
        }

        pub fn navigate(&mut self, url: &str) -> Result<(), String> {
            self.drain();
            self.finished = None;
            self.loading = true;
            self.order("navigate", vec![("url", Value::str(url))], ORDER_TIMEOUT)?;
            self.wait_for_load()
        }

        fn wait_for_load(&mut self) -> Result<(), String> {
            let deadline = Instant::now() + LOAD_TIMEOUT;
            while self.loading {
                match self.next_message(deadline) {
                    Ok(_) => {}
                    // A page that never finishes can still be read.
                    Err(_) if self.alive() => break,
                    Err(why) => return Err(why),
                }
            }
            std::thread::sleep(SETTLE);
            self.drain();
            Ok(())
        }

        /// Gives an action time to show its effect, and a page it opened time to load.
        pub fn settle(&mut self) -> Result<(), String> {
            std::thread::sleep(AFTER_ACTION);
            self.drain();
            if self.loading {
                self.wait_for_load()?;
            }
            Ok(())
        }

        pub fn page(&mut self) -> Result<Value, String> {
            self.drain();
            let mut page = shorten(self.script(&page_call("outline()"))?);
            if !self.popups.is_empty()
                && let Value::Object(pairs) = &mut page
            {
                let blocked = std::mem::take(&mut self.popups);
                pairs.push((
                    "blocked_new_windows".to_string(),
                    Value::Array(blocked.into_iter().map(Value::String).collect()),
                ));
            }
            Ok(page)
        }

        pub fn wait_for_call(&mut self, id: u64, wait: Duration) -> Result<Value, String> {
            let deadline = Instant::now() + wait;
            loop {
                let answer = self.script(&page_call(&format!("result({id})")))?;
                let pending = answer.get("status").and_then(Value::as_str) == Some("pending");
                if !pending || Instant::now() >= deadline {
                    return Ok(answer);
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_web_addresses_are_opened() {
        assert_eq!(allowed_address("nami.fund").unwrap(), "https://nami.fund");
        assert_eq!(
            allowed_address(" https://nami.fund/namicc?x=1 ").unwrap(),
            "https://nami.fund/namicc?x=1"
        );
        assert!(allowed_address("http://localhost:8080/a").is_ok());
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,hi",
            "https://user:pw@evil.io",
            "https://",
            "nami .fund",
            "chrome://settings",
            "about:config",
        ] {
            assert!(allowed_address(bad).is_err(), "{bad}");
        }
        assert!(allowed_address(&format!("https://a.io/{}", "x".repeat(3000))).is_err());
    }

    #[test]
    fn page_answers_are_unwrapped_in_every_wrapping() {
        let inner = r#"{"ok":true,"value":{"title":"Nami"}}"#;
        let once = Value::str(inner).to_json();
        let twice = Value::String(once.clone()).to_json();
        for raw in [inner.to_string(), once, twice] {
            let v = unwrap_answer(&raw).unwrap();
            assert_eq!(v.get("title").and_then(Value::as_str), Some("Nami"));
        }
        let refused = Value::str(r#"{"ok":false,"error":"no element [9]"}"#).to_json();
        assert_eq!(unwrap_answer(&refused).unwrap_err(), "no element [9]");
        assert!(unwrap_answer("null").is_err());
        assert!(unwrap_answer("").is_err());
    }

    #[test]
    fn long_outlines_are_cut_with_a_note() {
        let page = Value::object(vec![(
            "outline",
            Value::String("é".repeat(MAX_OUTLINE_CHARS)),
        )]);
        let text = shorten(page)
            .get("outline")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        assert!(text.len() < MAX_OUTLINE_CHARS + 100 && text.ends_with("read again)"));
    }

    /// A page with what the agent relies on: a button drawn by script, a React-style input, a
    /// select, a WebMCP tool that takes a while, and a WalletConnect link inside a shadow root.
    const TEST_PAGE: &str = r#"<!doctype html><html><head><title>Saifu test dapp</title></head><body>
<h1>Test dapp</h1>
<p id="status">Not connected</p>
<div id="connect" style="cursor:pointer;padding:8px" onclick="document.getElementById('status').textContent='Connect dialog open'; document.getElementById('modal').style.display='block'">Connect wallet</div>
<label for="amount">Amount</label><input id="amount" type="number" placeholder="0.0" oninput="document.getElementById('echo').textContent='You mint ' + this.value">
<p id="echo"></p>
<select id="fund"><option value="cc">namiCC</option><option value="memes">suiMemes</option></select>
<input type="password" id="pw">
<wc-modal id="modal" style="display:none"></wc-modal>
<script>
customElements.define('wc-modal', class extends HTMLElement {
  connectedCallback() {
    const root = this.attachShadow({mode: 'open'});
    root.innerHTML = '<button id="wc">WalletConnect</button><wui-qr></wui-qr>';
    root.getElementById('wc').addEventListener('click', () => {
      root.querySelector('wui-qr').uri = 'wc:' + 'ab'.repeat(32) + '@2?relay-protocol=irn&symKey=' + 'cd'.repeat(32);
    });
  }
});
navigator.modelContext.registerTool({
  name: 'quote_mint', title: 'Quote', description: 'Quotes a mint.',
  inputSchema: {type: 'object', properties: {amount: {type: 'number'}}},
  annotations: {readOnlyHint: true},
  execute: async ({amount}) => { await new Promise(r => setTimeout(r, 400)); return {content: [{type: 'text', text: 'costs ' + amount * 2 + ' USDC'}]}; },
});
</script></body></html>"#;

    fn serve(page: &'static str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    page.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(page.as_bytes());
            }
        });
        address
    }

    fn outline(page: &Value) -> String {
        page.get("outline")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    /// The number of the first element whose line contains `text`.
    fn find(page: &Value, text: &str) -> String {
        let all = outline(page);
        let line = all
            .lines()
            .find(|l| l.contains(text))
            .unwrap_or_else(|| panic!("no {text} in:\n{all}"));
        line[1..line.find(']').unwrap()].to_string()
    }

    fn act(browser: &Browser, action: &str) -> Value {
        browser
            .act(&json::parse(action).unwrap())
            .unwrap()
            .get("page")
            .cloned()
            .unwrap()
    }

    /// Needs a display, and the app built first: `cargo build && DISPLAY=:99 cargo test
    /// live_browser -- --ignored --nocapture` (with `Xvfb :99` running on Linux).
    #[test]
    #[ignore = "needs a display and the built app"]
    fn live_browser_reads_acts_and_uses_site_tools() {
        let app = concat!(env!("CARGO_MANIFEST_DIR"), "/target/debug/agent-saifu-ui");
        // SAFETY: set before any thread of this test reads it.
        unsafe { std::env::set_var("SAIFU_BROWSER_HELPER", app) };
        let browser = Browser::default();
        let page = browser.open(&serve(TEST_PAGE)).unwrap();
        println!("{}", outline(&page));
        assert_eq!(
            page.get("title").and_then(Value::as_str),
            Some("Saifu test dapp")
        );
        let text = outline(&page);
        assert!(text.contains("# Test dapp") && text.contains("Not connected"));
        assert!(text.contains("password: never typed into"));
        assert!(
            text.contains("[3] select options: *namiCC | suiMemes"),
            "{text}"
        );
        let names: Vec<String> = page
            .get("site_tools")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|t| t.as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["quote_mint"]);

        let connect = find(&page, "Connect wallet");
        let page = act(
            &browser,
            &format!(r#"{{"action":"click","ref":{connect}}}"#),
        );
        assert!(
            outline(&page).contains("Connect dialog open"),
            "{}",
            outline(&page)
        );
        let wc = find(&page, "\"WalletConnect\"");
        act(&browser, &format!(r#"{{"action":"click","ref":{wc}}}"#));
        let links = browser.walletconnect_links().unwrap();
        let first = links.get("links").and_then(Value::as_array).unwrap()[0]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            first.starts_with("wc:abab") && first.contains("symKey="),
            "{first}"
        );

        let page = browser.read().unwrap();
        let amount = find(&page, "input[number]");
        let page = act(
            &browser,
            &format!(r#"{{"action":"type","ref":{amount},"text":"10"}}"#),
        );
        assert!(outline(&page).contains("You mint 10"), "{}", outline(&page));
        let fund = find(&page, "select");
        let page = act(
            &browser,
            &format!(r#"{{"action":"select","ref":{fund},"value":"suiMemes"}}"#),
        );
        assert!(outline(&page).contains("*suiMemes"), "{}", outline(&page));
        let pw = find(&page, "password");
        let refused = browser
            .act(&json::parse(&format!(r#"{{"action":"type","ref":{pw},"text":"x"}}"#)).unwrap());
        assert!(refused.unwrap_err().contains("password"));
        assert!(
            browser
                .act(&json::parse(r#"{"action":"click","ref":999}"#).unwrap())
                .unwrap_err()
                .contains("[999]")
        );

        let tools = browser.site_tools().unwrap();
        println!("{}", tools.to_json());
        let tool = &tools.get("tools").and_then(Value::as_array).unwrap()[0];
        assert_eq!(tool.get("read_only"), Some(&Value::Bool(true)));
        let quote = browser
            .call_site_tool("quote_mint", &json::parse(r#"{"amount":10}"#).unwrap())
            .unwrap();
        assert_eq!(
            quote.get("status").and_then(Value::as_str),
            Some("done"),
            "{}",
            quote.to_json()
        );
        assert_eq!(
            quote.get("result").and_then(Value::as_str),
            Some("costs 20 USDC")
        );
        assert!(
            browser
                .call_site_tool("nope", &Value::Object(vec![]))
                .is_err()
        );
        assert!(browser.open("file:///etc/passwd").is_err());
    }

    #[test]
    fn page_calls_wait_for_the_script() {
        let js = page_call("outline()");
        assert!(js.starts_with("window.__saifuAgent ? window.__saifuAgent.outline()"));
        assert!(js.contains("still loading"));
    }
}
