//! Talks to the AI providers with the user's sign-ins. Everything here blocks, so the screens run
//! it on threads of its own (`in_background`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use agent_saifu_core::crypto::secret::SecretString;
use futures_channel::oneshot;

use super::chatgpt::Failure;
use super::files::{ChatGpt, Credentials, Files};
use super::http::{Http, OFF, Request, Response, Switched, each_event};
use super::model::*;
use super::policy::ToolSpec;
use super::{chatgpt, claude, openai};
use crate::state::now_secs;

/// How often a busy provider is asked again.
const RETRIES: u32 = 3;
const LONGEST_PAUSE: u64 = 20;

/// What helps when OpenAI refused the first code and the second try failed too.
const PLAN_REFUSED: &str = "If ChatGPT asked you to upgrade, it does not let this account use its plan in Saifu. Choose \"Use another account\" for one with a paid plan, or use an API key.";

/// Off until `turn_on`: it then sends nothing, opens no port and has not read the saved sign-ins.
pub struct Client {
    http: Switched,
    on: Arc<AtomicBool>,
    files: Files,
    credentials: Mutex<Credentials>,
    loaded: AtomicBool,
}

/// One request for the next part of the conversation.
pub struct Ask {
    pub provider: Provider,
    pub model: Model,
    pub effort: Option<String>,
    pub system: &'static str,
    pub tools: Arc<Vec<ToolSpec>>,
    /// Whether the provider's web tools are offered. Fixed for a chat.
    pub web: bool,
    pub items: Vec<Item>,
}

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Accounts {
    pub connected: Vec<Provider>,
    /// The signed-in ChatGPT account.
    pub email: String,
    /// A ChatGPT account was used before, so signing in means that one unless told otherwise.
    pub known_chatgpt: bool,
}

/// Runs blocking work on its own thread.
pub fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> oneshot::Receiver<T> {
    let (tell, told) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("saifu-agent".into())
        .spawn(move || {
            let _ = tell.send(work());
        });
    if let Err(e) = spawned {
        eprintln!("agent-saifu-ui: cannot start an agent thread: {e}");
    }
    told
}

impl Client {
    pub fn new(http: Box<dyn Http>, files: Files) -> Client {
        let on = Arc::new(AtomicBool::new(false));
        Client {
            http: Switched {
                http,
                on: on.clone(),
            },
            on,
            files,
            credentials: Mutex::default(),
            loaded: AtomicBool::new(false),
        }
    }

    pub fn turn_on(&self) {
        let mut c = self.lock();
        if !self.loaded.swap(true, Ordering::SeqCst) {
            *c = self.files.credentials();
        }
        self.on.store(true, Ordering::SeqCst);
    }

    /// The sign-ins stay, so that turning it on again needs no new one.
    pub fn turn_off(&self) {
        self.on.store(false, Ordering::SeqCst);
    }

    fn check_on(&self) -> Result<(), String> {
        match self.on.load(Ordering::SeqCst) {
            true => Ok(()),
            false => Err(OFF.to_string()),
        }
    }

    /// Looks connected; `agent::demo` answers.
    #[cfg(feature = "demo")]
    pub fn demo() -> Client {
        let client = Client::new(Box::new(super::http::Net::new()), Files(None));
        client.lock().claude = Some(SecretString::new("demo".to_string()));
        client.loaded.store(true, Ordering::SeqCst);
        client
    }

    fn lock(&self) -> MutexGuard<'_, Credentials> {
        self.credentials.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn accounts(&self) -> Accounts {
        let c = self.lock();
        Accounts {
            known_chatgpt: c.chatgpt.is_some(),
            connected: Provider::ALL.into_iter().filter(|p| c.has(*p)).collect(),
            email: c
                .chatgpt
                .as_ref()
                .filter(|a| a.tokens.is_some())
                .map(|a| a.email.clone())
                .unwrap_or_default(),
        }
    }

    /// The key or access token for a request. The lock is held while a token is renewed, so two
    /// requests never use the same renewal.
    fn token(&self, provider: Provider) -> Result<SecretString, String> {
        let missing = || format!("Connect your {} first.", provider.label());
        self.check_on()?;
        let mut c = self.lock();
        match provider {
            Provider::OpenAi => return c.openai.clone().ok_or_else(missing),
            Provider::Claude => return c.claude.clone().ok_or_else(missing),
            Provider::ChatGpt => {}
        }
        let account = c.chatgpt.as_mut().ok_or_else(missing)?;
        let tokens = account.tokens.clone().ok_or_else(missing)?;
        if !chatgpt::needs_renewal(&tokens, now_secs()) {
            return Ok(tokens.access);
        }
        match chatgpt::renew(&self.http, account, now_secs()) {
            Ok(fresh) => {
                let access = fresh.access.clone();
                account.tokens = Some(fresh);
                self.files.save_credentials(&c)?;
                Ok(access)
            }
            Err(chatgpt::Renewal::SignInAgain) => {
                account.tokens = None;
                let _ = self.files.save_credentials(&c);
                Err("Your ChatGPT sign-in has ended. Sign in again under Agent settings.".into())
            }
            Err(chatgpt::Renewal::Failed(why)) => Err(why),
        }
    }

    /// Sends a request, again after a pause when the provider is busy. An answer that has begun
    /// is never asked for twice.
    fn send(&self, request: &Request, stop: &AtomicBool) -> Result<Response, String> {
        let mut attempt = 0;
        loop {
            let response = self.http.send(request)?;
            let busy = response.status == 429 || response.status >= 500;
            if !busy || attempt == RETRIES || stop.load(Ordering::Relaxed) {
                return Ok(response);
            }
            attempt += 1;
            let pause = response.retry_after.unwrap_or(1 << attempt);
            if pause > LONGEST_PAUSE {
                return Ok(response);
            }
            std::thread::sleep(Duration::from_secs(pause));
        }
    }

    fn models_with(&self, provider: Provider, token: &str) -> Result<Vec<Model>, String> {
        let request = match provider {
            Provider::Claude => claude::models_request(token),
            _ => openai::models_request(token),
        };
        let response = self.send(&request, &AtomicBool::new(false))?;
        let status = response.status;
        let body = response.text()?;
        if status != 200 {
            return Err(explain(provider, status, &body));
        }
        let list = match provider {
            Provider::Claude => claude::parse_models(&body),
            _ => openai::parse_models(&body),
        }?;
        match list.is_empty() {
            true => Err("This account has no models the agent can use.".to_string()),
            false => Ok(list),
        }
    }

    pub fn models(&self, provider: Provider) -> Result<Vec<Model>, String> {
        let token = self.token(provider)?;
        self.models_with(provider, token.expose())
    }

    /// Keeps an API key once the provider has accepted it.
    pub fn connect_key(&self, provider: Provider, key: SecretString) -> Result<Vec<Model>, String> {
        self.check_on()?;
        let text = key.expose();
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("That does not look like an API key.".to_string());
        }
        let claude_key = text.starts_with("sk-ant-");
        if claude_key != (provider == Provider::Claude) {
            return Err(match claude_key {
                true => "That is a Claude key. Add it as a Claude API key.".to_string(),
                false => "Claude API keys start with sk-ant-. Create one in the Claude Console."
                    .to_string(),
            });
        }
        let models = self.models_with(provider, text)?;
        let mut c = self.lock();
        match provider {
            Provider::Claude => c.claude = Some(key),
            _ => c.openai = Some(key),
        }
        self.files.save_credentials(&c)?;
        Ok(models)
    }

    /// Signs in with ChatGPT. When OpenAI refuses the first code, the browser opens once more, with
    /// the registration the first try got.
    pub fn sign_in(
        &self,
        another_account: bool,
        mut open: impl FnMut(&str) -> Result<(), String>,
        stop: &AtomicBool,
    ) -> Result<(), String> {
        self.check_on()?;
        let (mut known, host) = {
            let mut c = self.lock();
            self.files.ensure_host_id(&mut c)?;
            (
                c.chatgpt.clone().filter(|_| !another_account),
                c.host_id.clone(),
            )
        };
        let mut retried = false;
        let account = loop {
            let mut issued = None;
            let keep = |id: &str| {
                self.keep_registration(id);
                issued = Some(id.to_string());
            };
            self.check_on()?;
            let http = &self.http;
            match chatgpt::sign_in(http, known.as_ref(), &host, &mut open, keep, stop, now_secs) {
                Ok(account) => break account,
                Err(Failure::CodeRefused(why) | Failure::Other(why)) if retried => {
                    return Err(format!("{why} {PLAN_REFUSED}"));
                }
                Err(Failure::Other(why)) => return Err(why),
                Err(Failure::CodeRefused(_)) => retried = true,
            }
            if let Some(client_id) = issued {
                known = Some(ChatGpt {
                    client_id,
                    ..ChatGpt::default()
                });
            }
        };
        let mut c = self.lock();
        c.chatgpt = Some(account);
        self.files.save_credentials(&c)
    }

    /// Remembers a new registration whose sign-in is not finished, so that another try uses it. It
    /// never replaces an account that was signed in before.
    fn keep_registration(&self, client_id: &str) {
        let mut c = self.lock();
        if c.chatgpt.as_ref().is_some_and(|a| !a.subject.is_empty()) {
            return;
        }
        c.chatgpt = Some(ChatGpt {
            client_id: client_id.to_string(),
            ..ChatGpt::default()
        });
        if let Err(e) = self.files.save_credentials(&c) {
            eprintln!("agent-saifu-ui: {e}");
        }
    }

    /// Forgets a sign-in. Whether the provider confirmed the end of the session (API keys have
    /// none).
    pub fn disconnect(&self, provider: Provider) -> Result<bool, String> {
        self.check_on()?;
        let mut c = self.lock();
        let confirmed = match provider {
            Provider::OpenAi => {
                c.openai = None;
                true
            }
            Provider::Claude => {
                c.claude = None;
                true
            }
            Provider::ChatGpt => match c.chatgpt.as_mut() {
                Some(account) => {
                    let confirmed = chatgpt::revoke(&self.http, account);
                    account.tokens = None;
                    account.id_token = SecretString::default();
                    confirmed
                }
                None => true,
            },
        };
        self.files.save_credentials(&c)?;
        Ok(confirmed)
    }

    /// The model's next answer. `on_text` gets it as it is written.
    pub fn step(
        &self,
        ask: &Ask,
        stop: &AtomicBool,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Step, String> {
        let token = self.token(ask.provider)?;
        let (token, model, effort) = (token.expose(), &ask.model, ask.effort.as_deref());
        let request = match ask.provider {
            Provider::Claude => claude::request(
                token, model, effort, ask.system, &ask.tools, ask.web, &ask.items,
            ),
            p => openai::request(
                p, token, model, effort, ask.system, &ask.tools, ask.web, &ask.items,
            ),
        };
        let response = self.send(&request, stop)?;
        if response.status != 200 {
            let status = response.status;
            return Err(explain(ask.provider, status, &response.text()?));
        }
        match ask.provider {
            Provider::Claude => {
                let mut reader = claude::Reader::default();
                each_event(response.body, stop, |d| reader.event(d, on_text))?;
                reader.finish(&model.id)
            }
            p => {
                let mut reader = openai::Reader::default();
                each_event(response.body, stop, |d| reader.event(d, on_text))?;
                reader.finish(p, &model.id)
            }
        }
    }
}

fn explain(provider: Provider, status: u16, body: &str) -> String {
    match provider {
        Provider::Claude => claude::explain(status, body),
        p => openai::explain(p, status, body),
    }
}

#[cfg(test)]
mod tests {
    use super::super::files::Tokens;
    use super::super::files::tests::Temp;
    use super::super::http::mock::{Script, stream};
    use super::*;

    const CLAUDE_MODELS: &str = r#"{"data":[{"id":"claude-opus-5-5","display_name":"Opus"}]}"#;

    struct Shared(Arc<Script>);
    impl Http for Shared {
        fn send(&self, r: &Request) -> Result<Response, String> {
            self.0.send(r)
        }
    }

    fn client(answers: Vec<(u16, &str)>) -> (Client, Arc<Script>, Temp) {
        let answers = answers
            .into_iter()
            .map(|(s, b)| (s, b.to_string()))
            .collect();
        let script = Arc::new(Script::new(answers));
        let dir = Temp::new();
        let files = Files(Some(dir.0.clone()));
        let client = Client::new(Box::new(Shared(script.clone())), files);
        client.turn_on();
        (client, script, dir)
    }

    #[test]
    fn while_it_is_off_nothing_is_sent_opened_or_read() {
        let dir = Temp::new();
        let files = Files(Some(dir.0.clone()));
        let saved = || Credentials {
            claude: Some(key("sk-ant-saved")),
            chatgpt: Some(ChatGpt {
                client_id: "oaiapp_1".into(),
                tokens: Some(Tokens {
                    access: key("A"),
                    refresh: key("R"),
                    expires_at: 0,
                }),
                ..ChatGpt::default()
            }),
            ..Credentials::default()
        };
        files.save_credentials(&saved()).unwrap();
        let script = Arc::new(Script::new(vec![(200, CLAUDE_MODELS.to_string())]));
        let c = Client::new(Box::new(script.clone()), files.clone());
        let refused = |c: &Client| {
            let stop = AtomicBool::new(false);
            let browser = |_: &str| -> Result<(), String> { panic!("the browser was opened") };
            assert_eq!(c.sign_in(false, browser, &stop), Err(OFF.to_string()));
            assert_eq!(c.models(Provider::Claude), Err(OFF.to_string()));
            // This one would renew its token first.
            assert_eq!(c.models(Provider::ChatGpt), Err(OFF.to_string()));
            let again = c.connect_key(Provider::Claude, key("sk-ant-new"));
            assert_eq!(again, Err(OFF.to_string()));
            for p in Provider::ALL {
                assert_eq!(c.disconnect(p), Err(OFF.to_string()));
            }
            let direct = Request {
                url: "https://api.anthropic.com/".into(),
                headers: vec![],
                body: None,
            };
            assert_eq!(c.http.send(&direct).err(), Some(OFF.to_string()));
        };
        refused(&c);
        assert_eq!(c.accounts(), Accounts::default(), "the file was not read");
        assert!(script.asked.lock().unwrap().is_empty());

        c.turn_on();
        assert!(c.accounts().connected.contains(&Provider::Claude));
        assert_eq!(c.models(Provider::Claude).unwrap().len(), 1);
        assert_eq!(script.asked.lock().unwrap().len(), 1);

        c.turn_off();
        refused(&c);
        assert_eq!(script.asked.lock().unwrap().len(), 1);
        let kept = files.credentials();
        assert!(kept.has(Provider::Claude) && kept.has(Provider::ChatGpt));
    }

    #[test]
    fn an_answer_that_is_still_arriving_is_dropped() {
        let (c, _script, _dir) = client(vec![(200, "a long answer")]);
        let request = Request {
            url: "https://api.anthropic.com/".into(),
            headers: vec![],
            body: None,
        };
        let answer = c.http.send(&request).unwrap();
        c.turn_off();
        assert!(answer.text().unwrap_err().contains(OFF));
    }

    fn key(text: &str) -> SecretString {
        SecretString::new(text.to_string())
    }

    #[test]
    fn a_key_is_kept_only_after_it_worked_and_goes_only_to_its_provider() {
        let (c, script, dir) = client(vec![(401, "{}"), (200, CLAUDE_MODELS)]);
        assert!(
            c.connect_key(Provider::Claude, key("sk-ant-bad"))
                .unwrap_err()
                .contains("did not accept")
        );
        assert!(c.accounts().connected.is_empty());
        c.connect_key(Provider::Claude, key("sk-ant-good")).unwrap();
        assert_eq!(
            Files(Some(dir.0.clone()))
                .credentials()
                .claude
                .unwrap()
                .expose(),
            "sk-ant-good"
        );
        for (url, headers, _) in script.asked.lock().unwrap().iter() {
            assert!(url.starts_with("https://api.anthropic.com/"));
            assert!(
                headers
                    .iter()
                    .any(|(n, v)| *n == "x-api-key" && v.starts_with("sk-ant-"))
            );
        }
        assert!(c.connect_key(Provider::OpenAi, key("sk-ant-x")).is_err());
        assert!(c.connect_key(Provider::Claude, key("sk-proj-x")).is_err());
        assert!(c.connect_key(Provider::OpenAi, key("two words")).is_err());
        assert_eq!(
            script.asked.lock().unwrap().len(),
            2,
            "wrong keys are sent nowhere"
        );
        c.disconnect(Provider::Claude).unwrap();
        assert!(
            !Files(Some(dir.0.clone()))
                .credentials()
                .has(Provider::Claude)
        );
    }

    #[test]
    fn busy_providers_are_asked_again_and_the_stream_is_read() {
        let events = stream(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#,
            r#"{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hi"}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#,
            r#"{"type":"message_stop"}"#,
        ]);
        let (c, script, _dir) = client(vec![
            (200, CLAUDE_MODELS),
            (529, "{}"),
            (429, "{}"),
            (200, &events),
        ]);
        let models = c.connect_key(Provider::Claude, key("sk-ant-k")).unwrap();
        let ask = Ask {
            provider: Provider::Claude,
            model: models[0].clone(),
            effort: None,
            system: "s",
            tools: Arc::new(vec![]),
            web: false,
            items: vec![Item::User("hello".into())],
        };
        let mut shown = String::new();
        let step = c
            .step(&ask, &AtomicBool::new(false), &mut |t| shown.push_str(t))
            .unwrap();
        assert_eq!((shown.as_str(), step.answer.text.as_str()), ("Hi", "Hi"));
        assert_eq!(script.asked.lock().unwrap().len(), 4);
    }

    #[test]
    fn an_ended_chatgpt_session_asks_for_a_new_sign_in_and_keeps_the_registration() {
        let (c, _script, dir) = client(vec![
            (
                200,
                r#"{"access_token":"A2","refresh_token":"R2","expires_in":1}"#,
            ),
            (400, r#"{"error":"refresh_token_expired"}"#),
        ]);
        c.lock().chatgpt = Some(ChatGpt {
            client_id: "oaiapp_1".into(),
            tokens: Some(Tokens {
                access: key("A1"),
                refresh: key("R1"),
                expires_at: 0,
            }),
            ..ChatGpt::default()
        });
        assert_eq!(c.token(Provider::ChatGpt).unwrap().expose(), "A2");
        let saved = Files(Some(dir.0.clone())).credentials().chatgpt.unwrap();
        assert_eq!(
            saved.tokens.unwrap().refresh.expose(),
            "R2",
            "the rotated token is saved"
        );
        assert!(
            c.token(Provider::ChatGpt)
                .unwrap_err()
                .contains("Sign in again")
        );
        let saved = Files(Some(dir.0.clone())).credentials().chatgpt.unwrap();
        assert!(saved.tokens.is_none() && saved.client_id == "oaiapp_1");
    }

    /// A browser that allows the app at once.
    fn allow(url: &str) -> Result<(), String> {
        use std::io::{Read, Write};
        let query = super::super::http::parse_query(url.split_once('?').unwrap().1);
        let get = |key: &str| query.iter().find(|(k, _)| k == key).unwrap().1.clone();
        let (state, redirect) = (get("state"), get("redirect_uri"));
        let host = redirect.split('/').nth(2).unwrap().to_string();
        std::thread::spawn(move || {
            let mut s = std::net::TcpStream::connect(host).unwrap();
            let line = format!(
                "GET /auth/callback?code=C&state={state}&client_id=oaiapp_new HTTP/1.1\r\n\r\n"
            );
            s.write_all(line.as_bytes()).unwrap();
            let _ = s.read_to_string(&mut String::new());
        });
        Ok(())
    }

    #[test]
    fn after_a_refused_code_it_signs_in_once_more_with_the_issued_registration() {
        let refused = || (400, r#"{"error":"invalid_grant"}"#);
        let (c, script, dir) = client(vec![refused(), refused()]);
        let mut pages = vec![];
        let open = |url: &str| {
            pages.push(url.to_string());
            allow(url)
        };
        let why = c.sign_in(false, open, &AtomicBool::new(false)).unwrap_err();
        assert!(
            why.contains("invalid_grant") && why.contains("asked you to upgrade"),
            "{why}"
        );
        assert_eq!((pages.len(), script.asked.lock().unwrap().len()), (2, 2));
        assert!(pages[0].contains("client_id=dynamic_agent_client&"));
        assert!(pages[0].contains("agent_name_hint"));
        assert!(
            pages[1].contains("client_id=oaiapp_new&") && !pages[1].contains("agent_name_hint")
        );
        let challenge = |page: &str| page.split("code_challenge=").nth(1).map(str::to_string);
        assert_ne!(
            challenge(&pages[0]),
            challenge(&pages[1]),
            "a fresh attempt"
        );
        let saved = Files(Some(dir.0.clone())).credentials().chatgpt.unwrap();
        assert!(saved.client_id == "oaiapp_new" && saved.tokens.is_none());
        assert!(c.accounts().connected.is_empty() && c.accounts().known_chatgpt);

        // An account that was signed in before stays.
        c.lock().chatgpt.as_mut().unwrap().subject = "user-1".into();
        c.keep_registration("oaiapp_other");
        assert_eq!(c.lock().chatgpt.as_ref().unwrap().client_id, "oaiapp_new");
    }

    #[test]
    fn other_failures_do_not_open_the_browser_again() {
        let (c, _script, _dir) = client(vec![(503, "busy")]);
        let mut pages = 0;
        let open = |url: &str| {
            pages += 1;
            allow(url)
        };
        let why = c.sign_in(false, open, &AtomicBool::new(false)).unwrap_err();
        assert!(why.contains("503") && !why.contains("upgrade"), "{why}");
        assert_eq!(pages, 1);
    }
}
