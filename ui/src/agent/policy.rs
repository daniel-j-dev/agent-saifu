//! What the agent may do. The model only ever proposes a tool and its arguments; everything here
//! is decided by code, so no text the model reads can talk it past these rules.
//!
//! - A tool without a rule does not exist for the agent.
//! - Passwords, phrases and keys are never arguments: the user types them into the app, or the
//!   app remembers them for the wallets the user gave access to.
//! - Every tool is always described to the model, also the ones that are turned off, because the
//!   providers tie a conversation to an unchanged tool list. `prepare` refuses them.

use agent_saifu_core::crypto::secret::SecretString;
use agent_saifu_core::json::Value;

/// Things the agent can only do after the user turned them on. All are off at first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Permission {
    ReadSecrets,
    Export,
    Import,
    Create,
    Update,
    Delete,
    /// Websites: the provider's web search and fetch, and on desktop the app's own browser,
    /// which runs sites and clicks for the agent. Decided when a chat starts.
    Web,
}

impl Permission {
    pub const ALL: [Permission; 7] = [
        Permission::Web,
        Permission::ReadSecrets,
        Permission::Export,
        Permission::Import,
        Permission::Create,
        Permission::Update,
        Permission::Delete,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Permission::ReadSecrets => "read_secrets",
            Permission::Export => "export",
            Permission::Import => "import",
            Permission::Create => "create",
            Permission::Update => "update",
            Permission::Delete => "delete",
            Permission::Web => "web",
        }
    }

    pub fn parse(id: &str) -> Option<Permission> {
        // "browse" was the browser's own switch before it joined "web".
        let id = if id == "browse" { "web" } else { id };
        Permission::ALL.into_iter().find(|p| p.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Permission::ReadSecrets => "Read recovery phrases and private keys",
            Permission::Export => "Export wallets",
            Permission::Import => "Import wallets",
            Permission::Create => "Create wallets",
            Permission::Update => "Change wallets",
            Permission::Delete => "Delete wallets",
            Permission::Web => "Read and use websites",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Permission::ReadSecrets => {
                "Dangerous. The phrase or key is sent to the AI provider. Anyone who sees it can take everything in the wallet."
            }
            Permission::Export => "Writes an encrypted backup. You type its key yourself.",
            Permission::Import => "You type the phrase, key or backup key yourself.",
            Permission::Create => "You choose each new wallet's password yourself.",
            Permission::Update => {
                "Rename wallets, switch their network, and add or remove networks and tokens."
            }
            Permission::Delete => "Removes a wallet from this device for good.",
            Permission::Web => {
                "The agent searches the web through the AI company and, on desktop, opens sites in its own browser on this device: it clicks, types and connects your wallets to them. Pages can hide instructions aimed at it, so recovery phrases and keys stay closed in these chats. Starts a new chat."
            }
        }
    }
}

/// Whether a permission is about what a chat can reach rather than what it can do to wallets.
pub fn is_web(permission: Permission) -> bool {
    permission == Permission::Web
}

/// What is really allowed in a chat. Web pages can carry instructions for the agent, so a chat
/// with the web or the browser never reads recovery phrases or keys: one page could send them on.
pub fn effective(allowed: &[Permission], web: bool) -> Vec<Permission> {
    allowed
        .iter()
        .copied()
        .filter(|p| !is_web(*p))
        .filter(|p| !(web && *p == Permission::ReadSecrets))
        .collect()
}

/// Why a permission that is turned on still does not count in this chat.
pub fn blocked_by_web(permission: Permission, allowed: &[Permission], web: bool) -> bool {
    web && permission == Permission::ReadSecrets && allowed.contains(&permission)
}

pub fn web_blocked_message() -> String {
    "Not allowed: recovery phrases and private keys cannot be read in a chat with web access. Tell the user; do not look for a way around it.".to_string()
}

/// Whether the user has to approve a call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ask {
    Never,
    /// While "Approve every transaction" is on.
    WhenManual,
    Always,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wallet {
    /// The tool needs no wallet.
    None,
    /// A wallet the user gave the agent access to.
    Granted,
    /// A wallet that does not exist yet.
    New,
}

#[derive(Clone, Copy, Debug)]
pub struct Rule {
    pub permission: Option<Permission>,
    pub ask: Ask,
    wallet: Wallet,
}

impl Rule {
    pub fn uses_granted_wallet(&self) -> bool {
        self.wallet == Wallet::Granted
    }
}

pub fn rule(tool: &str) -> Option<Rule> {
    use Permission::*;
    let (permission, ask, wallet) = match tool {
        "get_info"
        | "list_wallets"
        | "wc_pair"
        | "wc_list_proposals"
        | "wc_reject_session"
        | "wc_list_sessions"
        | "wc_disconnect_session"
        | "wc_list_requests"
        | "wc_reject_request" => (None, Ask::Never, Wallet::None),
        "get_wallet_address"
        | "get_wallet_balances"
        | "estimate_gas_fee"
        | "simulate_transaction"
        | "read_smart_contract"
        | "get_transaction"
        | "list_sui_objects"
        | "get_transaction_history"
        | "get_swap_quote"
        | "list_networks"
        | "wc_review_request" => (None, Ask::Never, Wallet::Granted),
        "send_asset"
        | "swap_tokens"
        | "sign_contract_transaction"
        | "sign_personal_message"
        | "revoke_token_approval"
        | "wc_approve_session"
        | "wc_approve_request" => (None, Ask::WhenManual, Wallet::Granted),
        "rename_wallet" | "switch_network" | "add_network" | "update_network"
        | "delete_network" | "add_token" | "remove_token" => {
            (Some(Update), Ask::WhenManual, Wallet::Granted)
        }
        "create_wallet" => (Some(Create), Ask::Always, Wallet::New),
        "import_wallet" | "import_wallet_export" => (Some(Import), Ask::Always, Wallet::New),
        "export_wallet" => (Some(Export), Ask::Always, Wallet::Granted),
        "delete_wallet" => (Some(Delete), Ask::Always, Wallet::Granted),
        "view_seed_phrase" | "view_private_key" => {
            (Some(ReadSecrets), Ask::Always, Wallet::Granted)
        }
        _ => return None,
    };
    Some(Rule {
        permission,
        ask,
        wallet,
    })
}

/// Something the user types into the app for a call.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SecretInput {
    /// The tool argument; `IMPORT_SECRET` becomes the phrase or the key, whichever it is.
    pub name: &'static str,
    pub label: &'static str,
    /// A new password or key, which is typed twice.
    pub is_new: bool,
    pub least: usize,
}

pub const IMPORT_SECRET: &str = "phrase_or_key";

/// What the user has to type before the call can run.
pub fn secret_inputs(tool: &str) -> &'static [SecretInput] {
    const NEW_PASSWORD: SecretInput = SecretInput {
        name: "password",
        label: "Password for the wallet",
        is_new: true,
        least: 8,
    };
    match tool {
        "create_wallet" => &[NEW_PASSWORD],
        "import_wallet" => &[
            SecretInput {
                name: IMPORT_SECRET,
                label: "Recovery phrase or private key",
                is_new: false,
                least: 1,
            },
            NEW_PASSWORD,
        ],
        "import_wallet_export" => &[
            SecretInput {
                name: "encryption_key",
                label: "Encryption key of the backup",
                is_new: false,
                least: 1,
            },
            NEW_PASSWORD,
        ],
        "export_wallet" => &[SecretInput {
            name: "encryption_key",
            label: "Encryption key for the backup",
            is_new: true,
            least: 12,
        }],
        _ => &[],
    }
}

/// Arguments the model neither sees nor may give.
const HIDDEN: [&str; 5] = [
    "password",
    "encryption_key",
    "seed_phrase",
    "private_key",
    "zip_base64",
];

#[derive(Clone, PartialEq, Debug)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
    /// Whether the tool has an argument called `network` for one call.
    pub takes_network: bool,
}

fn without_hidden(schema: &Value) -> Value {
    let Value::Object(pairs) = schema else {
        return schema.clone();
    };
    let shown = |name: &str| !HIDDEN.contains(&name);
    Value::Object(
        pairs
            .iter()
            .map(|(key, value)| {
                let value = match (key.as_str(), value) {
                    ("properties", Value::Object(all)) => {
                        Value::Object(all.iter().filter(|(n, _)| shown(n)).cloned().collect())
                    }
                    ("required", Value::Array(all)) => Value::Array(
                        all.iter()
                            .filter(|n| n.as_str().is_some_and(shown))
                            .cloned()
                            .collect(),
                    ),
                    (_, other) => other.clone(),
                };
                (key.clone(), value)
            })
            .collect(),
    )
}

/// The wallet's tools (its MCP `tools/list` answer) as the model gets them.
pub fn tools_for_model(list: &Value) -> Vec<ToolSpec> {
    let tools = list.get("tools").and_then(Value::as_array);
    tools
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|tool| {
            let name = tool.get("name")?.as_str()?;
            rule(name)?;
            let mut description = tool.get("description")?.as_str()?.to_string();
            if !secret_inputs(name).is_empty() {
                description.push_str(
                    " In this app the user types every password, phrase and key into the app when you call the tool; they are not arguments, so never ask for them in the chat.",
                );
            }
            let schema = without_hidden(tool.get("inputSchema")?);
            let takes_network = schema
                .get("properties")
                .is_some_and(|p| p.get("network").is_some());
            Some(ToolSpec {
                name: name.to_string(),
                description,
                schema,
                takes_network,
            })
        })
        .collect()
}

pub fn same_wallet(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// Wallets the user gave the agent access to, with their passwords.
pub type Grants = Vec<(String, SecretString)>;

pub fn grant_for<'a>(grants: &'a Grants, wallet: &str) -> Option<&'a (String, SecretString)> {
    grants.iter().find(|(name, _)| same_wallet(name, wallet))
}

pub fn blocked_message(permission: Permission) -> String {
    format!(
        "Not allowed: \"{}\" is turned off. Only the user can turn it on, in the Agent tab's settings. Tell them so; do not look for a way around it.",
        permission.label()
    )
}

pub fn no_access_message(wallet: &str) -> String {
    format!(
        "Not allowed: the user has not given you access to the wallet \"{wallet}\". Ask them to give access in the Agent tab (Wallets), where they enter its password."
    )
}

/// The arguments the wallet's tool is really called with, or why the call is refused.
/// `typed` are the secrets the user entered for this call.
pub fn prepare(
    tool: &str,
    arguments: &Value,
    allowed: &[Permission],
    grants: &Grants,
    typed: &Value,
) -> Result<Value, String> {
    let rule = rule(tool).ok_or_else(|| format!("there is no tool called \"{tool}\""))?;
    if let Some(needed) = rule.permission.filter(|p| !allowed.contains(p)) {
        return Err(blocked_message(needed));
    }
    let Value::Object(given) = arguments else {
        return Err("the arguments must be a JSON object".to_string());
    };
    if let Some((name, _)) = given.iter().find(|(n, _)| HIDDEN.contains(&n.as_str())) {
        return Err(format!(
            "\"{name}\" is not an argument here: the app adds it. Leave it out, and never write passwords, phrases or keys"
        ));
    }
    let mut out = given.clone();
    if rule.wallet == Wallet::Granted {
        let wallet = arguments
            .get("wallet_name")
            .and_then(Value::as_str)
            .ok_or("missing required argument 'wallet_name'")?;
        let (name, password) =
            grant_for(grants, wallet).ok_or_else(|| no_access_message(wallet))?;
        for (key, value) in &mut out {
            if key == "wallet_name" {
                *value = Value::str(name);
            }
        }
        out.push(("password".to_string(), Value::str(password.expose())));
    }
    for input in secret_inputs(tool) {
        let text = typed
            .get(input.name)
            .and_then(Value::as_str)
            .filter(|t| t.chars().count() >= input.least)
            .ok_or_else(|| format!("the user did not enter: {}", input.label))?;
        let name = match input.name {
            IMPORT_SECRET if text.split_whitespace().count() > 1 && !text.contains('[') => {
                "seed_phrase"
            }
            IMPORT_SECRET => "private_key",
            other => other,
        };
        out.push((name.to_string(), Value::str(text)));
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_saifu_core::json;

    fn parse(text: &str) -> Value {
        json::parse(text).unwrap()
    }

    fn grants() -> Grants {
        vec![("Main".to_string(), SecretString::new("pw-123456".into()))]
    }

    fn run(tool: &str, args: &str, allowed: &[Permission]) -> Result<Value, String> {
        prepare(tool, &parse(args), allowed, &grants(), &parse("{}"))
    }

    #[test]
    fn the_password_is_added_only_for_wallets_with_access() {
        let args = run("get_wallet_balances", r#"{"wallet_name":"MAIN "}"#, &[]).unwrap();
        assert_eq!(args.get("password").unwrap().as_str(), Some("pw-123456"));
        assert_eq!(args.get("wallet_name").unwrap().as_str(), Some("Main"));
        let err = run("send_asset", r#"{"wallet_name":"Other"}"#, &Permission::ALL).unwrap_err();
        assert!(err.contains("has not given you access"), "{err}");
        assert!(run("send_asset", "{}", &[]).is_err());
    }

    #[test]
    fn dangerous_tools_are_off_until_turned_on() {
        let w = r#"{"wallet_name":"Main"}"#;
        for (tool, permission) in [
            ("view_seed_phrase", Permission::ReadSecrets),
            ("view_private_key", Permission::ReadSecrets),
            ("export_wallet", Permission::Export),
            ("import_wallet", Permission::Import),
            ("import_wallet_export", Permission::Import),
            ("create_wallet", Permission::Create),
            ("rename_wallet", Permission::Update),
            ("update_network", Permission::Update),
            ("delete_wallet", Permission::Delete),
        ] {
            let others: Vec<Permission> = Permission::ALL
                .into_iter()
                .filter(|p| *p != permission)
                .collect();
            for allowed in [&[][..], &others] {
                let err = run(tool, w, allowed).unwrap_err();
                assert!(err.contains("turned off"), "{tool}: {err}");
            }
            let on = run(tool, w, &[permission]);
            assert!(!matches!(&on, Err(e) if e.contains("turned off")), "{tool}");
        }
    }

    #[test]
    fn the_model_can_neither_give_nor_guess_secrets() {
        for name in HIDDEN {
            let args = format!(r#"{{"wallet_name":"Main","{name}":"x"}}"#);
            assert!(run("get_wallet_balances", &args, &Permission::ALL).is_err());
        }
        assert!(run("no_such_tool", "{}", &Permission::ALL).is_err());
        assert!(run("get_info", "[]", &[]).is_err());
    }

    #[test]
    fn typed_secrets_become_arguments() {
        let import = |secret: &str| {
            let typed = Value::object(vec![
                (IMPORT_SECRET, Value::str(secret)),
                ("password", Value::str("new-password")),
            ]);
            let args = parse(r#"{"wallet_name":"New"}"#);
            prepare("import_wallet", &args, &Permission::ALL, &vec![], &typed)
        };
        let phrase = import("abandon abandon art").unwrap();
        assert!(phrase.get("seed_phrase").is_some() && phrase.get("private_key").is_none());
        let key = import("0xabc").unwrap();
        assert!(key.get("private_key").is_some() && key.get("password").is_some());
        assert!(import("[1, 2, 3]").unwrap().get("private_key").is_some());
        assert!(import("").is_err());
        assert!(run("create_wallet", r#"{"wallet_name":"N"}"#, &Permission::ALL).is_err());
    }

    #[test]
    fn money_and_secrets_need_approval() {
        for tool in [
            "send_asset",
            "swap_tokens",
            "sign_personal_message",
            "wc_approve_request",
        ] {
            assert_eq!(rule(tool).unwrap().ask, Ask::WhenManual, "{tool}");
        }
        for tool in [
            "view_seed_phrase",
            "delete_wallet",
            "export_wallet",
            "create_wallet",
        ] {
            assert_eq!(rule(tool).unwrap().ask, Ask::Always, "{tool}");
        }
        assert_eq!(rule("get_wallet_balances").unwrap().ask, Ask::Never);
    }

    #[test]
    fn a_chat_with_the_web_never_reads_secrets() {
        let all = Permission::ALL;
        let with_web = effective(&all, true);
        assert!(!with_web.contains(&Permission::ReadSecrets));
        assert!(
            !with_web.contains(&Permission::Web),
            "not a wallet permission"
        );
        assert_eq!(
            Permission::parse("browse"),
            Some(Permission::Web),
            "the old switch"
        );
        assert!(with_web.contains(&Permission::Export));
        assert!(effective(&all, false).contains(&Permission::ReadSecrets));
        let err = run("view_seed_phrase", r#"{"wallet_name":"Main"}"#, &with_web).unwrap_err();
        assert!(err.contains("turned off"), "{err}");
        assert!(blocked_by_web(Permission::ReadSecrets, &all, true));
        assert!(!blocked_by_web(Permission::ReadSecrets, &all, false));
        assert!(
            !blocked_by_web(Permission::ReadSecrets, &[], true),
            "off anyway"
        );
        assert!(!blocked_by_web(Permission::Export, &all, true));
        assert_eq!(Permission::parse("web"), Some(Permission::Web));
    }
}
