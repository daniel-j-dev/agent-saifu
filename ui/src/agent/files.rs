//! What the agent keeps on disk, in `agent/` next to the wallets: its settings, and the sign-ins
//! to the AI providers in a file only this user can read. Conversations and wallet passwords are
//! never written.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use agent_saifu_core::crypto::random;
use agent_saifu_core::crypto::secret::SecretString;
use agent_saifu_core::json::{self, Value};
use agent_saifu_core::store::{create_private_dir, replace_private_file};

use super::model::{Provider, list_of, text_of};
use super::policy::Permission;

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// The user clicked "Enable agent". Until then nothing of the agent uses the network.
    pub enabled: bool,
    pub provider: Option<Provider>,
    pub models: HashMap<Provider, String>,
    /// The reasoning effort; the model's own default without one.
    pub efforts: HashMap<Provider, String>,
    pub allowed: Vec<Permission>,
    /// The user approves every transaction. When off, the app confirms them itself.
    pub manual_approval: bool,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            enabled: false,
            provider: None,
            models: HashMap::new(),
            efforts: HashMap::new(),
            allowed: vec![],
            manual_approval: true,
        }
    }
}

fn map_json(map: &HashMap<Provider, String>) -> Value {
    Value::Object(
        map.iter()
            .map(|(p, v)| (p.id().to_string(), Value::str(v)))
            .collect(),
    )
}

fn map_from(v: Option<&Value>) -> HashMap<Provider, String> {
    let Some(Value::Object(pairs)) = v else {
        return HashMap::new();
    };
    pairs
        .iter()
        .filter_map(|(k, v)| Some((Provider::parse(k)?, v.as_str()?.to_string())))
        .collect()
}

impl Settings {
    fn to_json(&self) -> Value {
        let allowed = self.allowed.iter().map(|p| Value::str(p.id())).collect();
        Value::object(vec![
            ("enabled", Value::Bool(self.enabled)),
            (
                "provider",
                self.provider.map_or(Value::Null, |p| Value::str(p.id())),
            ),
            ("models", map_json(&self.models)),
            ("efforts", map_json(&self.efforts)),
            ("allowed", Value::Array(allowed)),
            (
                "approve_every_transaction",
                Value::Bool(self.manual_approval),
            ),
        ])
    }

    /// Anything missing or unreadable keeps its safe default.
    fn from_json(v: &Value) -> Settings {
        Settings {
            enabled: v.get("enabled") == Some(&Value::Bool(true)),
            provider: Provider::parse(text_of(v, "provider")),
            models: map_from(v.get("models")),
            efforts: map_from(v.get("efforts")),
            allowed: list_of(v, "allowed")
                .iter()
                .filter_map(|p| Permission::parse(p.as_str()?))
                // The old "web" and "browse" are one switch now.
                .fold(vec![], |mut all, p| {
                    if !all.contains(&p) {
                        all.push(p);
                    }
                    all
                }),
            manual_approval: v.get("approve_every_transaction") != Some(&Value::Bool(false)),
        }
    }
}

/// A ChatGPT sign-in. The registration stays after signing out, so the next one reuses it.
#[derive(Clone, Default)]
pub struct ChatGpt {
    pub client_id: String,
    pub subject: String,
    pub email: String,
    pub id_token: SecretString,
    pub tokens: Option<Tokens>,
}

#[derive(Clone)]
pub struct Tokens {
    pub access: SecretString,
    pub refresh: SecretString,
    /// Unix seconds.
    pub expires_at: u64,
}

#[derive(Clone, Default)]
pub struct Credentials {
    pub openai: Option<SecretString>,
    pub claude: Option<SecretString>,
    pub chatgpt: Option<ChatGpt>,
    /// Names this installation to OpenAI; random, and not a secret.
    pub host_id: String,
}

impl Credentials {
    fn to_json(&self) -> Value {
        let secret =
            |s: &Option<SecretString>| s.as_ref().map_or(Value::Null, |s| Value::str(s.expose()));
        let chatgpt = self.chatgpt.as_ref().map_or(Value::Null, |c| {
            let mut pairs = vec![
                ("client_id", Value::str(&c.client_id)),
                ("subject", Value::str(&c.subject)),
                ("email", Value::str(&c.email)),
                ("id_token", Value::str(c.id_token.expose())),
            ];
            if let Some(t) = &c.tokens {
                pairs.push(("access_token", Value::str(t.access.expose())));
                pairs.push(("refresh_token", Value::str(t.refresh.expose())));
                pairs.push(("expires_at", Value::Number(t.expires_at.to_string())));
            }
            Value::object(pairs)
        });
        Value::object(vec![
            ("openai_api_key", secret(&self.openai)),
            ("claude_api_key", secret(&self.claude)),
            ("chatgpt", chatgpt),
            ("host_id", Value::str(&self.host_id)),
        ])
    }

    fn from_json(v: &Value) -> Credentials {
        let secret = |v: &Value, key: &str| match text_of(v, key) {
            "" => None,
            text => Some(SecretString::new(text.to_string())),
        };
        let chatgpt = v.get("chatgpt").and_then(|c| {
            let tokens = match (secret(c, "access_token"), secret(c, "refresh_token")) {
                (Some(access), Some(refresh)) => Some(Tokens {
                    access,
                    refresh,
                    expires_at: c.get("expires_at").and_then(Value::as_u64).unwrap_or(0),
                }),
                _ => None,
            };
            let client_id = text_of(c, "client_id").to_string();
            (!client_id.is_empty()).then(|| ChatGpt {
                client_id,
                subject: text_of(c, "subject").to_string(),
                email: text_of(c, "email").to_string(),
                id_token: secret(c, "id_token").unwrap_or_default(),
                tokens,
            })
        });
        Credentials {
            openai: secret(v, "openai_api_key"),
            claude: secret(v, "claude_api_key"),
            chatgpt,
            host_id: text_of(v, "host_id").to_string(),
        }
    }

    pub fn has(&self, provider: Provider) -> bool {
        match provider {
            Provider::ChatGpt => self.chatgpt.as_ref().is_some_and(|c| c.tokens.is_some()),
            Provider::OpenAi => self.openai.is_some(),
            Provider::Claude => self.claude.is_some(),
        }
    }
}

/// `urn:uuid:` with a random version 4 UUID.
fn new_host_id() -> Result<String, String> {
    let mut b = random::random_array::<16>()?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = agent_saifu_core::crypto::hex::encode(&b);
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}

/// The folder, or nothing (demo mode), and then nothing is kept.
#[derive(Clone)]
pub struct Files(pub Option<PathBuf>);

impl Files {
    fn read(&self, name: &str) -> Option<Value> {
        let mut text = fs::read_to_string(self.0.as_ref()?.join(name)).ok()?;
        let value = json::parse(&text).ok();
        agent_saifu_core::crypto::secret::zeroize_string(&mut text);
        value
    }

    fn write(&self, name: &str, mut value: Value) -> Result<(), String> {
        let Some(dir) = &self.0 else { return Ok(()) };
        create_private_dir(dir).map_err(|e| format!("The settings could not be saved: {e}"))?;
        let mut text = value.to_json();
        value.wipe();
        let saved = replace_private_file(&dir.join(name), text.as_bytes());
        agent_saifu_core::crypto::secret::zeroize_string(&mut text);
        saved
    }

    pub fn settings(&self) -> Settings {
        self.read("settings.json")
            .map(|v| Settings::from_json(&v))
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<(), String> {
        self.write("settings.json", settings.to_json())
    }

    pub fn credentials(&self) -> Credentials {
        let Some(mut v) = self.read("credentials.json") else {
            return Credentials::default();
        };
        let found = Credentials::from_json(&v);
        v.wipe();
        found
    }

    pub fn save_credentials(&self, credentials: &Credentials) -> Result<(), String> {
        self.write("credentials.json", credentials.to_json())
    }

    /// The id has to be on disk before the first sign-in uses it.
    pub fn ensure_host_id(&self, credentials: &mut Credentials) -> Result<(), String> {
        if credentials.host_id.is_empty() {
            credentials.host_id = new_host_id()?;
            self.save_credentials(credentials)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new() -> Temp {
            let id = agent_saifu_core::crypto::hex::encode(&random::random_array::<8>().unwrap());
            Temp(std::env::temp_dir().join(format!("saifu-agent-{id}")))
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn everything_dangerous_is_off_until_chosen() {
        let dir = Temp::new();
        let files = Files(Some(dir.0.clone()));
        let fresh = files.settings();
        assert!(fresh.allowed.is_empty() && fresh.manual_approval && !fresh.enabled);
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(
            dir.0.join("settings.json"),
            r#"{"enabled":"true","allowed":["everything","delete"],"approve_every_transaction":"no"}"#,
        )
        .unwrap();
        let odd = files.settings();
        assert_eq!(odd.allowed, [Permission::Delete]);
        fs::write(
            dir.0.join("settings.json"),
            r#"{"allowed":["web","browse","delete"]}"#,
        )
        .unwrap();
        let merged = files.settings();
        assert_eq!(merged.allowed, [Permission::Web, Permission::Delete]);
        assert!(odd.manual_approval && !odd.enabled);
    }

    #[test]
    fn settings_and_sign_ins_come_back() {
        let dir = Temp::new();
        let files = Files(Some(dir.0.clone()));
        let settings = Settings {
            enabled: true,
            provider: Some(Provider::Claude),
            models: HashMap::from([(Provider::Claude, "m".to_string())]),
            efforts: HashMap::from([(Provider::OpenAi, "high".to_string())]),
            allowed: vec![Permission::Create],
            manual_approval: false,
        };
        files.save_settings(&settings).unwrap();
        assert_eq!(files.settings(), settings);
        let secret = |t: &str| SecretString::new(t.to_string());
        let mut c = Credentials {
            claude: Some(secret("sk-ant")),
            chatgpt: Some(ChatGpt {
                client_id: "oaiapp_1".into(),
                tokens: Some(Tokens {
                    access: secret("a"),
                    refresh: secret("r"),
                    expires_at: 9,
                }),
                ..ChatGpt::default()
            }),
            ..Credentials::default()
        };
        files.ensure_host_id(&mut c).unwrap();
        files.save_credentials(&c).unwrap();
        let back = files.credentials();
        assert!(
            back.has(Provider::Claude)
                && back.has(Provider::ChatGpt)
                && !back.has(Provider::OpenAi)
        );
        assert_eq!(back.chatgpt.unwrap().tokens.unwrap().expires_at, 9);
        assert!(back.host_id.starts_with("urn:uuid:") && back.host_id.len() == 45);
        assert_eq!(back.host_id.as_bytes()[9 + 14], b'4');
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(dir.0.join("credentials.json")), 0o600);
            assert_eq!(mode(dir.0.clone()), 0o700);
        }
    }
}
