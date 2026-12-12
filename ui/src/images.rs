//! Pictures: coin icons and the images of Sui objects.
//!
//! The four native coins are built in. Other icons and object images come from the web through
//! core's `media` module, which checks every address and hands back `data:` URLs, so the web
//! view itself never contacts an address that a token or NFT chose.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::LazyLock;

use agent_saifu_core::crypto::base64;
use dioxus::prelude::*;

use crate::backend::{Args, Backend, IMAGE};
use crate::state::AppState;
use crate::widgets::Coin;

fn svg(source: &str) -> String {
    format!(
        "data:image/svg+xml;base64,{}",
        base64::encode(source.trim().as_bytes())
    )
}

static ETH: LazyLock<String> = LazyLock::new(|| svg(include_str!("../assets/coins/eth.svg")));
static SOL: LazyLock<String> = LazyLock::new(|| svg(include_str!("../assets/coins/sol.svg")));
static SUI: LazyLock<String> = LazyLock::new(|| svg(include_str!("../assets/coins/sui.svg")));
static BTC: LazyLock<String> = LazyLock::new(|| svg(include_str!("../assets/coins/btc.svg")));

/// The built-in icon of a blockchain's own coin. Only for native coins: a token that merely
/// calls itself ETH must not get it.
pub fn native_icon(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "ETH" => &ETH,
        "SOL" => &SOL,
        "SUI" => &SUI,
        "BTC" | "tBTC" | "sBTC" => &BTC,
        _ => return None,
    })
}

/// Identifies a token across networks: `8453:0xabc…`, a Sui coin type or a Solana mint.
pub fn icon_key(chain_id: Option<u64>, token: &str) -> String {
    match chain_id {
        Some(id) => format!("{id}:{}", token.to_lowercase()),
        None => token.to_string(),
    }
}

/// Loaded pictures by address, the oldest dropped first, so that going back to a screen shows
/// them at once and memory stays bounded.
struct Cache {
    items: VecDeque<(String, Rc<str>)>,
    size: usize,
    max: usize,
}

impl Cache {
    const fn new(max: usize) -> Cache {
        Cache {
            items: VecDeque::new(),
            size: 0,
            max,
        }
    }

    fn get(&self, url: &str) -> Option<Rc<str>> {
        self.items
            .iter()
            .find(|(u, _)| u == url)
            .map(|(_, image)| image.clone())
    }

    fn put(&mut self, url: &str, image: Rc<str>) {
        let size = url.len() + image.len();
        if size > self.max || self.get(url).is_some() {
            return;
        }
        while self.size + size > self.max {
            let Some((u, old)) = self.items.pop_front() else {
                break;
            };
            self.size -= u.len() + old.len();
        }
        self.size += size;
        self.items.push_back((url.to_string(), image));
    }
}

const MAX_CACHE_BYTES: usize = 64 * 1024 * 1024;

thread_local! {
    static CACHE: RefCell<Cache> = const { RefCell::new(Cache::new(MAX_CACHE_BYTES)) };
}

#[derive(Clone, PartialEq)]
pub enum Picture {
    None,
    Loading,
    Ready(Rc<str>),
    Failed,
}

/// Loads a picture in the background while its component is on screen.
pub fn use_picture(url: Option<String>) -> Picture {
    let mut loaded = use_signal(|| None::<(String, Option<Rc<str>>)>);
    let wanted = url.clone();
    use_effect(use_reactive!(|wanted| {
        let Some(url) = wanted else { return };
        if CACHE.with_borrow(|c| c.get(&url)).is_some() {
            return;
        }
        let backend = consume_context::<Backend>();
        spawn(async move {
            let args = Args::new().text("url", &url).build();
            let image: Option<Rc<str>> = backend
                .call(IMAGE, args)
                .await
                .ok()
                .and_then(|v| v.as_str().map(Rc::from));
            if let Some(image) = &image {
                CACHE.with_borrow_mut(|c| c.put(&url, image.clone()));
            }
            loaded.set(Some((url, image)));
        });
    }));
    let Some(url) = url else { return Picture::None };
    // A result for an address shown earlier by the same component is not this one's.
    match &*loaded.read() {
        Some((u, Some(image))) if *u == url => return Picture::Ready(image.clone()),
        Some((u, None)) if *u == url => return Picture::Failed,
        _ => {}
    }
    match CACHE.with_borrow(|c| c.get(&url)) {
        Some(image) => Picture::Ready(image),
        None => Picture::Loading,
    }
}

/// Finds the icons of everything a wallet holds as soon as it is unlocked or refreshed. Runs in
/// the app's root, before the rows on screen would each ask for their own.
pub fn use_wallet_icons(state: AppState) {
    use_effect(move || {
        for snapshot in state.snapshots.read().iter() {
            let Some(first) = snapshot.assets.first() else {
                continue;
            };
            let tokens = snapshot
                .assets
                .iter()
                .filter(|a| !(a.is_native() && native_icon(&a.symbol).is_some()))
                .map(|a| (a.chain_id, a.asset.clone()))
                .collect();
            state.load_icons(&first.network, tokens);
        }
    });
}

/// A token's icon: built in for native coins, otherwise what the token lists (or the coin's
/// on-chain metadata) name, and a letter until it is there or when there is none.
#[component]
pub fn TokenIcon(
    symbol: String,
    /// `native`, a contract, a mint or a Sui coin type.
    token: String,
    chain_id: Option<u64>,
    /// The network a Sui or Solana wallet is bound to; empty means mainnet.
    #[props(default)]
    network: String,
    #[props(default)] small: bool,
) -> Element {
    let state = use_context::<AppState>();
    let built_in = (token == "native")
        .then(|| native_icon(&symbol))
        .flatten()
        .map(str::to_string);
    let wanted = (built_in.is_none() && !token.is_empty()).then(|| (chain_id, token.clone()));
    use_effect(use_reactive!(|wanted, network| {
        if let Some((chain, token)) = wanted
            && !state.icons.peek().contains_key(&icon_key(chain, &token))
        {
            state.load_icons(&network, vec![(chain, token)]);
        }
    }));
    let url = match built_in {
        Some(_) => None,
        None => state
            .icons
            .read()
            .get(&icon_key(chain_id, &token))
            .cloned()
            .flatten(),
    };
    let picture = use_picture(url);
    let image = built_in.or(match picture {
        Picture::Ready(image) => Some(image.to_string()),
        _ => None,
    });
    rsx! { Coin { symbol, small, image } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_coins_have_a_valid_built_in_icon() {
        use agent_saifu_core::media::{ImageTransport, Reply, load_image};
        struct Offline;
        impl ImageTransport for Offline {
            fn get(&self, _: &str) -> Result<Reply, String> {
                Err("offline".to_string())
            }
        }
        for symbol in ["ETH", "SOL", "SUI", "BTC"] {
            let icon = native_icon(symbol).unwrap();
            assert_eq!(load_image(&Offline, icon).as_deref(), Ok(icon), "{symbol}");
        }
        assert_eq!(native_icon("USDC"), None);
        assert_eq!(native_icon("eth"), None);
    }

    mod loading {
        use super::*;
        use crate::backend::{CallResult, TOKEN_ICONS};
        use crate::model::{Snapshot, parse_balances};
        use agent_saifu_core::json;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        static ICON_CALLS: AtomicUsize = AtomicUsize::new(0);

        fn answer(tool: &str) -> CallResult {
            if tool == TOKEN_ICONS {
                ICON_CALLS.fetch_add(1, Ordering::SeqCst);
                return Ok(json::parse(r#"["https://a.io/1.png",null]"#).unwrap());
            }
            Ok(Value::str("data:image/png;base64,AA=="))
        }

        use agent_saifu_core::json::Value;

        fn snapshot() -> Snapshot {
            parse_balances(
                "w",
                &json::parse(
                    r#"{"address":"0x1","network":{"name":"mainnet"},"assets":[{"symbol":"SUI","asset":"native"},
                    {"symbol":"A","asset":"0x1::a::A"},{"symbol":"B","asset":"0x2::b::B"}]}"#,
                )
                .unwrap(),
            )
        }

        #[component]
        fn Root() -> Element {
            use_context_provider(|| Backend::answering(answer));
            let state = use_context_provider(AppState::new);
            use_wallet_icons(state);
            // Like a refresh: the snapshot arrives in a task that outlives its screen.
            use_hook(|| {
                dioxus::core::spawn_forever(async move { state.store_snapshot(snapshot()) })
            });
            let assets = state
                .snapshots
                .read()
                .first()
                .map(|s| s.assets.clone())
                .unwrap_or_default();
            rsx! {
                for a in assets {
                    TokenIcon { symbol: a.symbol, token: a.asset, chain_id: a.chain_id, network: a.network }
                }
            }
        }

        #[test]
        fn a_wallets_icons_are_found_with_one_call_and_then_drawn() {
            use dioxus::dioxus_core::NoOpMutations;
            let mut dom = VirtualDom::new(Root);
            dom.rebuild_in_place();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                dom.process_events();
                dom.render_immediate(&mut NoOpMutations);
                let known = dom.in_scope(ScopeId::APP, || {
                    let icons = consume_context::<AppState>().icons;
                    let icons = icons.peek();
                    icons.get("0x1::a::A").cloned().flatten()
                });
                let drawn = CACHE.with_borrow(|c| c.get("https://a.io/1.png")).is_some();
                if drawn {
                    assert_eq!(known.as_deref(), Some("https://a.io/1.png"));
                    break;
                }
                assert!(Instant::now() < deadline, "no icon was drawn");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(ICON_CALLS.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn keys_ignore_letter_case_only_where_addresses_do() {
        assert_eq!(icon_key(Some(1), "0xAb"), icon_key(Some(1), "0xaB"));
        assert_ne!(icon_key(Some(1), "0xab"), icon_key(Some(10), "0xab"));
        assert_ne!(icon_key(None, "MintA"), icon_key(None, "minta"));
    }

    #[test]
    fn the_cache_drops_the_oldest_pictures_first() {
        let mut cache = Cache::new(30);
        cache.put("a", Rc::from("123456789"));
        cache.put("b", Rc::from("123456789"));
        cache.put("a", Rc::from("again"));
        assert_eq!(cache.size, 20);
        cache.put("c", Rc::from("12345678901234"));
        assert!(cache.get("a").is_none());
        assert!(cache.get("b").is_some() && cache.get("c").is_some());
        cache.put("huge", Rc::from("x".repeat(40)));
        assert!(cache.get("huge").is_none() && cache.get("b").is_some());
        assert_eq!(cache.size, 25);
    }
}
