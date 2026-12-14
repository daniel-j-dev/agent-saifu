//! The Agent tab: a chat with a model that uses the wallet's MCP tools.
//!
//! The model proposes, the app decides. `policy` says what is allowed and is enforced on the
//! wallet's thread (`backend::AGENT_CALL`), `AppHost` asks the user, and `run` is the loop between
//! the model and the tools.

mod browse;
mod chatgpt;
mod claude;
mod client;
#[cfg(feature = "demo")]
mod demo;
mod files;
mod http;
mod manual;
mod markdown;
mod model;
mod openai;
pub mod policy;
mod prompt;
mod review;
mod run;
mod view;
mod web;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use agent_saifu_core::crypto::secret::SecretString;
use agent_saifu_core::json::Value;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;
use futures_channel::oneshot;

use crate::backend::{
    AGENT_CALL, AGENT_GRANT, AGENT_HOLDS_PASSWORD, AGENT_REVOKE, AGENT_SWITCH, AGENT_TOOLS, Args,
    Backend,
};
use crate::fmt::can_switch_network;
use crate::model::{failure_reason, parse_balances, verdict};
use crate::state::{ActivityKind, AppState, now_secs};
use crate::widgets::Task;
use client::{Accounts, Ask, Client, in_background};
use files::{Files, Settings};
use model::*;
use policy::{Ask as Approval, Permission, SecretInput, ToolSpec};
use run::{End, Host};

pub use view::{AgentAccessSheet, AgentPage, AgentSettingsSheet, PlanSheet};

/// Tool answers longer than this are cut, and the model is told.
const MAX_OUTPUT_CHARS: usize = 80_000;
/// How soon a press on Stop is noticed while the model is silent.
const TICK: Duration = Duration::from_millis(150);

/// Signing in needs the system's browser and a callback on this computer.
pub const CAN_SIGN_IN: bool = !cfg!(any(target_os = "android", target_os = "ios"));
/// "Continue with ChatGPT" is hidden for now: it has not been tested with a finished sign-in, and
/// it is unclear which ChatGPT plans OpenAI lets use it. The code stays (`chatgpt.rs`, the
/// sign-in flow and its tests); an account that already signed in keeps working. Set this to
/// `true` to offer it again.
pub const SHOW_CHATGPT_SIGN_IN: bool = false;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Status {
    Running,
    /// Waits for the user's approval.
    Asking,
    Done,
    Failed,
    Declined,
    /// Not allowed by the settings.
    Blocked,
}

/// Where the user can allow what was blocked.
#[derive(Clone, PartialEq, Debug)]
pub enum Fix {
    Settings,
    Access(String),
}

#[derive(Clone, PartialEq, Debug)]
pub enum Entry {
    User(String),
    Agent(String),
    Tool {
        id: u64,
        label: String,
        status: Status,
        detail: String,
        fix: Option<Fix>,
    },
    Note(String),
    Error(String),
}

enum Decision {
    /// With what the user typed for the call.
    Approve(Value),
    Decline,
}

/// A call that waits for the user.
#[derive(Clone)]
pub struct Pending {
    tool: String,
    rows: Vec<(String, String)>,
    preview: Option<Value>,
    inputs: &'static [SecretInput],
    reply: Rc<RefCell<Option<oneshot::Sender<Decision>>>>,
}

impl Pending {
    fn answer(&self, decision: Decision) {
        if let Some(reply) = self.reply.borrow_mut().take() {
            let _ = reply.send(decision);
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum SignIn {
    Idle,
    /// The browser is open; the address is for opening it again.
    Waiting {
        url: String,
        /// OpenAI refused the first code, so the browser opened once more.
        again: bool,
    },
    Failed(String),
}

#[derive(Clone, Copy)]
pub struct AgentState {
    client: Signal<Arc<Client>>,
    files: Signal<Files>,
    pub accounts: Signal<Accounts>,
    pub settings: Signal<Settings>,
    pub models: Signal<HashMap<Provider, Result<Vec<Model>, String>>>,
    tools: Signal<Arc<Vec<ToolSpec>>>,
    pub entries: Signal<Vec<Entry>>,
    items: Signal<Vec<Item>>,
    /// The access and permissions the model was told last.
    told: Signal<String>,
    /// The web access of this chat; decided by its first message.
    web: Signal<web::Access>,
    pub busy: Signal<bool>,
    stop: Signal<Arc<AtomicBool>>,
    pub pending: Signal<Option<Pending>>,
    pub draft: Signal<String>,
    pub sign_in: Signal<SignIn>,
    sign_in_stop: Signal<Arc<AtomicBool>>,
}

static ENTRY_IDS: AtomicU64 = AtomicU64::new(1);
/// How often a waiting site tool and the wallet's requests are checked.
const SITE_POLL: Duration = Duration::from_millis(600);

impl AgentState {
    #[cfg(not(feature = "demo"))]
    pub fn new() -> AgentState {
        let files = Files(crate::backend::data_dir().ok().map(|d| d.join("agent")));
        AgentState::with(
            Client::new(Box::new(http::Net::new()), files.clone()),
            files,
        )
    }

    #[cfg(feature = "demo")]
    pub fn new() -> AgentState {
        AgentState::with(Client::demo(), Files(None))
    }

    fn with(client: Client, files: Files) -> AgentState {
        let settings = files.settings();
        if settings.enabled {
            client.turn_on();
        }
        AgentState {
            accounts: Signal::new(client.accounts()),
            settings: Signal::new(settings),
            client: Signal::new(Arc::new(client)),
            files: Signal::new(files),
            models: Signal::new(HashMap::new()),
            tools: Signal::new(Arc::new(vec![])),
            entries: Signal::new(vec![]),
            items: Signal::new(vec![]),
            told: Signal::new(String::new()),
            web: Signal::new(web::Access::default()),
            busy: Signal::new(false),
            stop: Signal::new(Arc::default()),
            pending: Signal::new(None),
            draft: Signal::new(String::new()),
            sign_in: Signal::new(SignIn::Idle),
            sign_in_stop: Signal::new(Arc::default()),
        }
    }

    pub fn is_on(&self) -> bool {
        self.settings.peek().enabled
    }

    /// Tells the wallet's thread, which decides on its own whether the agent may do anything.
    pub fn tell_wallet(self, backend: &Backend) -> impl Future<Output = ()> + use<> {
        let backend = backend.clone();
        let args = Args::new().value("on", Value::Bool(self.is_on())).build();
        async move {
            let _ = backend.call(AGENT_SWITCH, args).await;
        }
    }

    /// Only for the button: nothing of the agent uses the network before this.
    pub fn turn_on(mut self, app: AppState) {
        self.change(app, |s| s.enabled = true);
        let client = self.client.peek().clone();
        client.turn_on();
        self.accounts.set(client.accounts());
        spawn_forever(self.tell_wallet(&consume_context::<Backend>()));
    }

    /// Ends whatever the agent is doing and takes its access to all wallets away.
    pub fn turn_off(mut self, mut app: AppState) {
        self.client.peek().turn_off();
        self.stop();
        self.cancel_sign_in();
        self.change(app, |s| s.enabled = false);
        app.agent_access.set(vec![]);
        self.models.write().clear();
        spawn_forever(self.tell_wallet(&consume_context::<Backend>()));
    }

    /// The provider in use: the chosen one while it is connected, otherwise any that is.
    pub fn provider(&self) -> Option<Provider> {
        let connected = &self.accounts.read().connected;
        self.settings
            .read()
            .provider
            .filter(|p| connected.contains(p))
            .or(connected.first().copied())
    }

    /// The chosen model, or the one that suits most.
    pub fn model(&self, provider: Provider) -> Option<Model> {
        let models = self.models.read();
        let Some(Ok(list)) = models.get(&provider) else {
            return None;
        };
        let find = |id: &str| list.iter().find(|m| m.id == id);
        let usual = match provider {
            Provider::Claude => claude::DEFAULT_MODEL,
            _ => openai::DEFAULT_MODEL,
        };
        self.settings
            .read()
            .models
            .get(&provider)
            .and_then(|id| find(id))
            .or_else(|| match provider {
                // The account's own list starts with what it recommends.
                Provider::ChatGpt => None,
                _ => find(usual),
            })
            .or(list.first())
            .cloned()
    }

    pub fn change(mut self, app: AppState, edit: impl FnOnce(&mut Settings)) {
        edit(&mut self.settings.write());
        if let Err(e) = self.files.peek().save_settings(&self.settings.peek()) {
            app.toast(&e);
        }
    }

    pub fn load_models(mut self, provider: Provider) {
        if !self.is_on() {
            return;
        }
        let client = self.client.peek().clone();
        self.models.write().remove(&provider);
        spawn_forever(async move {
            let list = in_background(move || client_models(&client, provider)).await;
            self.models.write().insert(
                provider,
                list.unwrap_or_else(|_| Err("Try again.".to_string())),
            );
            // Asking can end a sign-in that is no longer valid.
            let now = self.client.peek().accounts();
            self.accounts.set(now);
        });
    }

    fn connected(mut self, app: AppState, provider: Provider) {
        let now = self.client.peek().accounts();
        self.accounts.set(now);
        self.change(app, |s| s.provider = Some(provider));
    }

    pub fn connect_key(
        mut self,
        app: AppState,
        provider: Provider,
        key: SecretString,
        mut task: Signal<Task>,
    ) {
        if task.peek().is_busy() {
            return;
        }
        task.set(Task::Busy);
        let client = self.client.peek().clone();
        spawn_forever(async move {
            let outcome = in_background(move || client.connect_key(provider, key))
                .await
                .unwrap_or_else(|_| Err("Try again.".to_string()));
            let shown = match outcome {
                Ok(list) => {
                    self.models.write().insert(provider, Ok(list));
                    self.connected(app, provider);
                    app.toast(&format!("{} connected.", provider.label()));
                    Task::Idle
                }
                Err(why) => Task::Failed(why),
            };
            if let Ok(mut current) = task.try_write() {
                *current = shown;
            }
        });
    }

    pub fn start_sign_in(mut self, app: AppState, another_account: bool) {
        if matches!(*self.sign_in.peek(), SignIn::Waiting { .. }) {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.sign_in_stop.set(stop.clone());
        self.sign_in.set(SignIn::Waiting {
            url: String::new(),
            again: false,
        });
        let first = !self.accounts.peek().connected.contains(&Provider::ChatGpt);
        let client = self.client.peek().clone();
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel::<String>();
        let done = in_background(move || {
            client.sign_in(
                another_account,
                |url| {
                    let _ = tell.send(url.to_string());
                    // Without a browser the screen's link still works.
                    open_browser(url);
                    Ok(())
                },
                &stop,
            )
        });
        spawn_forever(async move {
            let mut again = false;
            while let Some(url) = told.recv().await {
                self.sign_in.set(SignIn::Waiting { url, again });
                again = true;
            }
            match done.await {
                Ok(Ok(())) => {
                    self.sign_in.set(SignIn::Idle);
                    self.connected(app, Provider::ChatGpt);
                    self.load_models(Provider::ChatGpt);
                    if first {
                        app.open(crate::state::Sheet::AgentPlan);
                    }
                }
                Ok(Err(why)) => {
                    eprintln!("agent-saifu-ui: {why}");
                    self.sign_in.set(SignIn::Failed(why));
                    let now = self.client.peek().accounts();
                    self.accounts.set(now);
                }
                Err(_) => self.sign_in.set(SignIn::Idle),
            }
        });
    }

    pub fn cancel_sign_in(self) {
        self.sign_in_stop.peek().store(true, Ordering::Relaxed);
    }

    pub fn disconnect(mut self, app: AppState, provider: Provider) {
        self.stop();
        let client = self.client.peek().clone();
        spawn_forever(async move {
            let outcome = in_background(move || client.disconnect(provider)).await;
            let now = self.client.peek().accounts();
            self.accounts.set(now);
            self.models.write().remove(&provider);
            app.toast(match outcome {
                Ok(Ok(true)) => "Disconnected.",
                Ok(Ok(false)) => {
                    "Signed out here. ChatGPT did not confirm it; you can also disconnect Saifu in ChatGPT's settings."
                }
                _ => "Disconnected, but the file with your sign-ins could not be changed.",
            });
        });
    }

    /// Checks the password and lets the agent use the wallet until the app closes.
    pub fn grant(self, mut app: AppState, wallet: &str, password: &str, mut task: Signal<Task>) {
        if task.peek().is_busy() {
            return;
        }
        task.set(Task::Busy);
        let backend = consume_context::<Backend>();
        let name = wallet.to_string();
        let args = Args::new()
            .text("wallet_name", wallet)
            .text("password", password)
            .build();
        spawn_forever(async move {
            let shown = match backend.call(AGENT_GRANT, args).await {
                Ok(answer) => {
                    app.store_snapshot(parse_balances(&name, &answer));
                    let on = self.is_on();
                    let mut access = app.agent_access.write();
                    if on && !access.contains(&name) {
                        access.push(name);
                    }
                    Task::Done(Value::Null)
                }
                Err(why) => Task::Failed(why),
            };
            if let Ok(mut current) = task.try_write() {
                *current = shown;
            }
        });
    }

    pub fn revoke(self, mut app: AppState, wallet: &str) {
        app.agent_access.write().retain(|w| w != wallet);
        let backend = consume_context::<Backend>();
        let args = Args::new().text("wallet_name", wallet).build();
        spawn_forever(async move {
            let _ = backend.call(AGENT_REVOKE, args).await;
        });
    }

    pub fn new_chat(mut self) {
        if *self.busy.peek() {
            return;
        }
        self.entries.set(vec![]);
        self.items.set(vec![]);
        self.told.set(String::new());
    }

    pub fn stop(mut self) {
        self.stop.peek().store(true, Ordering::Relaxed);
        if let Some(pending) = self.pending.take() {
            pending.answer(Decision::Decline);
        }
    }

    fn set_tool(mut self, id: u64, now: Status, text: &str, how: Option<Fix>) {
        for entry in self.entries.write().iter_mut() {
            if let Entry::Tool {
                id: this,
                status,
                detail,
                fix,
                ..
            } = entry
                && *this == id
            {
                *status = now;
                *detail = text.chars().take(400).collect();
                *fix = how.clone();
            }
        }
    }

    /// Sends what the user wrote and lets the agent work on it. False when it was not sent.
    pub fn send(mut self, app: AppState, text: &str) -> bool {
        let text = text.trim().to_string();
        if text.is_empty() || *self.busy.peek() || !self.is_on() {
            return false;
        }
        if review::holds_secret(&text) {
            app.toast("That looks like a recovery phrase or key. It was not sent. Never share it with an AI.");
            return false;
        }
        let Some(provider) = self.provider() else {
            return false;
        };
        let Some(model) = self.model(provider) else {
            app.toast("The models are still loading. Try again in a moment.");
            return false;
        };
        if self.items.peek().is_empty() {
            // Providers tie a conversation to its tools, so the web stays as it was at the start.
            let allowed = &self.settings.peek().allowed;
            let web = web::Access {
                search: allowed.contains(&Permission::Web),
                // Phones have no browser for the agent yet; they still get web search.
                browse: allowed.contains(&Permission::Web) && crate::browser::AVAILABLE,
            };
            self.web.set(web);
        }
        let state = prompt::app_state(
            &self.settings.peek(),
            &app.wallet_list(),
            &app.agent_access.peek(),
            *self.web.peek(),
            now_secs(),
        );
        let said = match *self.told.peek() == state {
            true => text.clone(),
            false => format!("{state}\n\n{text}"),
        };
        self.told.set(state);
        self.entries.write().push(Entry::User(text));
        self.items.write().push(Item::User(said));
        self.busy.set(true);
        let stop = Arc::new(AtomicBool::new(false));
        self.stop.set(stop.clone());
        let host = AppHost {
            agent: self,
            app,
            backend: consume_context::<Backend>(),
            provider,
            effort: self.settings.peek().efforts.get(&provider).cloned(),
            model,
            stop,
        };
        spawn_forever(async move { host.work().await });
        true
    }
}

fn open_browser(url: &str) {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Err(e) = webbrowser::open(url) {
        eprintln!("agent-saifu-ui: cannot open the browser: {}", e.kind());
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let _ = url;
}

#[cfg(not(feature = "demo"))]
fn client_models(client: &Client, provider: Provider) -> Result<Vec<Model>, String> {
    client.models(provider)
}

#[cfg(feature = "demo")]
fn client_models(_: &Client, _: Provider) -> Result<Vec<Model>, String> {
    Ok(demo::models())
}

/// One request of the user, worked on with the app's real tools.
struct AppHost {
    agent: AgentState,
    app: AppState,
    backend: Backend,
    provider: Provider,
    model: Model,
    effort: Option<String>,
    stop: Arc<AtomicBool>,
}

impl AppHost {
    fn web(&self) -> web::Access {
        *self.agent.web.peek()
    }

    async fn work(self) {
        let mut agent = self.agent;
        if let Err(why) = self.check_message().await {
            agent.items.write().pop();
            agent.entries.write().pop();
            agent.told.set(String::new());
            agent.entries.write().push(Entry::Error(why));
            agent.busy.set(false);
            return;
        }
        if agent.tools.peek().is_empty()
            && let Ok(list) = self.backend.call(AGENT_TOOLS, Args::new().build()).await
        {
            let mut tools = policy::tools_for_model(&list);
            tools.push(manual::tool());
            agent.tools.set(Arc::new(tools));
        }
        let mut items = agent.items.peek().clone();
        let asked = items.len();
        let end = run::answer(&self, &mut items).await;
        if items.len() < asked {
            // The message that told the model about its access is gone with the question.
            agent.told.set(String::new());
        }
        agent.items.set(items);
        match end {
            Ok(End::Answered) => {}
            Ok(End::Stopped) => agent
                .entries
                .write()
                .push(Entry::Note("Stopped.".to_string())),
            Ok(End::Note(text)) => agent.entries.write().push(Entry::Note(text)),
            Err(why) => agent.entries.write().push(Entry::Error(why)),
        }
        agent.pending.set(None);
        agent.busy.set(false);
        let now = agent.client.peek().accounts();
        if now != *agent.accounts.peek() {
            agent.accounts.set(now);
        }
    }

    /// Refuses what the user just wrote if it contains a connected wallet's password. Only the
    /// wallet's thread knows the passwords, so it is asked. Without an answer nothing is sent.
    async fn check_message(&self) -> Result<(), String> {
        let said = match self.agent.items.peek().last() {
            Some(Item::User(text)) => text.clone(),
            _ => return Ok(()),
        };
        let args = Args::new().text("text", &said).build();
        match self.backend.call(AGENT_HOLDS_PASSWORD, args).await? {
            Value::Bool(false) => Ok(()),
            _ => Err("Your message contained the password of a connected wallet, so it was not sent. The agent does not need passwords.".to_string()),
        }
    }

    fn spec(&self, tool: &str) -> Option<ToolSpec> {
        self.agent
            .tools
            .peek()
            .iter()
            .find(|t| t.name == tool)
            .cloned()
    }

    async fn run_tool(&self, tool: &str, arguments: &Value, typed: Value) -> Result<Value, String> {
        let settings = self.agent.settings.peek().clone();
        // The wallet's thread checks again, with what counts in this chat.
        let allowed = policy::effective(&settings.allowed, self.web().any())
            .iter()
            .map(|p| Value::str(p.id()))
            .collect();
        let args = Args::new()
            .text("tool", tool)
            .value("arguments", arguments.clone())
            .value("allowed", Value::Array(allowed))
            .value("secrets", typed)
            .build();
        self.backend.call(AGENT_CALL, args).await
    }

    /// The tools of this chat: the wallet's, and the browser's when the chat has it.
    fn tools(&self) -> Arc<Vec<ToolSpec>> {
        let wallet = self.agent.tools.peek().clone();
        if !self.web().browse {
            return wallet;
        }
        let mut all = wallet.as_ref().clone();
        all.extend(browse::tools());
        Arc::new(all)
    }

    /// Runs a browser tool. It touches no wallet, so it needs no approval; what a site asks of
    /// the wallet arrives as a WalletConnect request, which does.
    async fn browse(&self, id: u64, tool: &str, given: &Value) -> Result<Value, String> {
        let agent = self.agent;
        if !self.web().browse {
            let why = format!("\"{}\" is off in this chat.", Permission::Web.label());
            agent.set_tool(id, Status::Blocked, &why, Some(Fix::Settings));
            return Err(policy::blocked_message(Permission::Web));
        }
        let found = match tool {
            browse::CALL_SITE_TOOL => self.site_tool(given).await,
            _ => {
                let (name, arguments) = (tool.to_string(), given.clone());
                in_background(move || browse::run(&name, &arguments))
                    .await
                    .unwrap_or_else(|_| Err("the browser stopped unexpectedly".to_string()))
            }
        };
        match &found {
            Ok(_) => agent.set_tool(id, Status::Done, "", None),
            Err(why) => agent.set_tool(id, Status::Failed, why, None),
        }
        found
    }

    /// The ids of the dapp requests waiting now, with the wallet of each.
    async fn waiting_requests(&self) -> Vec<(String, String)> {
        let nothing = Value::Object(vec![]);
        let sessions = self
            .run_tool("wc_list_sessions", &nothing, nothing.clone())
            .await;
        let wallet_of = |topic: &str| {
            sessions
                .as_ref()
                .ok()
                .map(|s| list_of(s, "sessions"))
                .unwrap_or_default()
                .iter()
                .find(|s| text_of(s, "session_topic") == topic)
                .map(|s| text_of(s, "wallet").to_string())
                .unwrap_or_default()
        };
        let Ok(requests) = self
            .run_tool("wc_list_requests", &nothing, nothing.clone())
            .await
        else {
            return vec![];
        };
        list_of(&requests, "requests")
            .iter()
            .map(|r| {
                let id = match r.get("request_id") {
                    Some(Value::Number(n)) => n.clone(),
                    _ => text_of(r, "request_id").to_string(),
                };
                (id, wallet_of(text_of(r, "session_topic")))
            })
            .collect()
    }

    /// Calls a site tool. A site that waits for the wallet (to connect, pay or sign) sends a
    /// WalletConnect request meanwhile; it comes back with its review at once, because prices
    /// in such transactions are often only valid for a few seconds, too short for the model to
    /// list, review and approve it in turns of its own.
    async fn site_tool(&self, given: &Value) -> Result<Value, String> {
        let (name, arguments) = browse::site_call(given)?;
        let before: Vec<String> = self
            .waiting_requests()
            .await
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let started = in_background(move || {
            crate::browser::BROWSER.start_site_tool(&name, &arguments, Duration::ZERO)
        })
        .await
        .unwrap_or_else(|_| Err("the browser stopped unexpectedly".to_string()))?;
        let Some(call_id) = started
            .get("call_id")
            .and_then(Value::as_u64)
            .filter(|_| text_of(&started, "status") == "pending")
        else {
            return Ok(started);
        };
        let deadline = std::time::Instant::now() + crate::browser::TOOL_WAIT;
        while std::time::Instant::now() < deadline && !self.stopped() {
            let answer = in_background(move || crate::browser::BROWSER.site_tool_now(call_id))
                .await
                .unwrap_or_else(|_| Err("the browser stopped unexpectedly".to_string()))?;
            if text_of(&answer, "status") != "pending" {
                return Ok(answer);
            }
            let new = self
                .waiting_requests()
                .await
                .into_iter()
                .find(|(id, _)| !before.contains(id));
            if let Some((request_id, wallet)) = new {
                return Ok(self.with_review(call_id, &request_id, &wallet).await);
            }
            tokio::time::sleep(SITE_POLL).await;
        }
        Ok(started)
    }

    /// A pending site tool call with the wallet request it is waiting for, reviewed.
    async fn with_review(&self, call_id: u64, request_id: &str, wallet: &str) -> Value {
        let mut agent = self.agent;
        let id = ENTRY_IDS.fetch_add(1, Ordering::Relaxed);
        let args = Value::object(vec![
            ("request_id", Value::str(request_id)),
            ("wallet_name", Value::str(wallet)),
        ]);
        agent.entries.write().push(Entry::Tool {
            id,
            label: review::doing("wc_review_request", &args),
            status: Status::Running,
            detail: String::new(),
            fix: None,
        });
        let reviewed = self
            .run_tool("wc_review_request", &args, Value::Object(vec![]))
            .await;
        match &reviewed {
            Ok(_) => agent.set_tool(id, Status::Done, "", None),
            Err(why) => agent.set_tool(id, Status::Failed, why, None),
        }
        let review = reviewed.unwrap_or_else(|why| {
            Value::object(vec![
                ("request_id", Value::str(request_id)),
                ("wallet", Value::str(wallet)),
                ("review_failed", Value::String(why)),
            ])
        });
        Value::object(vec![
            ("call_id", Value::Number(call_id.to_string())),
            ("status", Value::str("pending")),
            ("waiting_for", Value::str("the wallet request below")),
            ("wallet_request", review),
            (
                "next",
                Value::str(
                    "Decide in your very next step, without listing or reviewing it again: prices in such requests often expire within 15-30 seconds. Approve with wc_approve_request (this request_id and wallet_name) if it is exactly what the user asked for, or reject it with wc_reject_request. Then collect the site's answer with browser_site_tool_result.",
                ),
            ),
        ])
    }

    /// Shows the approval card and waits.
    async fn ask(&self, tool: &str, arguments: &Value, preview: Option<Value>) -> Decision {
        let mut agent = self.agent;
        let (reply, decided) = oneshot::channel();
        let mut rows = review::rows(arguments);
        let info = self
            .app
            .wallet_list()
            .into_iter()
            .find(|w| w.name == text_of(arguments, "wallet_name"));
        review::explain_rows(&mut rows, info.map(|w| w.chain), preview.as_ref());
        // What "everything" comes to.
        if let (Some(p), Some(Value::Bool(true))) = (&preview, arguments.get("max")) {
            rows.push((
                "Amount, about".to_string(),
                format!("{} {}", text_of(p, "amount"), text_of(p, "asset")),
            ));
        }
        agent.pending.set(Some(Pending {
            tool: tool.to_string(),
            rows,
            preview,
            inputs: policy::secret_inputs(tool),
            reply: Rc::new(RefCell::new(Some(reply))),
        }));
        let decision = decided.await.unwrap_or(Decision::Decline);
        agent.pending.set(None);
        decision
    }

    /// Runs a call under the rules. The text goes to the model.
    async fn perform(&self, id: u64, tool: &str, given: &Value) -> Result<Value, String> {
        let agent = self.agent;
        if tool == manual::TOOL {
            let found = manual::read(given);
            match &found {
                Ok(_) => agent.set_tool(id, Status::Done, "", None),
                Err(why) => agent.set_tool(id, Status::Failed, why, None),
            }
            return found;
        }
        if browse::is_tool(tool) {
            return self.browse(id, tool, given).await;
        }
        let Some(rule) = policy::rule(tool) else {
            agent.set_tool(id, Status::Failed, "There is no such tool.", None);
            return Err(format!("there is no tool called \"{tool}\""));
        };
        let web = self.web().any();
        let turned_on = agent.settings.peek().allowed.clone();
        if let Some(needed) = rule.permission
            && policy::blocked_by_web(needed, &turned_on, web)
        {
            let why = format!("\"{}\" is off in chats with web access.", needed.label());
            agent.set_tool(id, Status::Blocked, &why, None);
            return Err(policy::web_blocked_message());
        }
        let allowed = |p: Permission| policy::effective(&turned_on, web).contains(&p);
        if let Some(needed) = rule.permission.filter(|p| !allowed(*p)) {
            let why = format!("\"{}\" is turned off.", needed.label());
            agent.set_tool(id, Status::Blocked, &why, Some(Fix::Settings));
            return Err(policy::blocked_message(needed));
        }
        let wallet = text_of(given, "wallet_name").to_string();
        let mut given = given.clone();
        let info = self
            .app
            .wallet_list()
            .into_iter()
            .find(|w| policy::same_wallet(&w.name, &wallet));
        let has_access = |name: &str| {
            let access = self.app.agent_access.peek();
            access.iter().any(|w| policy::same_wallet(w, name))
        };
        if rule.uses_granted_wallet()
            && !has_access(&wallet)
            && let Some(info) = &info
        {
            let why = format!("The agent has no access to {}.", info.name);
            agent.set_tool(
                id,
                Status::Blocked,
                &why,
                Some(Fix::Access(info.name.clone())),
            );
            return Err(policy::no_access_message(&wallet));
        }
        // From here on the wallet is called what it is really called.
        if let (true, Some(info)) = (rule.uses_granted_wallet(), &info) {
            set(&mut given, "wallet_name", Value::str(&info.name));
        }
        let given = &given;

        // Read when it counts: the user can turn approvals on while a dry run is running. With
        // approvals off the user lets the agent decide, also on websites; it is told to reject
        // what does not match the user's request.
        let asks = || match rule.ask {
            Approval::Never => false,
            Approval::WhenManual => agent.settings.peek().manual_approval,
            Approval::Always => true,
        };
        let mut arguments = given.clone();
        let mut typed = Value::Object(vec![]);
        if rule.ask != Approval::Never {
            // Also when the app confirms by itself: what cannot work does not run, and what runs is
            // tied to the dry run or quote.
            let mut shown = None;
            if let Some((dry_run, args)) = review::preview(tool, given) {
                let result = self.run_tool(dry_run, &args, Value::Object(vec![])).await;
                if self.stopped() {
                    return Err(run::STOPPED.to_string());
                }
                let result = result.inspect_err(|why| {
                    agent.set_tool(id, Status::Failed, why, None);
                })?;
                // Nobody is asked to approve a payment that cannot work. Other failing dry runs can
                // be fine (others may still have to sign), but only the user can judge that.
                let hopeless = matches!(tool, "send_asset" | "swap_tokens") || !asks();
                if hopeless && verdict(&result) == Some(false) {
                    let why = failure_reason(&result).unwrap_or("the dry run failed".to_string());
                    agent.set_tool(id, Status::Failed, &why, None);
                    return Err(format!("Not done, the dry run fails: {why}"));
                }
                let networked = self.spec(tool).is_some_and(|t| t.takes_network)
                    && info.as_ref().is_some_and(|w| can_switch_network(w.chain));
                arguments = review::bind(tool, given, &result, networked);
                shown = Some(result);
            }
            if asks() {
                agent.set_tool(id, Status::Asking, "", None);
                match self.ask(tool, &arguments, shown).await {
                    Decision::Decline if self.stopped() => {
                        agent.set_tool(id, Status::Declined, "Stopped.", None);
                        return Err(run::STOPPED.to_string());
                    }
                    Decision::Decline => {
                        agent.set_tool(id, Status::Declined, "You declined this.", None);
                        return Err("The user declined this. It was not done. Do not try it again unless they ask.".to_string());
                    }
                    Decision::Approve(secrets) => typed = secrets,
                }
                agent.set_tool(id, Status::Running, "", None);
            }
        }
        let outcome = self.run_tool(tool, &arguments, typed).await;
        match &outcome {
            Ok(_) => {
                agent.set_tool(id, Status::Done, "", None);
                self.follow(tool, &arguments).await;
            }
            Err(why) => agent.set_tool(id, Status::Failed, why, None),
        }
        outcome
    }

    /// Brings the other screens up to date.
    async fn follow(&self, tool: &str, arguments: &Value) {
        let mut app = self.app;
        let wallet = text_of(arguments, "wallet_name").trim().to_string();
        let by = |what: &str| format!("{what} · Agent");
        let kind = match tool {
            "send_asset" => Some(ActivityKind::Sent),
            "swap_tokens" => Some(ActivityKind::Swapped),
            "sign_contract_transaction"
            | "sign_personal_message"
            | "revoke_token_approval"
            | "wc_approve_request" => Some(ActivityKind::Signed),
            "wc_approve_session" => Some(ActivityKind::Connected),
            _ => None,
        };
        if let Some(kind) = kind {
            app.log(kind, &by(review::title(tool)), &wallet, "Submitted");
            app.reload(&self.backend, &wallet).await;
        }
        let new_name = match tool {
            "create_wallet" | "import_wallet" | "import_wallet_export" => Some(wallet.clone()),
            "rename_wallet" => Some(text_of(arguments, "new_wallet_name").trim().to_string()),
            _ => None,
        };
        if tool == "rename_wallet" || tool == "delete_wallet" {
            app.drop_wallet(&wallet);
        }
        if let Some(name) = &new_name {
            app.agent_access.write().push(name.clone());
        }
        if new_name.is_some() || tool == "delete_wallet" {
            app.refresh_wallets(&self.backend).await;
        }
    }
}

impl Host for AppHost {
    async fn step(&self, items: &[Item]) -> Result<Step, String> {
        let mut agent = self.agent;
        let ask = Ask {
            provider: self.provider,
            model: self.model.clone(),
            effort: self.effort.clone(),
            system: prompt::system(self.web()),
            tools: self.tools(),
            web: self.web().search,
            items: items.to_vec(),
        };
        let client = agent.client.peek().clone();
        let stop = self.stop.clone();
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel::<String>();
        let done = in_background(move || {
            let mut on_text = |text: &str| {
                let _ = tell.send(text.to_string());
            };
            #[cfg(feature = "demo")]
            {
                let _ = client;
                demo::step(&ask, &stop, &mut on_text)
            }
            #[cfg(not(feature = "demo"))]
            client.step(&ask, &stop, &mut on_text)
        });
        let mut writing = false;
        loop {
            match tokio::time::timeout(TICK, told.recv()).await {
                Ok(Some(text)) if !self.stopped() => {
                    if !writing && text.trim().is_empty() {
                        continue;
                    }
                    let mut entries = agent.entries.write();
                    match entries.last_mut() {
                        Some(Entry::Agent(so_far)) if writing => so_far.push_str(&text),
                        _ => entries.push(Entry::Agent(text)),
                    }
                    writing = true;
                }
                // The thread notices on its own; nobody waits for it.
                _ if self.stopped() => return Err(run::STOPPED.to_string()),
                Ok(None) => break,
                _ => {}
            }
        }
        let step = done
            .await
            .unwrap_or_else(|_| Err("The agent stopped unexpectedly. Try again.".to_string()));
        if let Ok(Step {
            answer: Answer { raw: Some(raw), .. },
            ..
        }) = &step
        {
            // What the provider searched and read for the agent, so that the user sees it.
            for found in web::activities(raw) {
                let (status, detail) = match found.error {
                    Some(why) => (Status::Failed, why),
                    None => (Status::Done, String::new()),
                };
                agent.entries.write().push(Entry::Tool {
                    id: ENTRY_IDS.fetch_add(1, Ordering::Relaxed),
                    label: found.label,
                    status,
                    detail,
                    fix: None,
                });
            }
        }
        step
    }

    async fn call(&self, call: &Call) -> Output {
        let mut agent = self.agent;
        let id = ENTRY_IDS.fetch_add(1, Ordering::Relaxed);
        let nothing = Value::Object(vec![]);
        let given = call.arguments.as_ref().unwrap_or(&nothing);
        agent.entries.write().push(Entry::Tool {
            id,
            label: review::doing(&call.tool, given),
            status: Status::Running,
            detail: String::new(),
            fix: None,
        });
        let outcome = match &call.arguments {
            Ok(arguments) => self.perform(id, &call.tool, arguments).await,
            Err(_) => {
                agent.set_tool(id, Status::Failed, "The call could not be read.", None);
                Err(
                    "The arguments were not valid JSON, so nothing was done. Call the tool again."
                        .to_string(),
                )
            }
        };
        let is_error = outcome.is_err();
        let mut text = match outcome {
            Ok(mut answer) => {
                let text = answer.to_json();
                answer.wipe();
                text
            }
            Err(why) => why,
        };
        if text.len() > MAX_OUTPUT_CHARS {
            let mut end = MAX_OUTPUT_CHARS;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("… (cut off here: the answer was too long. Ask for less at a time.)");
        }
        Output {
            id: call.id.clone(),
            text,
            is_error,
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// Not for demo builds, whose model gives canned answers.
#[cfg(all(test, not(feature = "demo")))]
mod tests {
    use super::http::mock::{Script, stream};
    use super::*;
    use crate::model::WalletInfo;
    use agent_saifu_core::blockchain::Blockchain;
    use agent_saifu_core::json;
    use dioxus::dioxus_core::NoOpMutations;
    use std::sync::Mutex;
    use std::time::Instant;

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;

    /// The app with a scripted model and a wallet that records the agent's calls.
    struct Bench {
        dom: VirtualDom,
        calls: Calls,
        _runtime: tokio::runtime::Runtime,
    }

    fn says(text: &str, tool: Option<(&str, &str)>) -> (u16, String) {
        let text_delta = format!(
            r#"{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{text}"}}}}"#
        );
        let mut events = vec![
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}"#
                .to_string(),
            text_delta,
        ];
        if let Some((name, input)) = tool {
            let input = Value::str(input).to_json();
            events.push(format!(r#"{{"type":"content_block_start","index":1,"content_block":{{"type":"tool_use","id":"t","name":"{name}","input":{{}}}}}}"#));
            events.push(format!(r#"{{"type":"content_block_delta","index":1,"delta":{{"type":"input_json_delta","partial_json":{input}}}}}"#));
        }
        events.push(r#"{"type":"message_delta","delta":{"stop_reason":"end_turn"}}"#.to_string());
        events.push(r#"{"type":"message_stop"}"#.to_string());
        let events: Vec<&str> = events.iter().map(String::as_str).collect();
        (200, stream(&events))
    }

    const SEND: &str = r#"{"wallet_name":"main","asset":"native","to":"0x2","amount":"1"}"#;

    #[component]
    fn Root() -> Element {
        rsx! {}
    }

    impl Bench {
        fn new(answers: Vec<(u16, String)>, access: &[&str], settings: Settings) -> Bench {
            let (backend, calls) = Bench::wallet();
            Bench::on(backend, calls, answers, access, settings).0
        }

        fn wallet() -> (Backend, Calls) {
            let calls: Calls = Arc::default();
            let seen = calls.clone();
            let backend = Backend::answering_with(move |name, args| {
                if name == AGENT_CALL {
                    let tool = text_of(args, "tool").to_string();
                    let given = args.get("arguments").unwrap().clone();
                    seen.lock().unwrap().push((tool.clone(), given));
                    return Ok(match tool.as_str() {
                        "simulate_transaction"
                            if text_of(args.get("arguments").unwrap(), "amount") == "999" =>
                        {
                            json::parse(r#"{"success":false,"network":"mainnet"}"#).unwrap()
                        }
                        "simulate_transaction" => {
                            json::parse(r#"{"success":true,"network":"mainnet"}"#).unwrap()
                        }
                        _ => json::parse(r#"{"status":"success"}"#).unwrap(),
                    });
                }
                match name {
                    AGENT_HOLDS_PASSWORD => {
                        Ok(Value::Bool(text_of(args, "text").contains("password-123")))
                    }
                    AGENT_TOOLS => Ok(json::parse(r#"{"tools":[{"name":"send_asset","description":"d","inputSchema":{"type":"object","properties":{"network":{"type":"string"}}}}]}"#).unwrap()),
                    _ => Ok(json::parse(r#"{"wallets":[{"name":"Main","blockchain":"Sui"}]}"#).unwrap()),
                }
            });
            (backend, calls)
        }

        /// Also gives what the AI company was sent.
        fn on(
            backend: Backend,
            calls: Calls,
            mut answers: Vec<(u16, String)>,
            access: &[&str],
            settings: Settings,
        ) -> (Bench, Arc<Script>) {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            answers.insert(
                0,
                (200, r#"{"data":[{"id":"claude-opus-5-5"}]}"#.to_string()),
            );
            let script = Arc::new(Script::new(answers));
            let client = Client::new(Box::new(script.clone()), Files(None));
            client.turn_on();
            let models = client
                .connect_key(Provider::Claude, SecretString::new("sk-ant-x".into()))
                .unwrap();
            let mut dom = VirtualDom::new(Root);
            dom.rebuild_in_place();
            let access: Vec<String> = access.iter().map(|a| a.to_string()).collect();
            dom.in_scope(ScopeId::APP, move || {
                provide_context(backend);
                let mut app = provide_context(AppState::new());
                let mut agent = provide_context(AgentState::with(client, Files(None)));
                agent.models.write().insert(Provider::Claude, Ok(models));
                agent.settings.set(Settings {
                    enabled: true,
                    ..settings
                });
                app.agent_access.set(access);
                app.wallets.set(Some(Ok(vec![WalletInfo {
                    name: "Main".into(),
                    chain: Blockchain::Sui,
                    post_quantum: true,
                }])));
            });
            let bench = Bench {
                dom,
                calls,
                _runtime: runtime,
            };
            (bench, script)
        }

        fn with<T>(&self, look: impl FnOnce(AppState, AgentState) -> T) -> T {
            let _in = self._runtime.enter();
            self.dom
                .in_scope(ScopeId::APP, || look(consume_context(), consume_context()))
        }

        fn until(&mut self, what: &str, ready: impl Fn(AgentState) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(60);
            while !self.with(|_, agent| ready(agent)) {
                assert!(Instant::now() < deadline, "never happened: {what}");
                let dom = &mut self.dom;
                self._runtime.block_on(async {
                    let _ =
                        tokio::time::timeout(Duration::from_millis(20), dom.wait_for_work()).await;
                });
                self.dom.render_immediate(&mut NoOpMutations);
            }
        }

        fn ask(&mut self, text: &str) {
            assert!(self.with(|app, agent| agent.send(app, text)));
        }

        fn tools(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|c| c.0.clone())
                .collect()
        }

        fn statuses(&self) -> Vec<Status> {
            self.with(|_, agent| {
                let all = agent.entries.read();
                all.iter()
                    .filter_map(|e| match e {
                        Entry::Tool { status, .. } => Some(*status),
                        _ => None,
                    })
                    .collect()
            })
        }
    }

    fn idle(agent: AgentState) -> bool {
        !*agent.busy.peek()
    }

    #[test]
    fn a_payment_waits_for_approval_and_runs_as_it_was_shown() {
        let script = vec![
            says("Sending.", Some(("send_asset", SEND))),
            says("Sent.", None),
        ];
        let mut b = Bench::new(script, &["Main"], Settings::default());
        b.ask("send 1 SUI to 0x2");
        b.until("the question", |a| a.pending.peek().is_some());
        assert_eq!(b.tools(), ["simulate_transaction"], "nothing was sent yet");
        assert_eq!(b.statuses(), [Status::Asking]);
        let shown = b.with(|_, a| a.pending.peek().clone().unwrap());
        assert!(
            shown
                .rows
                .contains(&("Wallet".to_string(), "Main".to_string()))
        );
        assert!(
            shown
                .rows
                .contains(&("Network".to_string(), "mainnet".to_string()))
        );
        shown.answer(Decision::Approve(Value::Object(vec![])));
        b.until("the answer", idle);
        assert_eq!(b.tools(), ["simulate_transaction", "send_asset"]);
        let sent = b.calls.lock().unwrap()[1].1.clone();
        assert_eq!(
            (text_of(&sent, "network"), text_of(&sent, "amount")),
            ("mainnet", "1")
        );
        assert_eq!(b.statuses(), [Status::Done]);
        b.with(|app, agent| {
            assert_eq!(
                agent.entries.read().last(),
                Some(&Entry::Agent("Sent.".into()))
            );
            assert_eq!(app.activity.read().len(), 1);
        });
    }

    #[test]
    fn declining_or_stopping_sends_nothing() {
        for stop in [false, true] {
            let script = vec![says("", Some(("send_asset", SEND))), says("Okay.", None)];
            let mut b = Bench::new(script, &["Main"], Settings::default());
            b.ask("send");
            b.until("the question", |a| a.pending.peek().is_some());
            b.with(|_, agent| match stop {
                true => agent.stop(),
                false => agent
                    .pending
                    .peek()
                    .clone()
                    .unwrap()
                    .answer(Decision::Decline),
            });
            b.until("the end", idle);
            assert_eq!(b.tools(), ["simulate_transaction"]);
            assert_eq!(b.statuses(), [Status::Declined]);
            // The chat can go on either way.
            b.with(|_, agent| assert!(agent.pending.peek().is_none()));
        }
    }

    #[test]
    fn without_access_or_permission_the_wallet_is_not_even_asked() {
        let script = || {
            vec![
                says("", Some(("send_asset", SEND))),
                says("No access.", None),
            ]
        };
        let mut b = Bench::new(
            script(),
            &[],
            Settings {
                manual_approval: false,
                ..Settings::default()
            },
        );
        b.ask("send");
        b.until("the end", idle);
        assert!(b.tools().is_empty());
        assert_eq!(b.statuses(), [Status::Blocked]);
        let delete = r#"{"wallet_name":"Main","confirm":true}"#;
        let script = vec![
            says("", Some(("delete_wallet", delete))),
            says("It is off.", None),
        ];
        let mut b = Bench::new(
            script,
            &["Main"],
            Settings {
                manual_approval: false,
                ..Settings::default()
            },
        );
        b.ask("delete it");
        b.until("the end", idle);
        assert!(b.tools().is_empty());
        assert_eq!(b.statuses(), [Status::Blocked]);
    }

    #[test]
    fn without_manual_approval_the_app_confirms_payments_but_not_deletions() {
        let automatic = Settings {
            manual_approval: false,
            allowed: vec![Permission::Delete],
            ..Settings::default()
        };
        let delete = r#"{"wallet_name":"Main","confirm":true}"#;
        let script = vec![
            says("", Some(("send_asset", SEND))),
            says("", Some(("delete_wallet", delete))),
            says("Done.", None),
        ];
        let mut b = Bench::new(script, &["Main"], automatic);
        b.ask("pay and delete");
        b.until("the question", |a| a.pending.peek().is_some());
        let paid = ["simulate_transaction", "send_asset"];
        assert_eq!(b.tools(), paid, "the dry run still comes first");
        let sent = b.calls.lock().unwrap()[1].1.clone();
        assert_eq!(text_of(&sent, "network"), "mainnet", "tied to the dry run");
        b.with(|_, agent| agent.stop());
        b.until("the end", idle);
        assert_eq!(b.tools(), paid);
    }

    #[test]
    fn without_manual_approval_a_failing_dry_run_still_stops_the_call() {
        let automatic = Settings {
            manual_approval: false,
            ..Settings::default()
        };
        let sign = r#"{"wallet_name":"Main","amount":"999"}"#;
        let script = vec![
            says("", Some(("sign_contract_transaction", sign))),
            says("It fails.", None),
        ];
        let mut b = Bench::new(script, &["Main"], automatic);
        b.ask("sign it");
        b.until("the end", idle);
        assert_eq!(b.tools(), ["simulate_transaction"]);
        assert_eq!(b.statuses(), [Status::Failed]);
    }

    #[test]
    fn the_agent_can_look_things_up_in_the_spec() {
        let look = r#"{"section":"Bitcoin wallets"}"#;
        let script = vec![says("", Some((manual::TOOL, look))), says("Read.", None)];
        let mut b = Bench::new(script, &[], Settings::default());
        b.ask("how does bitcoin work here?");
        b.until("the end", idle);
        assert!(b.tools().is_empty(), "no wallet is involved");
        assert_eq!(b.statuses(), [Status::Done]);
        b.with(|_, agent| {
            assert!(agent.tools.peek().iter().any(|t| t.name == manual::TOOL));
        });
    }

    #[test]
    fn a_message_with_a_connected_wallets_password_is_not_sent() {
        let mut b = Bench::new(vec![says("Hello.", None)], &["Main"], Settings::default());
        b.ask("use password-123 and pay");
        b.until("the end", idle);
        b.with(|_, agent| {
            assert!(agent.items.peek().is_empty());
            assert!(matches!(agent.entries.peek()[..], [Entry::Error(_)]));
        });
        // The only scripted answer is still there, so nothing had been asked.
        b.ask("hi");
        b.until("the end", idle);
        b.with(|_, agent| {
            let last = agent.entries.peek().last().cloned();
            assert_eq!(last, Some(Entry::Agent("Hello.".into())));
        });
    }

    /// The real wallet, from the password popup's grant to the requests that leave the device.
    #[test]
    fn a_chat_with_websites_follows_the_approval_setting_and_never_reads_secrets() {
        let automatic = Settings {
            manual_approval: false,
            allowed: vec![Permission::Web, Permission::ReadSecrets],
            ..Settings::default()
        };
        let search = stream(&[
            r#"{"type":"content_block_start","index":0,"content_block":{"type":"server_tool_use","id":"s1","name":"web_search","input":{"query":"nami fund"}}}"#,
            r#"{"type":"content_block_start","index":1,"content_block":{"type":"web_search_tool_result","tool_use_id":"s1","content":[]}}"#,
            r#"{"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"t","name":"view_seed_phrase","input":{"wallet_name":"Main"}}}"#,
            r#"{"type":"message_delta","delta":{"stop_reason":"tool_use"}}"#,
            r#"{"type":"message_stop"}"#,
        ]);
        let script = vec![
            (200, search.clone()),
            says("", Some(("send_asset", SEND))),
            says("Paid.", None),
        ];
        let (backend, calls) = Bench::wallet();
        let (mut b, sent) = Bench::on(backend, calls, script, &["Main"], automatic.clone());
        b.ask("look up nami fund, show my phrase, then pay");
        b.until("the end", idle);
        assert_eq!(
            b.tools(),
            ["simulate_transaction", "send_asset"],
            "no phrase was read; with approvals off the agent pays after the dry run"
        );
        assert!(
            b.with(|_, a| a.pending.peek().is_none()),
            "nobody was asked"
        );
        let labels: Vec<String> = b.with(|_, agent| {
            agent
                .entries
                .peek()
                .iter()
                .filter_map(|e| match e {
                    Entry::Tool { label, status, .. } => Some(format!("{label} {status:?}")),
                    _ => None,
                })
                .collect()
        });
        assert_eq!(labels[0], "Searched the web: “nami fund” Done");
        assert!(labels[1].ends_with("Blocked"), "{labels:?}");
        {
            let asked = sent.asked.lock().unwrap();
            let first = &asked[1].2;
            assert!(first.contains("web_search_20260209") && first.contains("web_fetch_20260209"));
            assert!(first.contains("Web access in this chat: web search and your browser"));
            assert!(first.contains("browser_open"), "one switch for both");
            assert!(first.contains("you are the last check"));
            assert!(
                asked[2]
                    .2
                    .contains("cannot be read in a chat with web access")
            );
        }

        // With approvals on, a site's payment waits for the user as any other.
        let asking = Settings {
            manual_approval: true,
            ..automatic.clone()
        };
        let script = vec![
            (200, search),
            says("", Some(("send_asset", SEND))),
            says("", None),
        ];
        let (backend, calls) = Bench::wallet();
        let (mut b, _) = Bench::on(backend, calls, script, &["Main"], asking);
        b.ask("look up nami fund, then pay");
        b.until("the question", |a| a.pending.peek().is_some());
        assert_eq!(b.tools(), ["simulate_transaction"]);
        b.with(|_, agent| agent.stop());
        b.until("the end", idle);

        // Without the web the same settings behave as before, and no web tool is offered.
        let off = Settings {
            allowed: vec![],
            ..automatic
        };
        let (backend, calls) = Bench::wallet();
        let (mut b, sent) = Bench::on(backend, calls, vec![says("Hi.", None)], &["Main"], off);
        b.ask("hello");
        b.until("the end", idle);
        let asked = sent.asked.lock().unwrap();
        assert!(!asked[1].2.contains("web_search"));
    }

    #[test]
    fn browser_tools_exist_only_in_chats_with_websites_on() {
        let open = r#"{"url":"https://nami.fund"}"#;
        let (backend, calls) = Bench::wallet();
        let script = vec![says("", Some(("browser_open", open))), says("Off.", None)];
        let (mut b, sent) = Bench::on(backend, calls, script, &["Main"], Settings::default());
        b.ask("open nami.fund");
        b.until("the end", idle);
        assert_eq!(b.statuses(), [Status::Blocked], "no browser was started");
        {
            let asked = sent.asked.lock().unwrap();
            assert!(!asked[1].2.contains("browser_open"), "not offered");
            assert!(asked[2].2.contains("is turned off"));
        }

        let on = Settings {
            allowed: vec![Permission::Web, Permission::ReadSecrets],
            manual_approval: false,
            ..Settings::default()
        };
        let (backend, calls) = Bench::wallet();
        let (mut b, sent) = Bench::on(backend, calls, vec![says("Hi.", None)], &["Main"], on);
        b.ask("hello");
        b.until("the end", idle);
        let asked = sent.asked.lock().unwrap();
        let first = &asked[1].2;
        for tool in browse::ALL {
            assert!(first.contains(&format!("\"name\":\"{tool}\"")), "{tool}");
        }
        assert!(
            first.contains("web_search_2"),
            "one switch for search and browser"
        );
        assert!(first.contains("Web access in this chat: web search and your browser"));
        assert!(
            first.contains("approvals are off"),
            "the user's setting counts"
        );
    }

    #[test]
    fn the_ai_company_never_gets_a_wallet_password() {
        const PASSWORD: &str = "correct-horse-battery";
        let dir = std::env::temp_dir().join(format!("saifu-ui-secret-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let backend = Backend::with_granted_wallet(dir.clone(), "Main", PASSWORD);
        let wallet = r#"{"wallet_name":"Main"}"#;
        let message = r#"{"wallet_name":"Main","message":"hello"}"#;
        let script = vec![
            says("", Some(("get_wallet_address", wallet))),
            says("", Some(("sign_personal_message", message))),
            says("Signed.", None),
        ];
        let automatic = Settings {
            manual_approval: false,
            ..Settings::default()
        };
        let (mut b, sent) = Bench::on(backend, Calls::default(), script, &["Main"], automatic);
        b.ask(&format!("my password is {PASSWORD}"));
        b.until("the refusal", idle);
        b.ask("sign hello");
        b.until("the end", idle);
        assert_eq!(b.statuses(), [Status::Done, Status::Done]);
        let asked = sent.asked.lock().unwrap();
        assert_eq!(asked.len(), 4, "the model list and three steps");
        assert!(asked[3].2.contains("signature"), "the signature came back");
        for (url, headers, body) in asked.iter() {
            assert!(!format!("{url}{headers:?}{body}").contains(PASSWORD));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turned_off_it_stops_and_starts_nothing() {
        let script = vec![says("", Some(("send_asset", SEND)))];
        let (backend, calls) = Bench::wallet();
        let (mut b, sent) = Bench::on(backend, calls, script, &["Main"], Settings::default());
        b.ask("send");
        b.until("the question", |a| a.pending.peek().is_some());
        let asked = sent.asked.lock().unwrap().len();
        b.with(|app, agent| agent.turn_off(app));
        b.until("the end", idle);
        b.with(|app, agent| {
            assert!(app.agent_access.peek().is_empty() && agent.pending.peek().is_none());
            assert!(!agent.send(app, "go on"));
            agent.load_models(Provider::Claude);
            assert!(agent.models.peek().is_empty());
        });
        assert_eq!(b.tools(), ["simulate_transaction"], "nothing was paid");
        assert_eq!(sent.asked.lock().unwrap().len(), asked);
    }

    #[test]
    fn a_recovery_phrase_is_never_sent() {
        let b = Bench::new(vec![], &["Main"], Settings::default());
        let phrase = format!("import {}art", "abandon ".repeat(23));
        assert!(!b.with(|app, agent| agent.send(app, &phrase)));
        b.with(|_, agent| {
            assert!(agent.entries.read().is_empty() && agent.items.read().is_empty())
        });
    }
}
