//! App-wide state shared by every screen through a Dioxus context.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use agent_saifu_core::json::Value;
use dioxus::core::spawn_forever;
use dioxus::prelude::*;

use crate::backend::{Args, Backend, FORGET, REFRESH, SWITCH_NETWORK, TOKEN_ICONS, UNLOCK};
use crate::fmt::{can_switch_network, network_label};
use crate::images::icon_key;
use crate::model::{
    Asset, ObjectList, Snapshot, SuiObject, WalletInfo, WcProposal, WcRequest, WcSession,
    parse_balances, parse_proposals, parse_requests, parse_sessions, parse_wallets,
};
use crate::tokens::Hit;
use crate::widgets::Task;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Wallet,
    Swap,
    Activity,
    Agent,
    Settings,
}

/// A swap the user is about to review.
#[derive(Clone, PartialEq, Debug)]
pub struct SwapDraft {
    pub from_token: String,
    pub from_symbol: String,
    pub to_token: String,
    pub to_symbol: String,
    pub amount: String,
    pub chain_id: Option<u64>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Sheet {
    Wallets,
    Create,
    Import,
    Rename,
    Delete,
    Unlock,
    /// Optionally starts with this asset (`native` or a contract) selected.
    Send(Option<String>),
    Receive,
    Asset(Asset),
    Object(SuiObject),
    SwapReview(SwapDraft),
    Slippage,
    Security,
    SeedPhrase,
    PrivateKey,
    Export,
    Advanced,
    SignMessage,
    Contract,
    ReadContract,
    Lookup,
    Networks,
    Tokens,
    Approvals,
    Connect,
    Sessions,
    Session(String),
    Proposal(String),
    About,
    AgentSettings,
    /// Lets the agent use this wallet.
    AgentAccess(String),
    /// Shown once, after the first sign-in with ChatGPT.
    AgentPlan,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActivityKind {
    Sent,
    Received,
    Swapped,
    Signed,
    Connected,
}

#[derive(Clone, PartialEq, Debug)]
pub struct ActivityItem {
    pub kind: ActivityKind,
    pub title: String,
    pub detail: String,
    pub status: String,
    pub at: u64,
}

#[derive(Clone, Copy)]
pub struct AppState {
    pub tab: Signal<Tab>,
    /// The transaction screen for this pending request, when open.
    pub screen: Signal<Option<String>>,
    pub sheet: Signal<Option<Sheet>>,
    pub wallets: Signal<Option<Result<Vec<WalletInfo>, String>>>,
    pub selected: Signal<Option<String>>,
    /// What each unlocked wallet showed last, kept in memory until the app closes. Holds only
    /// public facts (address, balances); the wallet's keys stay locked.
    pub snapshots: Signal<Vec<Snapshot>>,
    /// Where each token's icon is, by `images::icon_key`. `None`: asked for, not known (yet).
    pub icons: Signal<HashMap<String, Option<String>>>,
    /// The objects last listed for a Sui wallet; dropped by a refresh.
    pub objects: Signal<Option<ObjectList>>,
    /// Masks balances on screen without forgetting them.
    pub hidden: Signal<bool>,
    pub refreshing: Signal<bool>,
    pub requests: Signal<Vec<WcRequest>>,
    pub sessions: Signal<Vec<WcSession>>,
    pub proposals: Signal<Vec<WcProposal>>,
    pub popup: Signal<Option<String>>,
    pub seen: Signal<Vec<String>>,
    pub toast: Signal<Option<(u64, String)>>,
    pub activity: Signal<Vec<ActivityItem>>,
    pub history: Signal<Option<(String, Value)>>,
    pub slippage_bps: Signal<u64>,
    /// The wallets the user gave the agent access to. Their passwords are on the wallet's thread.
    pub agent_access: Signal<Vec<String>>,
}

static TOAST_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `Just now`, `5 min ago`, `2 h ago`, `3 d ago`.
pub fn ago(then: u64, now: u64) -> String {
    let s = now.saturating_sub(then);
    match s {
        0..=59 => "Just now".to_string(),
        60..=3599 => format!("{} min ago", s / 60),
        3600..=86399 => format!("{} h ago", s / 3600),
        _ => format!("{} d ago", s / 86400),
    }
}

impl AppState {
    pub fn new() -> AppState {
        AppState {
            tab: Signal::new(Tab::Wallet),
            screen: Signal::new(None),
            sheet: Signal::new(None),
            wallets: Signal::new(None),
            selected: Signal::new(None),
            snapshots: Signal::new(vec![]),
            icons: Signal::new(HashMap::new()),
            objects: Signal::new(None),
            hidden: Signal::new(false),
            refreshing: Signal::new(false),
            requests: Signal::new(vec![]),
            sessions: Signal::new(vec![]),
            proposals: Signal::new(vec![]),
            popup: Signal::new(None),
            seen: Signal::new(vec![]),
            toast: Signal::new(None),
            activity: Signal::new(vec![]),
            history: Signal::new(None),
            slippage_bps: Signal::new(100),
            agent_access: Signal::new(vec![]),
        }
    }

    pub fn open(mut self, sheet: Sheet) {
        self.sheet.set(Some(sheet));
    }

    pub fn close(mut self) {
        self.sheet.set(None);
    }

    pub fn go(mut self, tab: Tab) {
        self.screen.set(None);
        self.tab.set(tab);
    }

    pub fn open_request(mut self, id: &str) {
        self.popup.set(None);
        self.sheet.set(None);
        self.screen.set(Some(id.to_string()));
    }

    pub fn wallet_list(&self) -> Vec<WalletInfo> {
        match &*self.wallets.read() {
            Some(Ok(list)) => list.clone(),
            _ => vec![],
        }
    }

    /// The wallet the app is working with; the first one until the user picks another.
    pub fn current(&self) -> Option<WalletInfo> {
        let list = self.wallet_list();
        let chosen = self.selected.read().clone();
        chosen
            .and_then(|n| list.iter().find(|w| w.name == n).cloned())
            .or_else(|| list.first().cloned())
    }

    /// What the current wallet last showed, even while balances are masked.
    pub fn current_snapshot(&self) -> Option<Snapshot> {
        let wallet = self.current()?;
        self.snapshots
            .read()
            .iter()
            .find(|s| s.wallet == wallet.name)
            .cloned()
    }

    /// The network on screen for this Sui or Solana wallet, to name in its calls: an agent may
    /// switch the wallet meanwhile, and a payment must still go where the screen says. Empty
    /// (the wallet's own network) while the wallet was not unlocked yet, and for other chains.
    pub fn call_network(&self, wallet: &WalletInfo) -> String {
        if !can_switch_network(wallet.chain) {
            return String::new();
        }
        self.snapshots
            .read()
            .iter()
            .find(|s| s.wallet == wallet.name)
            .map(|s| s.network.clone())
            .unwrap_or_default()
    }

    /// The same, or `None` while balances are masked.
    pub fn visible_snapshot(&self) -> Option<Snapshot> {
        if *self.hidden.read() {
            return None;
        }
        self.current_snapshot()
    }

    /// Asks where the icons of these tokens are, unless that is known. One call per network, so
    /// a wallet full of tokens does not mean a request for each. Call it from a component: the
    /// backend is a context, which background tasks do not see.
    pub fn load_icons(mut self, network: &str, tokens: Vec<(Option<u64>, String)>) {
        let mut groups: Vec<(Option<u64>, bool, Vec<String>)> = vec![];
        for (chain, token) in tokens {
            let key = icon_key(chain, &token);
            if matches!(self.icons.peek().get(&key), Some(Some(_))) {
                continue;
            }
            // Sui, Solana and Bitcoin have one native coin each, whose icon is built in.
            if chain.is_none() && token == "native" {
                continue;
            }
            self.icons.write().insert(key, None);
            let sui = chain.is_none() && token.contains("::");
            match groups.iter_mut().find(|g| g.0 == chain && g.1 == sui) {
                Some(group) => group.2.push(token),
                None => groups.push((chain, sui, vec![token])),
            }
        }
        let backend = consume_context::<Backend>();
        for (chain, sui, tokens) in groups {
            let backend = backend.clone();
            let net = match (chain, sui) {
                (Some(_), _) => "ethereum",
                (None, true) => "sui",
                (None, false) => "solana",
            };
            let list = tokens.iter().map(|t| Value::str(t)).collect();
            let args = Args::new()
                .text("network", net)
                .opt_int("chain_id", chain)
                .opt("bound_to", if chain.is_none() { network } else { "" })
                .value("tokens", Value::Array(list))
                .build();
            spawn_forever(async move {
                let Ok(answer) = backend.call(TOKEN_ICONS, args).await else {
                    return;
                };
                let found = answer.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut icons = self.icons.write();
                for (token, url) in tokens.iter().zip(found) {
                    if let Some(url) = url.as_str() {
                        icons.insert(icon_key(chain, token), Some(url.to_string()));
                    }
                }
            });
        }
    }

    /// Search results name their icons themselves.
    pub fn remember_icons(mut self, chain: Option<u64>, hits: &[Hit]) {
        let mut icons = self.icons.write();
        for hit in hits {
            if let Some(url) = &hit.icon {
                icons
                    .entry(icon_key(chain, &hit.address))
                    .or_default()
                    .get_or_insert_with(|| url.clone());
            }
        }
    }

    pub fn store_snapshot(mut self, snapshot: Snapshot) {
        let mut all = self.snapshots.write();
        match all.iter_mut().find(|s| s.wallet == snapshot.wallet) {
            Some(slot) => *slot = snapshot,
            None => all.push(snapshot),
        }
    }

    pub fn set_hidden(mut self, hidden: bool) {
        self.hidden.set(hidden);
    }

    /// Picks a wallet and, when it was unlocked before, refreshes it without a password.
    pub fn select(mut self, name: &str) {
        self.selected.set(Some(name.to_string()));
        self.history.set(None);
        if self.snapshots.peek().iter().any(|s| s.wallet == name) {
            self.refresh();
        }
    }

    /// Reads the current wallet's balances again. Needs no password once the wallet has been
    /// unlocked in this session; a wallet that never was is sent to the unlock sheet instead.
    /// One attempt only: a failure is shown and the user can press refresh again.
    pub fn refresh(mut self) {
        let Some(wallet) = self.current() else { return };
        if self.current_snapshot().is_none() {
            self.open(Sheet::Unlock);
            return;
        }
        if *self.refreshing.peek() {
            return;
        }
        self.refreshing.set(true);
        self.objects.set(None);
        let backend = consume_context::<Backend>();
        // Not `spawn`: that ties the task to the calling screen, and a sheet that closes right
        // after asking (picking a wallet, sending) would cancel it and leave the spinner on.
        spawn_forever(async move {
            let args = Args::new().text("wallet_name", &wallet.name).build();
            match backend.call(REFRESH, args).await {
                Ok(answer) => self.store_snapshot(parse_balances(&wallet.name, &answer)),
                Err(message) => self.toast(&format!("Could not refresh: {message}")),
            }
            self.refreshing.set(false);
        });
    }

    /// Unlocks a wallet with its password (the one time it is needed) and keeps its public side.
    pub fn unlock_in_background(self, wallet: &str, password: &str) {
        let backend = consume_context::<Backend>();
        let (wallet, password) = (wallet.to_string(), password.to_string());
        spawn_forever(async move {
            let args = Args::new()
                .text("wallet_name", &wallet)
                .text("password", &password)
                .build();
            if let Ok(answer) = backend.call(UNLOCK, args).await {
                self.store_snapshot(parse_balances(&wallet, &answer));
            }
        });
    }

    /// Saves another network in the wallet and shows its balances there. Not tied to the calling
    /// screen: closing it must not leave the old network on display.
    pub fn switch_network(
        mut self,
        wallet: &WalletInfo,
        network: &str,
        password: &str,
        mut task: Signal<Task>,
    ) {
        if task.peek().is_busy() {
            return;
        }
        task.set(Task::Busy);
        let backend = consume_context::<Backend>();
        let (wallet, network) = (wallet.clone(), network.to_string());
        let args = Args::new()
            .text("wallet_name", &wallet.name)
            .text("network", &network)
            .text("password", password)
            .build();
        spawn_forever(async move {
            let outcome = match backend.call(SWITCH_NETWORK, args).await {
                Ok(answer) => {
                    self.store_snapshot(parse_balances(&wallet.name, &answer));
                    self.objects.set(None);
                    self.history.set(None);
                    self.toast(&format!(
                        "{} is now on {}.",
                        wallet.name,
                        network_label(wallet.chain, &network)
                    ));
                    Task::Done(answer)
                }
                Err(message) => Task::Failed(message),
            };
            if let Ok(mut shown) = task.try_write() {
                *shown = outcome;
            }
        });
    }

    /// Drops what the screens remember of a wallet.
    pub fn drop_wallet(mut self, name: &str) {
        self.snapshots.write().retain(|s| s.wallet != name);
        self.agent_access.write().retain(|w| w != name);
        self.objects.set(None);
        if self.selected.peek().as_deref() == Some(name) {
            self.selected.set(None);
        }
    }

    /// Reads a wallet's balances again if it was unlocked before. For background tasks.
    pub async fn reload(self, backend: &Backend, name: &str) {
        if self.snapshots.peek().iter().any(|s| s.wallet == name) {
            let args = Args::new().text("wallet_name", name).build();
            if let Ok(answer) = backend.call(REFRESH, args).await {
                self.store_snapshot(parse_balances(name, &answer));
            }
        }
    }

    /// Drops what the app remembers of a wallet (after it is renamed or removed).
    pub fn forget(self, name: &str) {
        self.drop_wallet(name);
        let backend = consume_context::<Backend>();
        let args = Args::new().text("wallet_name", name).build();
        spawn_forever(async move {
            let _ = backend.call(FORGET, args).await;
        });
    }

    pub fn toast(mut self, message: &str) {
        let id = TOAST_SEQ.fetch_add(1, Ordering::Relaxed);
        self.toast.set(Some((id, message.to_string())));
        spawn_forever(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if self.toast.peek().as_ref().map(|t| t.0) == Some(id) {
                self.toast.set(None);
            }
        });
    }

    pub fn log(mut self, kind: ActivityKind, title: &str, detail: &str, status: &str) {
        self.activity.write().insert(
            0,
            ActivityItem {
                kind,
                title: title.to_string(),
                detail: detail.to_string(),
                status: status.to_string(),
                at: now_secs(),
            },
        );
    }

    pub fn request(&self, id: &str) -> Option<WcRequest> {
        self.requests.read().iter().find(|r| r.id == id).cloned()
    }

    pub fn session_for(&self, request: &WcRequest) -> Option<WcSession> {
        self.sessions
            .read()
            .iter()
            .find(|s| s.topic == request.session_topic)
            .cloned()
    }

    pub async fn refresh_wallets(mut self, backend: &Backend) {
        let result = backend
            .call("list_wallets", Args::new().build())
            .await
            .map(|v| parse_wallets(&v));
        self.wallets.set(Some(result));
    }

    /// Unlocks nothing: lists what connected apps are waiting on and raises the popup for news.
    pub async fn poll_walletconnect(mut self, backend: &Backend) {
        if let Ok(v) = backend.call("wc_list_sessions", Args::new().build()).await {
            self.sessions.set(parse_sessions(&v));
        }
        if let Ok(v) = backend.call("wc_list_proposals", Args::new().build()).await {
            self.proposals.set(parse_proposals(&v));
        }
        if let Ok(v) = backend.call("wc_list_requests", Args::new().build()).await {
            let requests = parse_requests(&v);
            let open = self.screen.peek().clone();
            let newest = requests
                .iter()
                .rev()
                .find(|r| !self.seen.peek().contains(&r.id) && open.as_deref() != Some(&r.id))
                .map(|r| r.id.clone());
            for r in &requests {
                if !self.seen.peek().contains(&r.id) {
                    self.seen.write().push(r.id.clone());
                }
            }
            if let Some(id) = newest {
                self.popup.set(Some(id));
            }
            let shown = self.popup.peek().clone();
            if let Some(shown) = shown
                && !requests.iter().any(|r| r.id == shown)
            {
                self.popup.set(None);
            }
            self.requests.set(requests);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::CallResult;

    #[test]
    fn describes_elapsed_time() {
        assert_eq!(ago(100, 100), "Just now");
        assert_eq!(ago(100, 130), "Just now");
        assert_eq!(ago(100, 400), "5 min ago");
        assert_eq!(ago(0, 7300), "2 h ago");
        assert_eq!(ago(0, 200_000), "2 d ago");
        assert_eq!(ago(500, 100), "Just now");
    }

    fn slow_balances(_tool: &str) -> CallResult {
        std::thread::sleep(Duration::from_millis(100));
        Ok(
            agent_saifu_core::json::parse(r#"{"name":"w","address":"0xfresh","assets":[]}"#)
                .unwrap(),
        )
    }

    #[component]
    fn Root() -> Element {
        use_context_provider(|| Backend::answering(slow_balances));
        let mut state = use_context_provider(AppState::new);
        use_hook(|| {
            state.wallets.set(Some(Ok(vec![WalletInfo {
                name: "w".to_string(),
                chain: agent_saifu_core::blockchain::Blockchain::Ethereum,
                post_quantum: false,
            }])));
            state.store_snapshot(Snapshot {
                wallet: "w".to_string(),
                address: "0xold".to_string(),
                network: String::new(),
                assets: vec![],
                error: None,
            });
        });
        let show = use_signal(|| true);
        rsx! {
            if show() {
                ClosingSheet { show }
            }
        }
    }

    fn switched(tool: &str) -> CallResult {
        assert_eq!(tool, SWITCH_NETWORK);
        std::thread::sleep(Duration::from_millis(100));
        Ok(agent_saifu_core::json::parse(
            r#"{"name":"s","address":"0x1","network":{"name":"testnet"},"assets":[]}"#,
        )
        .unwrap())
    }

    fn sui_wallet() -> WalletInfo {
        WalletInfo {
            name: "s".to_string(),
            chain: agent_saifu_core::blockchain::Blockchain::Sui,
            post_quantum: true,
        }
    }

    #[component]
    fn SwitchRoot() -> Element {
        use_context_provider(|| Backend::answering(switched));
        let state = use_context_provider(AppState::new);
        use_hook(|| {
            state.store_snapshot(Snapshot {
                wallet: "s".to_string(),
                address: "0x1".to_string(),
                network: "mainnet".to_string(),
                assets: vec![],
                error: None,
            });
        });
        let show = use_signal(|| true);
        rsx! {
            if show() {
                SwitchingSheet { show }
            }
        }
    }

    #[component]
    fn SwitchingSheet(show: Signal<bool>) -> Element {
        let state = use_context::<AppState>();
        let task = crate::widgets::use_task();
        use_effect(move || {
            state.switch_network(&sui_wallet(), "testnet", "password-123", task);
            show.set(false);
        });
        rsx! {}
    }

    #[test]
    fn a_switch_reaches_the_screen_even_when_its_sheet_was_closed() {
        use dioxus::dioxus_core::NoOpMutations;
        // The toast that confirms the switch uses a timer.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        let mut dom = VirtualDom::new(SwitchRoot);
        dom.rebuild_in_place();
        let shown = |dom: &VirtualDom| {
            dom.in_scope(ScopeId::APP, || {
                let state = consume_context::<AppState>();
                let mut bitcoin = sui_wallet();
                bitcoin.chain = agent_saifu_core::blockchain::Blockchain::Bitcoin;
                assert_eq!(state.call_network(&bitcoin), "");
                state.call_network(&sui_wallet())
            })
        };
        assert_eq!(shown(&dom), "mainnet");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while shown(&dom) != "testnet" {
            assert!(std::time::Instant::now() < deadline, "never switched");
            dom.process_events();
            dom.render_immediate(&mut NoOpMutations);
            std::thread::sleep(Duration::from_millis(10));
        }
        dom.process_events();
        dom.render_immediate(&mut NoOpMutations);
    }

    /// Starts a refresh and closes straight away, like picking a wallet in the wallet sheet.
    #[component]
    fn ClosingSheet(show: Signal<bool>) -> Element {
        let state = use_context::<AppState>();
        use_effect(move || {
            state.refresh();
            show.set(false);
        });
        rsx! {}
    }

    #[test]
    fn refresh_finishes_after_the_screen_that_started_it_closes() {
        use dioxus::dioxus_core::NoOpMutations;
        let mut dom = VirtualDom::new(Root);
        dom.rebuild_in_place();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut started = false;
        loop {
            dom.process_events();
            dom.render_immediate(&mut NoOpMutations);
            let (refreshing, address) = dom.in_scope(ScopeId::APP, || {
                let s = consume_context::<AppState>();
                let address = s.snapshots.peek().first().map(|s| s.address.clone());
                (*s.refreshing.peek(), address)
            });
            started |= refreshing;
            if started && !refreshing {
                assert_eq!(address.as_deref(), Some("0xfresh"));
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the refresh never finished (started: {started})"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
