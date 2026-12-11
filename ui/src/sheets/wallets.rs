//! Sheets for managing wallets: switch, create, import, rename, remove and unlock.

use dioxus::prelude::*;

use crate::backend::{Args, Backend, UNLOCK};
use crate::fmt::{AddBy, BETA_HINT, network_choices, password_ok, scheme_choices, valid_choice};
use crate::model::{parse_balances, text};
use crate::state::{AppState, Sheet};
use crate::widgets::*;
use agent_saifu_core::blockchain::Blockchain;
use agent_saifu_core::crypto::base64;
use agent_saifu_core::json::Value;
use agent_saifu_core::service::MAX_EXPORT_SIZE;

fn refresh_wallets(state: AppState) {
    let backend = consume_context::<Backend>();
    // Outlives the sheet, which usually closes right after asking.
    dioxus::core::spawn_forever(async move { state.refresh_wallets(&backend).await });
}

#[component]
pub fn WalletsSheet() -> Element {
    let state = use_context::<AppState>();
    let list = state.wallet_list();
    let current = state.current().map(|w| w.name);
    rsx! {
        SheetFrame { title: "Your wallets",
            p { class: "sub", "Separate wallets. Independent protection." }
            for wallet in list.iter().cloned() {
                {
                    let selected = current.as_deref() == Some(wallet.name.as_str());
                    let name = wallet.name.clone();
                    rsx! {
                        button {
                            class: if selected { "wallet-option selected" } else { "wallet-option" },
                            onclick: move |_| {
                                state.select(&name);
                                state.close();
                            },
                            ChainIcon { symbol: crate::fmt::chain_symbol(wallet.chain).to_string() }
                            span { class: "grow",
                                strong { "{wallet.name}" }
                                div { class: "sub", "{wallet.chain.display_name()} · locked" }
                                QuantumBadge { post_quantum: wallet.post_quantum }
                            }
                            if selected { "✓" } else { "›" }
                        }
                    }
                }
            }
            button { class: "primary", onclick: move |_| state.open(Sheet::Create), "+ Create a wallet" }
            button { class: "secondary", onclick: move |_| state.open(Sheet::Import), "Import existing wallet" }
            if !list.is_empty() {
                div { class: "row",
                    button { class: "text-btn grow", onclick: move |_| state.open(Sheet::Rename), "Rename selected" }
                    button { class: "text-btn grow", onclick: move |_| state.open(Sheet::Delete), "Remove selected" }
                }
            }
        }
    }
}

fn chain_options() -> Vec<(String, String)> {
    ["ethereum", "sui", "solana", "bitcoin"]
        .iter()
        .map(|id| {
            (
                id.to_string(),
                Blockchain::parse(id)
                    .map(|c| c.display_name().to_string())
                    .unwrap_or_default(),
            )
        })
        .collect()
}

#[component]
pub fn CreateSheet(import: bool) -> Element {
    let state = use_context::<AppState>();
    let name = use_signal(String::new);
    let chain = use_signal(|| "ethereum".to_string());
    let network = use_signal(|| "mainnet".to_string());
    // What was picked for each way of adding a wallet, so changing the method keeps its default.
    let phrase_by = if import { AddBy::Phrase } else { AddBy::Create };
    let phrase_scheme =
        use_signal(|| valid_choice(scheme_choices(Blockchain::Sui, phrase_by), None));
    let key_scheme = use_signal(String::new);
    let method = use_signal(|| "seed_phrase".to_string());
    let secret = use_secret();
    let password = use_secret();
    let confirm = use_secret();
    // The chosen backup ZIP as base64 (its content is encrypted) and its file name.
    let backup = use_signal(String::new);
    let backup_name = use_signal(String::new);
    let export_key = use_secret();
    let task = use_task();
    let from_backup = import && *method.read() == "backup_zip";

    let parsed = Blockchain::parse(&chain.read()).unwrap_or(Blockchain::Ethereum);
    let networks: Vec<(String, String)> = network_choices(parsed)
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect();
    let valid_network = networks.iter().any(|(v, _)| *v == *network.read());
    let network_value = if valid_network {
        network.read().clone()
    } else {
        "mainnet".to_string()
    };

    let from_key = import && *method.read() == "private_key";
    let scheme = if from_key { key_scheme } else { phrase_scheme };
    let schemes = scheme_choices(
        parsed,
        if from_key {
            AddBy::PrivateKey
        } else {
            phrase_by
        },
    );
    let scheme_value = valid_choice(schemes, Some(scheme.read().as_str()));
    let post_quantum = scheme_value == "mldsa65";
    let scheme_options: Vec<(String, String)> = schemes
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect();

    let has_networks = !networks.is_empty();
    let submit = {
        let network_value = network_value.clone();
        move |_| {
            let wallet_name = name.read().trim().to_string();
            if wallet_name.is_empty() {
                return state.toast("Give your wallet a name.");
            }
            if state
                .wallet_list()
                .iter()
                .any(|w| w.name.to_lowercase() == wallet_name.to_lowercase())
            {
                return state.toast("Wallet names must be unique.");
            }
            if !password_ok(&password.read()) || *password.read() != *confirm.read() {
                return state.toast("Use matching passwords of at least 8 characters.");
            }
            if import && !from_backup && secret.read().trim().is_empty() {
                return state.toast("Enter the recovery phrase or private key to import.");
            }
            if from_backup && backup.read().is_empty() {
                return state.toast("Choose the backup ZIP file to import.");
            }
            if from_backup && export_key.read().is_empty() {
                return state.toast("Enter the export encryption key of the backup.");
            }
            let mut args = Args::new()
                .text("wallet_name", &wallet_name)
                .text("password", &password.read());
            if from_backup {
                args = args
                    .text("encryption_key", &export_key.read())
                    .text("zip_base64", &backup.read());
            } else {
                args = args.text("blockchain", &chain.read());
                if has_networks {
                    args = args.text("network", &network_value);
                }
                args = args.opt("signature_scheme", &scheme_value);
            }
            if import && !from_backup {
                args = args.text(&method.read(), secret.read().trim());
            }
            let tool = if from_backup {
                "import_wallet_export"
            } else if import {
                "import_wallet"
            } else {
                "create_wallet"
            };
            let pw = password.read().clone();
            run_tool(task, tool, args.build(), move |_| {
                state.select(&wallet_name);
                // The password was just typed, so keep the new wallet's address in view.
                state.unlock_in_background(&wallet_name, &pw);
                refresh_wallets(state);
                wipe(secret);
                wipe(password);
                wipe(confirm);
                wipe(export_key);
            });
        }
    };

    let done = task.read().answer().cloned();
    let title = if import {
        "Welcome back."
    } else {
        "A new beginning."
    };
    rsx! {
        SheetFrame { title,
            match done {
                Some(answer) => rsx! {
                    div { class: "empty",
                        div { class: "success-symbol", "✓" }
                        h2 { "{text(&answer, \"name\")}" }
                        p { class: "sub gap", if import { "Imported and encrypted with your password." } else { "Created. Its recovery phrase is the only way back if you lose this device." } }
                    }
                    if !import {
                        Notice { warn: true, "Back up your 24-word recovery phrase now and keep it offline." }
                        button { class: "primary", onclick: move |_| state.open(Sheet::SeedPhrase), "Show recovery phrase" }
                        button { class: "secondary", onclick: move |_| state.close(), "Do it later" }
                    } else {
                        div { class: "address", "{text(&answer, \"address\")}" }
                        if text(&answer, "blockchain") == Blockchain::Sui.display_name() {
                            if let Some(post_quantum) = answer.get("post_quantum").and_then(Value::as_bool) {
                                QuantumBadge { post_quantum }
                            }
                            if !from_backup {
                                Notice { "Not the address you expected? Import it again under another name and choose the other wallet type." }
                            }
                        }
                        button { class: "primary", onclick: move |_| state.close(), "Go to wallet" }
                    }
                },
                None => rsx! {
                    p { class: "sub",
                        if import { "Bring an existing wallet into Saifu." } else { "Create a wallet for the network you call home." }
                    }
                    Field { label: "Wallet name", value: name, placeholder: "e.g. Everyday wallet" }
                    if import {
                        SelectField {
                            label: "Import method",
                            value: method,
                            options: vec![
                                ("seed_phrase".to_string(), "24-word recovery phrase".to_string()),
                                ("private_key".to_string(), "Private key".to_string()),
                                ("backup_zip".to_string(), "Encrypted backup (ZIP)".to_string()),
                            ],
                        }
                    }
                    if !from_backup {
                        SelectField { label: "Blockchain", value: chain, options: chain_options() }
                        if has_networks {
                            SelectField { label: "Network", value: network, options: networks.clone() }
                        }
                        if !scheme_options.is_empty() {
                            SelectField { key: "{from_key}", label: "Wallet type", value: scheme, options: scheme_options.clone() }
                            if post_quantum {
                                Notice { "Stays safe against quantum computers. Some apps and wallets cannot read these signatures yet; choose Standard if you need one of those." }
                                Notice { warn: true, "{BETA_HINT}" }
                            } else if !import {
                                Notice { "Works with every Sui app and wallet, but is not safe against future quantum computers." }
                            }
                            if from_key {
                                p { class: "sub hint", "A suiprivkey… key names its own type. A hex key does not: it is read as Standard unless you choose Post-quantum." }
                            } else if import {
                                p { class: "sub hint", "Choose the type the wallet was created with: the same phrase gives a different address for each." }
                            }
                        }
                    }
                    if from_backup {
                        BackupPicker { backup, backup_name }
                        Field { label: "Export encryption key", value: export_key, kind: "password", placeholder: "The key chosen when exporting" }
                    } else if import {
                        div { class: "field",
                            label { r#for: "import-secret", "Recovery phrase or private key" }
                            textarea {
                                id: "import-secret",
                                value: "{secret}",
                                autocomplete: "off",
                                autocapitalize: "off",
                                spellcheck: "false",
                                oninput: move |e| secret.clone().set(e.value()),
                            }
                        }
                    }
                    Field { label: "Password", value: password, kind: "password", placeholder: "At least 8 characters" }
                    Field { label: "Confirm password", value: confirm, kind: "password", placeholder: "Repeat password" }
                    if from_backup {
                        Notice { "The backup's blockchain, network and recovery phrase are restored. This new password encrypts the wallet on this device and cannot be recovered." }
                    } else {
                        Notice { "This password encrypts the wallet on this device. It cannot be recovered, so keep it safe." }
                    }
                    TaskStatus { task, label: if from_backup { "Decrypting the backup and encrypting your wallet — this takes a few seconds…" } else { "Encrypting your wallet — this takes a few seconds…" } }
                    button { class: "primary", disabled: task.read().is_busy(), onclick: submit,
                        if import { "Import wallet" } else { "Create wallet" }
                    }
                },
            }
        }
    }
}

/// Picks an export ZIP and keeps its bytes as base64 for `import_wallet_export`.
#[component]
fn BackupPicker(backup: Signal<String>, backup_name: Signal<String>) -> Element {
    let state = use_context::<AppState>();
    let pick = move |e: FormEvent| {
        let Some(file) = e.files().into_iter().next() else {
            return;
        };
        if file.size() > MAX_EXPORT_SIZE as u64 {
            return state.toast("That file is too large to be a Saifu backup.");
        }
        spawn(async move {
            match file.read_bytes().await {
                Ok(bytes) => {
                    backup.set(base64::encode(&bytes));
                    backup_name.set(file.name());
                }
                Err(_) => state.toast("Could not read that file."),
            }
        });
    };
    rsx! {
        div { class: "field",
            label { r#for: "import-backup", "Backup ZIP file" }
            input {
                id: "import-backup",
                r#type: "file",
                accept: ".zip,application/zip",
                onchange: pick,
            }
            if !backup_name.read().is_empty() {
                p { class: "sub hint", "Selected: {backup_name}" }
            }
        }
    }
}

#[component]
pub fn RenameSheet() -> Element {
    let state = use_context::<AppState>();
    let Some(wallet) = state.current() else {
        return rsx! {};
    };
    let new_name = use_signal(|| wallet.name.clone());
    let password = use_secret();
    let task = use_task();
    let old = wallet.name.clone();
    let submit = move |_| {
        let name = new_name.read().trim().to_string();
        if name.is_empty() || name == old {
            return state.toast("Enter a different name.");
        }
        if state
            .wallet_list()
            .iter()
            .any(|w| w.name.to_lowercase() == name.to_lowercase() && w.name != old)
        {
            return state.toast("Wallet names must be unique.");
        }
        let args = Args::new()
            .text("wallet_name", &old)
            .text("new_wallet_name", &name)
            .text("password", &password.read())
            .build();
        let (old, pw) = (old.clone(), password.read().clone());
        run_tool(task, "rename_wallet", args, move |_| {
            state.forget(&old);
            state.select(&name);
            state.unlock_in_background(&name, &pw);
            refresh_wallets(state);
            wipe(password);
            state.close();
        });
    };
    rsx! {
        SheetFrame { title: "A name that feels right.",
            Field { label: "Wallet name", value: new_name }
            PasswordField { value: password }
            TaskStatus { task, label: "Renaming…" }
            button { class: "primary", disabled: task.read().is_busy(), onclick: submit, "Save name" }
        }
    }
}

#[component]
pub fn DeleteSheet() -> Element {
    let mut state = use_context::<AppState>();
    let Some(wallet) = state.current() else {
        return rsx! {};
    };
    let typed = use_signal(String::new);
    let password = use_secret();
    let task = use_task();
    let name = wallet.name.clone();
    let submit = {
        let name = name.clone();
        move |_| {
            if *typed.read() != name {
                return state.toast("Type the wallet name exactly.");
            }
            let args = Args::new()
                .text("wallet_name", &name)
                .text("password", &password.read())
                .flag("confirm", true)
                .build();
            let name = name.clone();
            run_tool(task, "delete_wallet", args, move |_| {
                state.selected.set(None);
                state.forget(&name);
                refresh_wallets(state);
                wipe(password);
                state.close();
            });
        }
    };
    rsx! {
        SheetFrame { title: "Remove this wallet?",
            Notice { warn: true,
                "Removing {name} deletes it from this device for good. Make sure its recovery phrase is backed up first."
            }
            Field { label: "Type the wallet name to confirm", value: typed, placeholder: "{name}" }
            PasswordField { value: password }
            TaskStatus { task, label: "Removing…" }
            button { class: "danger", disabled: task.read().is_busy(), onclick: submit, "Remove wallet" }
        }
    }
}

/// Unlocks the current wallet once and keeps its address and balances on screen.
#[component]
pub fn UnlockSheet() -> Element {
    let state = use_context::<AppState>();
    let Some(wallet) = state.current() else {
        return rsx! {};
    };
    let password = use_secret();
    let task = use_task();
    let name = wallet.name.clone();
    let submit = {
        let name = name.clone();
        move |_| {
            if password.read().is_empty() {
                return state.toast("Enter the wallet password.");
            }
            let args = Args::new()
                .text("wallet_name", &name)
                .text("password", &password.read())
                .build();
            let name = name.clone();
            run_tool(task, UNLOCK, args, move |answer| {
                let snapshot = parse_balances(&name, answer);
                if let Some(problem) = &snapshot.error {
                    state.toast(&format!(
                        "Unlocked, but balances could not be loaded: {problem}"
                    ));
                }
                state.store_snapshot(snapshot);
                state.set_hidden(false);
                wipe(password);
                state.close();
            });
        }
    };
    rsx! {
        SheetFrame { title: "Approve this action",
            p { class: "sub", "View balances · {name}" }
            Notice { "Only this wallet is unlocked, and only for this step. Its keys lock again right after. The app then remembers the wallet's public address until you close it, so you can refresh balances without the password." }
            PasswordField { value: password }
            TaskStatus { task, label: "Unlocking and reading balances…" }
            button { class: "primary", disabled: task.read().is_busy(), onclick: submit, "Approve view balances" }
        }
    }
}
