//! Switching a Sui wallet between networks, saved and for one call.

use super::*;

const TESTNET_URL: &str = "https://graphql.testnet.sui.io/graphql";
const MAINNET_URL: &str = "https://graphql.mainnet.sui.io/graphql";

/// A funded node that names these chains, one per session, then keeps naming the last.
fn serving(chains: &[&str]) -> SuiMock {
    let answers = chains
        .iter()
        .map(|c| format!(r#"{{"chainIdentifier":"{c}"}}"#))
        .collect();
    SuiMock::new()
        .data_seq("chainIdentifier", answers)
        .data("balances(first", r#"{"address":null}"#)
        .extend(node(&[(1, 5_000_000_000)], 0))
}

fn current(service: &WalletService) -> String {
    let v = service.view_networks("w", PW).unwrap();
    let marked: Vec<&Value> = field(&v, &["networks"])
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n.get("current") == Some(&Value::Bool(true)))
        .collect();
    assert_eq!(marked.len(), 1);
    text(marked[0], &["name"]).to_string()
}

fn urls(mock: &SuiMock) -> Vec<String> {
    let mut urls: Vec<String> = mock
        .requests
        .borrow()
        .iter()
        .map(|(url, _)| url.clone())
        .filter(|u| u.contains("graphql"))
        .collect();
    urls.dedup();
    urls
}

#[test]
fn switching_is_saved_and_keeps_the_address_and_key() {
    let f = build(serving(&[TESTNET]), |s| s);
    import(&f);
    assert_eq!(current(&f.service), "mainnet");
    let out = f.service.switch_network("w", PW, "Testnet").unwrap();
    assert_eq!(text(&out, &["previous_network"]), "mainnet");
    assert_eq!(text(&out, &["network"]), "testnet");
    assert!(text(&out, &["note"]).contains("no value"));
    assert_eq!(current(&f.service), "testnet");
    assert_eq!(
        text(&f.service.get_address("w", PW).unwrap(), &["address"]),
        wallet_address()
    );
    assert!(f.mock.requests.borrow().is_empty());
    let out = f.service.sui_balances("w", PW).unwrap();
    assert_eq!(text(&out, &["network", "name"]), "testnet");
    assert_eq!(urls(&f.mock), [TESTNET_URL]);
    let back = f.service.switch_network("w", PW, "mainnet").unwrap();
    assert!(text(&back, &["note"]).contains("real funds"));
    assert_eq!(current(&f.service), "mainnet");
}

#[test]
fn a_post_quantum_seed_wallet_survives_switching() {
    let f = build(SuiMock::new(), |s| s);
    let made = f.service.create_wallet("sui", "w", PW).unwrap();
    let phrase = f.service.view_seed_phrase("w", PW).unwrap().to_json();
    f.service.switch_network("w", PW, "testnet").unwrap();
    let (record, vault) = f.service.unlock_sui("w", PW).unwrap();
    assert_eq!(record.scheme, SignatureScheme::MlDsa65);
    assert_eq!(
        vault.address().unwrap().to_string(),
        text(&made, &["address"])
    );
    assert_eq!(
        f.service.view_seed_phrase("w", PW).unwrap().to_json(),
        phrase
    );
}

#[test]
fn a_refused_switch_changes_nothing() {
    let f = build(SuiMock::new(), |s| s);
    import(&f);
    let file = || {
        let dir = f._dir.0.join("wallets");
        let entry = std::fs::read_dir(dir).unwrap().next().unwrap().unwrap();
        std::fs::read_to_string(entry.path()).unwrap()
    };
    let before = file();
    let wrong = f.service.switch_network("w", "wrong-password", "testnet");
    assert_eq!(wrong.unwrap_err(), "incorrect password");
    let unknown = f.service.switch_network("w", PW, "moonnet").unwrap_err();
    assert!(unknown.contains("unsupported Sui network"), "{unknown}");
    // Already there: the vault is not written again.
    f.service.switch_network("w", PW, "mainnet").unwrap();
    assert_eq!(file(), before);
    f.service.switch_network("w", PW, "testnet").unwrap();
    assert!(file() != before && !file().contains("testnet"));
}

#[test]
fn ethereum_and_bitcoin_wallets_cannot_switch() {
    let f = build(SuiMock::new(), |s| s);
    f.service.create_wallet("ethereum", "e", PW).unwrap();
    f.service.create_wallet("bitcoin", "b", PW).unwrap();
    for (name, hint) in [("e", "chain_id"), ("b", "bound to")] {
        let switched = f.service.switch_network(name, PW, "testnet").unwrap_err();
        assert!(switched.contains(hint), "{switched}");
        let once = f
            .service
            .on_network(name, PW, "testnet", |s| s.get_address(name, PW));
        assert!(once.unwrap_err().contains(hint));
    }
}

#[test]
fn a_network_named_for_one_call_is_not_remembered() {
    let f = build(serving(&[TESTNET, MAINNET]), |s| s);
    import(&f);
    let once = f
        .service
        .on_network("w", PW, "testnet", |s| s.sui_balances("w", PW))
        .unwrap();
    assert_eq!(text(&once, &["network", "name"]), "testnet");
    let usual = f.service.sui_balances("w", PW).unwrap();
    assert_eq!(text(&usual, &["network", "name"]), "mainnet");
    assert_eq!(urls(&f.mock), [TESTNET_URL, MAINNET_URL]);
    // Nor after a call that failed.
    let failed: Result<(), String> = f
        .service
        .on_network("w", PW, "testnet", |_| Err("boom".to_string()));
    assert!(failed.is_err());
    assert_eq!(current(&f.service), "mainnet");
}

fn call(tb: &Toolbox, tool: &str, extra: &str) -> Result<Value, String> {
    let args = format!(r#"{{"wallet_name":"w","password":"{PW}"{extra}}}"#);
    let answer = tb.call(tool, Some(&json::parse(&args).unwrap())).unwrap();
    let body = text(
        &field(&answer, &["content"]).as_array().unwrap()[0],
        &["text"],
    )
    .to_string();
    if answer.get("isError") == Some(&Value::Bool(true)) {
        return Err(body);
    }
    Ok(json::parse(&body).unwrap())
}

#[test]
fn a_payment_goes_to_the_network_the_call_names() {
    let f = build(serving(&[TESTNET]), |s| s);
    import(&f);
    let mock = f.mock.clone();
    let tb = Toolbox::new(f.service);
    let pay = format!(
        r#","network":"testnet","asset":"native","to":"{}","amount":"1""#,
        other_address()
    );
    let out = call(&tb, "send_asset", &pay).unwrap();
    assert_eq!(text(&out, &["network"]), "testnet");
    assert_eq!(urls(&mock), [TESTNET_URL]);
    let sent = mock.bodies("executeTransaction");
    assert_eq!(sent.len(), 1);
}

#[test]
fn naming_mainnet_protects_a_call_from_a_wallet_left_on_testnet() {
    // The node behind the mainnet URL answers as testnet, so nothing may be signed.
    let f = build(serving(&[TESTNET]), |s| s);
    import(&f);
    f.service.switch_network("w", PW, "testnet").unwrap();
    let mock = f.mock.clone();
    let tb = Toolbox::new(f.service);
    let pay = format!(
        r#","network":"mainnet","asset":"native","to":"{}","amount":"1""#,
        other_address()
    );
    let err = call(&tb, "send_asset", &pay).unwrap_err();
    assert!(err.contains("not mainnet"), "{err}");
    assert_eq!(urls(&mock), [MAINNET_URL]);
    assert!(mock.bodies("executeTransaction").is_empty());
}

#[test]
fn the_tools_switch_and_list_networks() {
    let f = build(SuiMock::new(), |s| s);
    import(&f);
    let tb = Toolbox::new(f.service);
    let out = call(&tb, "switch_network", r#","network":"testnet""#).unwrap();
    assert_eq!(text(&out, &["network"]), "testnet");
    assert_eq!(current(tb.service()), "testnet");
    let err = call(&tb, "switch_network", "").unwrap_err();
    assert!(err.contains("'network'"), "{err}");
    // Swaps exist on mainnet only, and the refusal says how to get there.
    let err = call(
        &tb,
        "get_swap_quote",
        r#","network":"moonnet","from_token":"native","to_token":"native","amount":"1""#,
    )
    .unwrap_err();
    assert!(err.contains("unsupported Sui network"), "{err}");
}

#[test]
fn every_tool_that_reaches_the_network_takes_one() {
    let f = build(SuiMock::new(), |s| s);
    let list = Toolbox::new(f.service).list();
    let with_network: Vec<&str> = field(&list, &["tools"])
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| {
            field(t, &["inputSchema", "properties"])
                .get("network")
                .is_some()
        })
        .map(|t| text(t, &["name"]))
        .collect();
    assert_eq!(
        with_network,
        [
            "create_wallet",
            "import_wallet",
            "get_wallet_balances",
            "send_asset",
            "sign_contract_transaction",
            "estimate_gas_fee",
            "simulate_transaction",
            "get_transaction",
            "list_sui_objects",
            "get_transaction_history",
            "get_swap_quote",
            "swap_tokens",
            "switch_network",
            "wc_approve_session",
            "wc_review_request",
            "wc_approve_request",
        ]
    );
}
