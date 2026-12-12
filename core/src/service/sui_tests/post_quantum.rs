//! Sui wallets with an ML-DSA-65 (post-quantum) key, through the same service calls and tools.

use super::*;
use crate::signature_scheme::SignatureScheme;
use crate::sui::key::SuiKey;

/// `MLDSA65Keypair.deriveKeypair` of @mysten/sui 3.1.2 for the `abandon ... art` phrase.
const PHRASE_ADDRESS: &str = "0xd672cd88f96f9316b522778ce0a318c1c1c8067337c8a8d484b0d9497996169e";
const EXPORT_KEY: &str = "export-encryption-key";

fn key() -> SuiKey {
    SuiKey::new(SignatureScheme::MlDsa65, &[0x11; 32]).unwrap()
}

/// Imports the fixtures' hex key as an ML-DSA-65 wallet "w".
pub(super) fn import_pq(f: &Fx) -> Value {
    f.service
        .import_wallet_with(
            "sui",
            "w",
            PW,
            None,
            Some(&key_hex()),
            None,
            Some("mldsa65"),
        )
        .unwrap()
}

fn funded_pq() -> Fx {
    let f = build(node(&[(1, 5_000_000_000)], 0), |s| s);
    import_pq(&f);
    f
}

fn is_pq(v: &Value) -> bool {
    let flag = field(v, &["post_quantum"]).as_bool().unwrap();
    assert_eq!(flag, text(v, &["signature_scheme"]) == "mldsa65");
    flag
}

fn only_wallet_file(f: &Fx) -> std::path::PathBuf {
    let mut files = std::fs::read_dir(f._dir.0.join("wallets")).unwrap();
    let path = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    path
}

#[test]
fn new_sui_wallets_are_post_quantum_by_default_and_labelled_while_locked() {
    let f = build(SuiMock::new(), |s| s);
    for chain in ["bitcoin", "ethereum", "solana", "sui"] {
        let out = f.service.create_wallet(chain, chain, PW).unwrap();
        assert_eq!(is_pq(&out), chain == "sui", "{chain}");
        let shown = f.service.get_address(chain, PW).unwrap();
        assert_eq!(is_pq(&shown), chain == "sui", "{chain}");
    }
    let out = f
        .service
        .create_wallet_with("sui", "zz", PW, Some("testnet"), Some("ML-DSA-65"))
        .unwrap();
    assert!(is_pq(&out));
    assert_eq!(text(&out, &["network"]), "testnet");
    let shown = f.service.get_address("zz", PW).unwrap();
    assert!(is_pq(&shown));
    assert_eq!(text(&shown, &["address"]), text(&out, &["address"]));
    // No password was given here.
    let listed = f.service.list_wallets().unwrap();
    let flags: Vec<bool> = field(&listed, &["wallets"])
        .as_array()
        .unwrap()
        .iter()
        .map(is_pq)
        .collect();
    assert_eq!(flags, [false, false, false, true, true]);
    assert!(!listed.to_json().contains(text(&out, &["address"])));
}

#[test]
fn the_standard_scheme_can_still_be_chosen() {
    let f = build(SuiMock::new(), |s| s);
    let out = f
        .service
        .create_wallet_with("sui", "std", PW, None, Some("ed25519"))
        .unwrap();
    assert!(!is_pq(&out));
    let phrase = f.service.view_seed_phrase("std", PW).unwrap();
    assert_eq!(text(&phrase, &["derivation_path"]), "m/44'/784'/0'/0'/0'");
}

#[test]
fn importing_without_a_scheme_says_what_was_assumed() {
    let f = build(SuiMock::new(), |s| s);
    f.service.create_wallet("sui", "new", PW).unwrap();
    let shown = f.service.view_seed_phrase("new", PW).unwrap();
    let phrase = text(&shown, &["seed_phrase"]);
    let assumed = f
        .service
        .import_wallet("sui", "assumed", PW, Some(phrase), None)
        .unwrap();
    assert!(!is_pq(&assumed), "existing phrases keep their address");
    assert!(text(&assumed, &["scheme_note"]).contains("mldsa65"));
    let restored = f
        .service
        .import_wallet_with(
            "sui",
            "restored",
            PW,
            Some(phrase),
            None,
            None,
            Some("mldsa65"),
        )
        .unwrap();
    assert!(restored.get("scheme_note").is_none());
    assert_eq!(
        text(&restored, &["address"]),
        text(&f.service.get_address("new", PW).unwrap(), &["address"])
    );
    let key = f
        .service
        .import_wallet("sui", "key", PW, None, Some(&key_hex()))
        .unwrap();
    assert!(
        text(&key, &["scheme_note"]).contains("mldsa65"),
        "hex does not name its scheme either"
    );
    let shown = f.service.view_private_key("key", PW).unwrap();
    let named = f
        .service
        .import_wallet(
            "sui",
            "named",
            PW,
            None,
            Some(text(&shown, &["private_key"])),
        )
        .unwrap();
    assert!(named.get("scheme_note").is_none());
}

#[test]
fn a_phrase_restores_the_address_of_the_chosen_scheme() {
    let f = build(SuiMock::new(), |s| s);
    let import = |name: &str, scheme| {
        f.service
            .import_wallet_with("sui", name, PW, Some(ABANDON_ART), None, None, scheme)
            .unwrap()
    };
    let pq = import("pq", Some("mldsa65"));
    assert_eq!(text(&pq, &["address"]), PHRASE_ADDRESS);
    let classical = import("classical", None);
    assert_ne!(text(&classical, &["address"]), PHRASE_ADDRESS);
    assert_eq!(
        text(&import("explicit", Some("ed25519")), &["address"]),
        text(&classical, &["address"])
    );

    let phrase = f.service.view_seed_phrase("pq", PW).unwrap();
    assert_eq!(text(&phrase, &["derivation_path"]), "m/94'/784'/0'/0'/0'");
    assert!(is_pq(&phrase));
    assert!(text(&phrase, &["restore_note"]).contains("mldsa65"));
    let phrase = f.service.view_seed_phrase("classical", PW).unwrap();
    assert!(phrase.get("restore_note").is_none());
}

#[test]
fn a_shown_key_imports_back_without_naming_its_scheme() {
    let f = build(SuiMock::new(), |s| s);
    let original = import_pq(&f);
    let shown = f.service.view_private_key("w", PW).unwrap();
    assert!(is_pq(&shown));
    assert_eq!(text(&shown, &["scheme"]), "mldsa65");
    let bech32 = text(&shown, &["private_key"]);
    let copy = f
        .service
        .import_wallet("sui", "copy", PW, None, Some(bech32))
        .unwrap();
    assert!(is_pq(&copy));
    assert_eq!(text(&copy, &["address"]), text(&original, &["address"]));
    let err = f
        .service
        .import_wallet_with("sui", "x", PW, None, Some(bech32), None, Some("ed25519"))
        .unwrap_err();
    assert!(err.contains("mldsa65") && !err.contains(bech32), "{err}");
}

#[test]
fn exports_keep_the_scheme() {
    let f = build(SuiMock::new(), |s| s);
    import_pq(&f);
    f.service
        .import_wallet_with(
            "sui",
            "hd",
            PW,
            Some(ABANDON_ART),
            None,
            None,
            Some("mldsa65"),
        )
        .unwrap();
    for name in ["w", "hd"] {
        let file = format!("{name}.zip");
        f.service
            .export_wallet(name, PW, EXPORT_KEY, Some(&file))
            .unwrap();
        let restored = f
            .service
            .import_wallet_export(&format!("{name}2"), PW, EXPORT_KEY, Some(&file), None)
            .unwrap();
        assert!(is_pq(&restored));
        assert_eq!(
            text(&restored, &["address"]),
            text(&f.service.get_address(name, PW).unwrap(), &["address"])
        );
    }
}

#[test]
fn the_scheme_is_refused_where_it_means_nothing() {
    let f = build(SuiMock::new(), |s| s);
    for chain in ["ethereum", "solana", "bitcoin"] {
        for scheme in ["mldsa65", "ed25519"] {
            let err = f
                .service
                .create_wallet_with(chain, "x", PW, None, Some(scheme))
                .unwrap_err();
            assert!(err.contains("Sui wallets only"), "{err}");
            assert!(
                f.service
                    .import_wallet_with(chain, "x", PW, Some(ABANDON_ART), None, None, Some(scheme))
                    .is_err()
            );
        }
    }
    for scheme in ["", "secp256k1", "mldsa44"] {
        let err = f
            .service
            .create_wallet_with("sui", "x", PW, None, Some(scheme))
            .unwrap_err();
        assert!(err.contains("mldsa65"), "{err}");
    }
    let listed = f.service.list_wallets().unwrap();
    assert!(field(&listed, &["wallets"]).as_array().unwrap().is_empty());
}

#[test]
fn the_wallet_file_says_only_the_scheme_and_a_changed_label_is_not_believed() {
    let f = build(SuiMock::new(), |s| s);
    let address = text(&import_pq(&f), &["address"]).to_string();
    let path = only_wallet_file(&f);
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(file.contains(r#""signatureScheme":"mldsa65""#));
    assert!(!file.contains(&address) && !file.contains(&key_hex()));

    // Stripping the label makes the wallet look classical; unlocking notices.
    let stripped = file.replace(r#""signatureScheme":"mldsa65","#, "");
    std::fs::write(&path, stripped).unwrap();
    let err = f.service.get_address("w", PW).unwrap_err();
    assert!(err.contains("ed25519") && err.contains("mldsa65"), "{err}");
    std::fs::write(&path, &file).unwrap();
    assert!(is_pq(&f.service.get_address("w", PW).unwrap()));
}

#[test]
fn a_classical_wallet_cannot_be_relabelled_as_post_quantum() {
    let f = build(SuiMock::new(), |s| s);
    import(&f);
    let path = only_wallet_file(&f);
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(
        !file.contains("signatureScheme"),
        "the format of existing wallets is unchanged"
    );
    let forged = file.replace(r#""vault""#, r#""signatureScheme":"mldsa65","vault""#);
    std::fs::write(&path, forged).unwrap();
    assert!(f.service.get_address("w", PW).is_err());
    assert!(f.service.sui_sign_message("w", PW, "hi", None).is_err());
    assert!(f.service.public_view("w", PW).is_err());
}

#[test]
fn renaming_keeps_the_scheme() {
    let f = build(SuiMock::new(), |s| s);
    let before = import_pq(&f);
    f.service.rename_wallet("w", "renamed", PW).unwrap();
    let after = f.service.get_address("renamed", PW).unwrap();
    assert!(is_pq(&after));
    assert_eq!(text(&after, &["address"]), text(&before, &["address"]));
}

#[test]
fn sending_submits_a_post_quantum_signature() {
    let f = funded_pq();
    f.service
        .sui_send_asset("w", PW, "native", &other_address(), "1.5")
        .unwrap();
    let (transaction, signature) = submitted(&f);
    assert_eq!(transaction.sender, key().address());
    key().verify_transaction(&transaction, &signature).unwrap();
    assert_eq!(signature.to_bytes().len(), 5262);
    assert_eq!(signature.to_bytes()[0], 0x07);
}

#[test]
fn messages_are_signed_with_the_post_quantum_key() {
    let f = funded_pq();
    let out = f
        .service
        .sui_sign_message("w", PW, "hello sui", None)
        .unwrap();
    let signature = UserSignature::from_base64(text(&out, &["signature"])).unwrap();
    key()
        .verify_personal_message(b"hello sui", &signature)
        .unwrap();
}

#[test]
fn agents_choose_the_scheme_through_the_tools() {
    let f = build(SuiMock::new(), |s| s);
    let Fx { _dir, service, .. } = f;
    let tools = Toolbox::new(service);
    let call = |name: &str, args: String| {
        let answer = tools
            .call(name, Some(&json::parse(&args).unwrap()))
            .unwrap();
        let content = answer.get("content").and_then(Value::as_array).unwrap();
        let body = text(&content[0], &["text"]).to_string();
        let failed = answer.get("isError").and_then(Value::as_bool) == Some(true);
        if failed {
            Err(body)
        } else {
            Ok(json::parse(&body).unwrap())
        }
    };
    let made = call(
        "create_wallet",
        format!(r#"{{"blockchain":"sui","wallet_name":"new","password":"{PW}"}}"#),
    )
    .unwrap();
    assert!(is_pq(&made), "post-quantum without asking");
    let imported = call(
        "import_wallet",
        format!(
            r#"{{"blockchain":"sui","wallet_name":"old","password":"{PW}","seed_phrase":"{ABANDON_ART}","signature_scheme":"mldsa65"}}"#
        ),
    )
    .unwrap();
    assert_eq!(text(&imported, &["address"]), PHRASE_ADDRESS);
    let listed = call("list_wallets", "{}".to_string()).unwrap();
    assert!(
        field(&listed, &["wallets"])
            .as_array()
            .unwrap()
            .iter()
            .all(is_pq)
    );
    let standard = call(
        "create_wallet",
        format!(
            r#"{{"blockchain":"sui","wallet_name":"std","password":"{PW}","signature_scheme":"ed25519"}}"#
        ),
    )
    .unwrap();
    assert!(!is_pq(&standard));
    let err = call(
        "create_wallet",
        format!(
            r#"{{"blockchain":"ethereum","wallet_name":"e","password":"{PW}","signature_scheme":"mldsa65"}}"#
        ),
    )
    .unwrap_err();
    assert!(err.contains("Sui wallets only"), "{err}");
}
