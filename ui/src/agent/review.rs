//! What the user sees of the agent's calls, and how an approval is tied to what was shown.

use agent_saifu_core::blockchain::Blockchain;
use agent_saifu_core::crypto::bip39;
use agent_saifu_core::json::Value;

use super::model::{set, text_of};
use crate::fmt::{MIN_RECEIVE_BUFFER_BPS, chain_symbol, humanize_key, reduce_by_bps};

/// `Reading balances · Main`.
pub fn doing(tool: &str, arguments: &Value) -> String {
    if super::browse::is_tool(tool) {
        return super::browse::label(tool, arguments);
    }
    let what = match tool {
        super::manual::TOOL => "Reading the wallet's documentation",
        "list_wallets" => "Looking at your wallets",
        "get_wallet_address" => "Reading the address",
        "get_wallet_balances" => "Reading balances",
        "list_sui_objects" => "Looking at objects",
        "get_transaction_history" => "Reading the history",
        "get_transaction" => "Looking up a transaction",
        "get_swap_quote" => "Getting a swap quote",
        "simulate_transaction" => "Simulating a transaction",
        "estimate_gas_fee" => "Estimating the fee",
        "read_smart_contract" => "Reading a contract",
        "list_networks" => "Looking at networks",
        "wc_pair" => "Connecting to an app",
        "wc_list_proposals" | "wc_list_sessions" | "wc_list_requests" => "Checking connected apps",
        "wc_review_request" => "Reviewing an app's request",
        "wc_reject_session" | "wc_reject_request" => "Declining an app's request",
        "wc_disconnect_session" => "Disconnecting an app",
        _ => title(tool),
    };
    match text_of(arguments, "wallet_name") {
        "" => what.to_string(),
        wallet => format!("{what} · {}", short(wallet, 40)),
    }
}

/// The heading of an approval.
pub fn title(tool: &str) -> &'static str {
    match tool {
        "send_asset" => "Send a payment",
        "swap_tokens" => "Swap tokens",
        "sign_contract_transaction" => "Sign a transaction",
        "sign_personal_message" => "Sign a message",
        "revoke_token_approval" => "Revoke a token approval",
        "wc_approve_session" => "Connect to an app",
        "wc_approve_request" => "Approve an app's request",
        "create_wallet" => "Create a wallet",
        "import_wallet" => "Import a wallet",
        "import_wallet_export" => "Restore a wallet from a backup",
        "export_wallet" => "Export a wallet",
        "delete_wallet" => "Delete a wallet",
        "rename_wallet" => "Rename a wallet",
        "switch_network" => "Switch the wallet's network",
        "add_network" => "Add a network",
        "update_network" => "Change a network",
        "delete_network" => "Remove a network",
        "add_token" => "Track a token",
        "remove_token" => "Stop tracking a token",
        "view_seed_phrase" => "Show the recovery phrase to the AI",
        "view_private_key" => "Show the private key to the AI",
        _ => "Use the wallet",
    }
}

pub fn warning(tool: &str) -> Option<&'static str> {
    Some(match tool {
        "view_seed_phrase" | "view_private_key" => {
            "The secret leaves this device and is sent to the AI provider. Anyone who gets it can take everything in this wallet."
        }
        "delete_wallet" => {
            "This deletes the wallet from this device for good. Without its recovery phrase or a backup, everything in it is lost."
        }
        "add_network" | "update_network" => {
            "The network's server tells the wallet your balances and fees. Only use addresses you trust."
        }
        _ => return None,
    })
}

fn short(text: &str, most: usize) -> String {
    match text.chars().count() > most {
        true => format!("{}…", text.chars().take(most).collect::<String>()),
        false => text.to_string(),
    }
}

/// Every argument of a call, so that nothing the agent asked for is out of sight.
pub fn rows(arguments: &Value) -> Vec<(String, String)> {
    let Value::Object(pairs) = arguments else {
        return vec![];
    };
    let label = |key: &str| match key {
        "wallet_name" => "Wallet".to_string(),
        "chain_id" | "from_chain_id" => "Chain ID".to_string(),
        "max" => "Everything".to_string(),
        "min_receive" => "Refused below".to_string(),
        "slippage_bps" => "Slippage (1/100 %)".to_string(),
        other => humanize_key(other),
    };
    pairs
        .iter()
        .filter(|(key, value)| !(key == "confirm" || matches!(value, Value::Null)))
        .map(|(key, value)| {
            let text = match value {
                Value::String(s) | Value::Number(s) => s.clone(),
                Value::Bool(b) => if *b { "yes" } else { "no" }.to_string(),
                other => other.to_json(),
            };
            (label(key), text)
        })
        .collect()
}

/// Says which coin "native" is and which network a chain ID stands for, as the dry run knows it.
pub fn explain_rows(
    rows: &mut Vec<(String, String)>,
    chain: Option<Blockchain>,
    preview: Option<&Value>,
) {
    let known = |key: &str| preview.map(|p| text_of(p, key)).unwrap_or_default();
    let coin = match chain {
        // Other networks of an Ethereum wallet have coins of their own.
        Some(Blockchain::Ethereum) | None => known("currency"),
        Some(chain) => chain_symbol(chain),
    };
    for (_, value) in rows.iter_mut() {
        if value.eq_ignore_ascii_case("native") {
            *value = match coin {
                "" => "the network's own coin".to_string(),
                coin => format!("{coin} (the network's own coin)"),
            };
        }
    }
    let network = known("network");
    if !network.is_empty() && !rows.iter().any(|(label, _)| label == "Network") {
        rows.push(("Network".to_string(), network.to_string()));
    }
}

fn without(arguments: &Value, names: &[&str]) -> Value {
    match arguments {
        Value::Object(pairs) => Value::Object(
            pairs
                .iter()
                .filter(|(k, _)| !names.contains(&k.as_str()))
                .cloned()
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The dry run shown with an approval.
pub fn preview(tool: &str, arguments: &Value) -> Option<(&'static str, Value)> {
    Some(match tool {
        "send_asset" => ("simulate_transaction", without(arguments, &["gas_limit"])),
        "sign_contract_transaction" => (
            "simulate_transaction",
            without(arguments, &["gas_limit", "broadcast"]),
        ),
        "swap_tokens" => ("get_swap_quote", without(arguments, &["min_receive"])),
        "wc_approve_request" => ("wc_review_request", arguments.clone()),
        _ => return None,
    })
}

/// Ties the call to what its preview showed: the same network, even if the wallet is switched
/// meanwhile, and for a swap the quoted amount and a floor just below the quoted minimum.
pub fn bind(tool: &str, arguments: &Value, preview: &Value, networked: bool) -> Value {
    let mut bound = arguments.clone();
    let network = text_of(preview, "network");
    if networked
        && text_of(arguments, "network").is_empty()
        && matches!(network, "mainnet" | "testnet" | "devnet")
    {
        set(&mut bound, "network", Value::str(network));
    }
    if tool == "swap_tokens" {
        let part = |side: &str, key: &str| {
            preview
                .get(side)
                .map(|s| text_of(s, key))
                .unwrap_or_default()
        };
        if arguments.get("max") == Some(&Value::Bool(true)) && !part("from", "amount").is_empty() {
            bound = without(&bound, &["max"]);
            set(&mut bound, "amount", Value::str(part("from", "amount")));
        }
        let floor = reduce_by_bps(part("to", "minimum_amount"), MIN_RECEIVE_BUFFER_BPS);
        if text_of(arguments, "min_receive").is_empty()
            && let Some(floor) = floor
        {
            set(&mut bound, "min_receive", Value::String(floor));
        }
    }
    bound
}

/// Whether a message holds a recovery phrase or a Sui private key. (A hex key looks like any
/// transaction id.)
pub fn holds_secret(text: &str) -> bool {
    let words: Vec<String> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !w.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_lowercase)
        .collect();
    let phrase = [24, 12].into_iter().any(|n| {
        words
            .windows(n)
            .any(|w| bip39::validate_mnemonic(&w.join(" "), n).is_ok())
    });
    phrase || words.iter().any(|w| w.starts_with("suiprivkey1"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_saifu_core::json::parse;

    #[test]
    fn an_approval_shows_every_argument() {
        let args = parse(r#"{"wallet_name":"Main","to":"0xabc","max":true,"chain_id":8453,"list":["a"],"confirm":true}"#).unwrap();
        let rows = rows(&args);
        let shown: Vec<&str> = rows.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(shown, ["Wallet", "To", "Everything", "Chain ID", "List"]);
        assert_eq!(rows[2].1, "yes");
        assert_eq!(
            doing("get_wallet_balances", &args),
            "Reading balances · Main"
        );
    }

    #[test]
    fn native_coins_and_networks_are_named() {
        let args = parse(r#"{"asset":"native","chain_id":137}"#).unwrap();
        let dry_run = parse(r#"{"currency":"POL","network":"Polygon"}"#).unwrap();
        let mut named = rows(&args);
        explain_rows(&mut named, Some(Blockchain::Ethereum), Some(&dry_run));
        assert_eq!(named[0].1, "POL (the network's own coin)");
        assert_eq!(named[2], ("Network".to_string(), "Polygon".to_string()));
        let mut sui = rows(&args);
        explain_rows(&mut sui, Some(Blockchain::Sui), None);
        assert!(sui[0].1.starts_with("SUI") && sui.len() == 2);
    }

    #[test]
    fn previews_drop_what_they_do_not_take() {
        let args = parse(r#"{"wallet_name":"M","gas_limit":1,"min_receive":"2","broadcast":true}"#)
            .unwrap();
        let (tool, sent) = preview("send_asset", &args).unwrap();
        assert_eq!(tool, "simulate_transaction");
        assert!(sent.get("gas_limit").is_none());
        assert!(
            preview("swap_tokens", &args)
                .unwrap()
                .1
                .get("min_receive")
                .is_none()
        );
        assert!(
            preview("sign_contract_transaction", &args)
                .unwrap()
                .1
                .get("broadcast")
                .is_none()
        );
        assert!(preview("sign_personal_message", &args).is_none());
    }

    #[test]
    fn what_was_shown_is_what_runs() {
        let quote = parse(
            r#"{"network":"mainnet","from":{"amount":"0.95"},"to":{"minimum_amount":"100.00"}}"#,
        )
        .unwrap();
        let args = parse(r#"{"from_token":"native","max":true}"#).unwrap();
        let bound = bind("swap_tokens", &args, &quote, true);
        assert_eq!(text_of(&bound, "amount"), "0.95");
        assert!(bound.get("max").is_none());
        assert_eq!(text_of(&bound, "min_receive"), "99.5");
        assert_eq!(text_of(&bound, "network"), "mainnet");
        let own = parse(r#"{"amount":"1","min_receive":"120","network":"testnet"}"#).unwrap();
        assert_eq!(bind("swap_tokens", &own, &quote, true), own);
        let send = parse(r#"{"max":true}"#).unwrap();
        assert_eq!(bind("send_asset", &send, &quote, false), send);
    }

    #[test]
    fn recovery_phrases_are_recognised_in_a_message() {
        let phrase = format!("{}art", "abandon ".repeat(23));
        assert!(holds_secret(&phrase));
        assert!(holds_secret(&format!(
            "my words are: {}",
            phrase.to_uppercase().replace(' ', ", ")
        )));
        assert!(holds_secret(&format!(
            "{}about please import",
            "1. abandon ".repeat(11)
        )));
        assert!(holds_secret("suiprivkey1qug3zyg3zyg3"));
        for fine in [
            "send 1 SUI to my friend and tell me the fee please and then check the balance of my wallet again",
            "",
        ] {
            assert!(!holds_secret(fine));
        }
    }
}
