//! "Continue with ChatGPT": signs in through the user's own browser and pays for the agent with
//! their ChatGPT plan. Follows OpenAI's "Sign in with ChatGPT" for open-source apps
//! (developers.openai.com/siwc/token-sharing-open-source): OAuth with PKCE, a callback on this
//! computer, and no client secret.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use agent_saifu_core::crypto::base64;
use agent_saifu_core::crypto::random;
use agent_saifu_core::crypto::secret::{SecretString, constant_time_eq};
use agent_saifu_core::crypto::sha2::sha256;
use agent_saifu_core::json::{self, Value};

use super::files::{ChatGpt, Tokens};
use super::http::{Http, Request, form, parse_query};
use super::model::{error_text, list_of, text_of};

const ISSUER: &str = "https://auth.openai.com";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
const DISCOVERY: &str = "https://auth.openai.com/.well-known/openid-configuration";
const RESOURCE: &str = "https://api.openai.com/v1";
const FIRST_CLIENT: &str = "dynamic_agent_client";
const APP_NAME: &str = "Saifu";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CALLBACK: &str = "/auth/callback";
const USUAL_PORT: u16 = 1455;
const PATIENCE: Duration = Duration::from_secs(600);
/// Tokens are renewed this long before they end.
const EARLY: u64 = 120;

/// Why a renewal failed: for good, or only for now.
pub enum Renewal {
    SignInAgain,
    Failed(String),
}

fn random_text() -> Result<String, String> {
    Ok(base64::encode_url(&random::random_array::<32>()?))
}

fn decode_url(text: &str) -> Option<Vec<u8>> {
    let mut plain = text.replace('-', "+").replace('_', "/");
    while !plain.len().is_multiple_of(4) {
        plain.push('=');
    }
    base64::decode(&plain).ok()
}

/// The secrets of one sign-in attempt.
struct Attempt {
    state: String,
    nonce: String,
    verifier: String,
    redirect: String,
}

impl Attempt {
    fn new(port: u16) -> Result<Attempt, String> {
        Ok(Attempt {
            state: random_text()?,
            nonce: random_text()?,
            verifier: random_text()?,
            redirect: format!("http://127.0.0.1:{port}{CALLBACK}"),
        })
    }

    fn url(&self, known: Option<&ChatGpt>, host_id: &str) -> String {
        let challenge = base64::encode_url(&sha256(self.verifier.as_bytes()));
        let mut pairs = vec![
            (
                "client_id",
                known.map_or(FIRST_CLIENT, |c| c.client_id.as_str()),
            ),
            ("ext_agent_host_id", host_id),
            ("response_type", "code"),
            ("redirect_uri", &self.redirect),
            ("scope", SCOPES),
            ("resource", RESOURCE),
            ("state", &self.state),
            ("nonce", &self.nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ];
        match known {
            None => pairs.push(("agent_name_hint", APP_NAME)),
            Some(c) => {
                if !c.id_token.is_empty() {
                    pairs.push(("id_token_hint", c.id_token.expose()));
                }
                if !c.email.is_empty() {
                    pairs.push(("login_hint", &c.email));
                }
            }
        }
        format!("{AUTHORIZE}?{}", form(&pairs))
    }
}

/// What came back to this computer: the code, and the client id of a new registration.
#[derive(Debug, PartialEq)]
struct Callback {
    code: String,
    client_id: Option<String>,
}

/// `None` when the request is not the answer to this attempt.
fn read_callback(request_line: &str, attempt: &Attempt) -> Option<Result<Callback, String>> {
    let target = request_line.strip_prefix("GET ")?.split(' ').next()?;
    let (path, query) = target.split_once('?')?;
    if path != CALLBACK {
        return None;
    }
    let pairs = parse_query(query);
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let state = get("state")?;
    if !constant_time_eq(state.as_bytes(), attempt.state.as_bytes()) {
        return None;
    }
    if let Some(error) = get("error") {
        return Some(Err(match error.as_str() {
            // Also the answer for accounts that may not do this, so the explanation matters.
            "access_denied" => {
                let said: String = get("error_description")
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(300)
                    .collect();
                let what = "The sign-in was cancelled in the browser, or ChatGPT did not allow it for this account.";
                match said.trim() {
                    "" => what.to_string(),
                    said => format!("{what} ChatGPT said: {said}"),
                }
            }
            other => {
                let code: String = other
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .take(80)
                    .collect();
                incomplete(&format!("it reported {code}"))
            }
        }));
    }
    Some(match get("code") {
        Some(code) => Ok(Callback {
            code,
            client_id: get("client_id"),
        }),
        None => Err(incomplete("the browser brought no code")),
    })
}

/// The Saifu mark for the sign-in page in the user's browser.
const LOGO: &str = concat!(
    "<span style=\"display:inline-block;width:1.1em;height:1.1em;vertical-align:-0.18em;margin-right:0.3em\">",
    include_str!("../../assets/icons/saifu.svg"),
    "</span>"
);

fn reply(mut stream: TcpStream, status: &str, message: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Saifu</title><body style=\"font:18px system-ui;margin:20vh auto;max-width:22em;text-align:center;color:#18392e\"><h1>{LOGO}saifu</h1><p>{message}</p>"
    );
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}",
            page.len()
        )
        .as_bytes(),
    );
}

fn first_line(stream: &mut TcpStream) -> String {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut seen = vec![];
    let mut buffer = [0u8; 2048];
    while !seen.contains(&b'\n') && seen.len() < 16 * 1024 {
        match stream.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => seen.extend_from_slice(&buffer[..n]),
        }
    }
    let end = seen.iter().position(|b| *b == b'\n').unwrap_or(seen.len());
    String::from_utf8_lossy(&seen[..end]).trim_end().to_string()
}

fn wait_for_callback(
    listener: &TcpListener,
    attempt: &Attempt,
    stop: &AtomicBool,
) -> Result<Callback, String> {
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if stop.load(Ordering::Relaxed) {
            return Err("The sign-in was cancelled.".to_string());
        }
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        match read_callback(&first_line(&mut stream), attempt) {
            None => reply(stream, "404 Not Found", "There is nothing here."),
            Some(outcome) => {
                let message = match &outcome {
                    Ok(_) => {
                        "Saifu is finishing the sign-in. If another sign-in page opens, continue there. Otherwise you can close this tab."
                    }
                    Err(_) => "The sign-in was not completed. You can close this tab.",
                };
                reply(stream, "200 OK", message);
                return outcome;
            }
        }
    }
    Err("The sign-in took too long. Try again.".to_string())
}

fn post_form(http: &dyn Http, url: &str, pairs: &[(&str, &str)]) -> Result<(u16, String), String> {
    let response = http.send(&Request {
        url: url.to_string(),
        headers: vec![(
            "content-type",
            "application/x-www-form-urlencoded".to_string(),
        )],
        body: Some(form(pairs)),
    })?;
    Ok((response.status, response.text()?))
}

fn get(http: &dyn Http, url: &str) -> Result<String, String> {
    let response = http.send(&Request {
        url: url.to_string(),
        headers: vec![],
        body: None,
    })?;
    match response.status {
        200 => response.text(),
        status => Err(format!("OpenAI answered with HTTP status {status}.")),
    }
}

#[derive(Debug, PartialEq)]
struct Identity {
    subject: String,
    email: String,
}

/// Checks an ID token's signature and that it was made for this attempt.
fn verify_id_token(
    token: &str,
    keys: &Value,
    client_id: &str,
    nonce: &str,
    now: u64,
) -> Result<Identity, String> {
    let bad = || "ChatGPT's answer could not be verified, so it was not used.".to_string();
    let parts: Vec<&str> = token.split('.').collect();
    let [head, claims, signature] = parts[..] else {
        return Err(bad());
    };
    let part = |text: &str| -> Option<Value> {
        json::parse(std::str::from_utf8(&decode_url(text)?).ok()?).ok()
    };
    let header = part(head).ok_or_else(bad)?;
    if text_of(&header, "alg") != "RS256" {
        return Err(bad());
    }
    let key = list_of(keys, "keys")
        .iter()
        .find(|k| text_of(k, "kty") == "RSA" && text_of(k, "kid") == text_of(&header, "kid"))
        .ok_or_else(bad)?;
    let number = |name: &str| decode_url(text_of(key, name)).ok_or_else(bad);
    let public = ring::signature::RsaPublicKeyComponents {
        n: number("n")?,
        e: number("e")?,
    };
    public
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{head}.{claims}").as_bytes(),
            &decode_url(signature).ok_or_else(bad)?,
        )
        .map_err(|_| bad())?;
    let claims = part(claims).ok_or_else(bad)?;
    let audience = match claims.get("aud") {
        Some(Value::String(one)) => one == client_id,
        Some(Value::Array(several)) => several.len() == 1 && several[0].as_str() == Some(client_id),
        _ => false,
    };
    let ends = claims.get("exp").and_then(Value::as_u64).unwrap_or(0);
    let subject = text_of(&claims, "sub");
    if text_of(&claims, "iss") != ISSUER
        || !audience
        || ends <= now
        || text_of(&claims, "nonce") != nonce
        || subject.is_empty()
    {
        return Err(bad());
    }
    Ok(Identity {
        subject: subject.to_string(),
        email: text_of(&claims, "email").chars().take(120).collect(),
    })
}

fn tokens_from(v: &Value, now: u64) -> Option<Tokens> {
    let (access, refresh) = (text_of(v, "access_token"), text_of(v, "refresh_token"));
    if access.is_empty() || refresh.is_empty() {
        return None;
    }
    let lasts = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
    Some(Tokens {
        access: SecretString::new(access.to_string()),
        refresh: SecretString::new(refresh.to_string()),
        expires_at: now.saturating_add(lasts),
    })
}

/// Why a sign-in failed.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// OpenAI refused the code that the browser brought. Its sample app (the DevKit) then signs in
    /// once more with the same registration.
    CodeRefused(String),
    Other(String),
}

impl From<String> for Failure {
    fn from(why: String) -> Failure {
        Failure::Other(why)
    }
}

/// A sign-in that failed, with the reason but nothing secret.
fn incomplete(why: &str) -> String {
    format!("ChatGPT did not complete the sign-in: {why}. Try again.")
}

/// What OpenAI said when it refused something: the status, its code and its explanation.
fn refusal(status: u16, body: &str) -> String {
    let (code, message) = error_text(body);
    let code: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "_-.".contains(*c))
        .take(80)
        .collect();
    let details = [code.as_str(), message.trim_end_matches('.')];
    let details: Vec<&str> = details.into_iter().filter(|d| !d.is_empty()).collect();
    match details.is_empty() {
        true => format!("OpenAI answered with HTTP status {status}"),
        false => format!(
            "OpenAI answered with HTTP status {status} ({})",
            details.join(": ")
        ),
    }
}

fn exchange(
    http: &dyn Http,
    attempt: &Attempt,
    known: Option<&ChatGpt>,
    callback: &Callback,
    now: u64,
) -> Result<ChatGpt, Failure> {
    let client_id = match (known, callback.client_id.as_deref()) {
        (Some(known), Some(other)) if known.client_id != other => {
            return Err(incomplete("it answered for another registration of this app").into());
        }
        (Some(known), _) => known.client_id.clone(),
        (None, _) => issued_id(callback)
            .ok_or_else(|| incomplete("the app was not registered"))?
            .to_string(),
    };
    let (status, mut body) = post_form(
        http,
        TOKEN,
        &[
            ("grant_type", "authorization_code"),
            ("client_id", &client_id),
            ("code", &callback.code),
            ("code_verifier", &attempt.verifier),
            ("redirect_uri", &attempt.redirect),
            ("resource", RESOURCE),
        ],
    )?;
    if status != 200 {
        let why = incomplete(&refusal(status, &body));
        // OpenAI does not say why it refuses a code.
        return Err(match error_text(&body).0.as_str() {
            "invalid_grant" => Failure::CodeRefused(why),
            _ => Failure::Other(why),
        });
    }
    let parsed = json::parse(&body);
    agent_saifu_core::crypto::secret::zeroize_string(&mut body);
    let mut v = parsed.map_err(|_| incomplete("the answer with the tokens could not be read"))?;
    let result = (|| -> Result<ChatGpt, String> {
        let keys = json::parse(&get(http, JWKS)?)
            .map_err(|_| incomplete("OpenAI's signing keys could not be read"))?;
        let id_token = text_of(&v, "id_token");
        let who = verify_id_token(id_token, &keys, &client_id, &attempt.nonce, now)?;
        if known.is_some_and(|k| !k.subject.is_empty() && k.subject != who.subject) {
            return Err("You signed in with another ChatGPT account than before. Choose \"Use another account\" for that.".to_string());
        }
        if !text_of(&v, "scope").split(' ').any(|s| s == PLAN_SCOPE) {
            return Err("ChatGPT did not allow this app to use your plan. Sign in again and allow it, or use an API key.".to_string());
        }
        Ok(ChatGpt {
            client_id: client_id.clone(),
            subject: who.subject,
            email: who.email,
            id_token: SecretString::new(id_token.to_string()),
            tokens: Some(
                tokens_from(&v, now)
                    .ok_or_else(|| incomplete("a token is missing in the answer"))?,
            ),
        })
    })();
    v.wipe();
    Ok(result?)
}

/// The id this app got when the user allowed it for the first time.
fn issued_id(callback: &Callback) -> Option<&str> {
    let id = callback.client_id.as_deref()?;
    (!id.is_empty() && id != FIRST_CLIENT).then_some(id)
}

/// Opens the browser and waits until the user has signed in there. `known` is an earlier
/// registration of the same account. `on_issued` gets the id of a new one before the tokens are
/// fetched: after a refused code OpenAI expects the next sign-in to use it.
pub fn sign_in(
    http: &dyn Http,
    known: Option<&ChatGpt>,
    host_id: &str,
    open: impl FnOnce(&str) -> Result<(), String>,
    on_issued: impl FnOnce(&str),
    stop: &AtomicBool,
    now: fn() -> u64,
) -> Result<ChatGpt, Failure> {
    let listener = TcpListener::bind(("127.0.0.1", USUAL_PORT))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .map_err(|e| format!("The sign-in could not be started: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let attempt = Attempt::new(port)?;
    open(&attempt.url(known, host_id))?;
    let callback = wait_for_callback(&listener, &attempt, stop)?;
    if let (None, Some(id)) = (known, issued_id(&callback)) {
        on_issued(id);
    }
    exchange(http, &attempt, known, &callback, now())
}

pub fn needs_renewal(tokens: &Tokens, now: u64) -> bool {
    now + EARLY >= tokens.expires_at
}

pub fn renew(http: &dyn Http, account: &ChatGpt, now: u64) -> Result<Tokens, Renewal> {
    let Some(tokens) = &account.tokens else {
        return Err(Renewal::SignInAgain);
    };
    let (status, mut body) = post_form(
        http,
        TOKEN,
        &[
            ("grant_type", "refresh_token"),
            ("client_id", &account.client_id),
            ("refresh_token", tokens.refresh.expose()),
            ("resource", RESOURCE),
        ],
    )
    .map_err(Renewal::Failed)?;
    let outcome = if status == 200 {
        json::parse(&body)
            .ok()
            .and_then(|mut v| {
                let fresh = tokens_from(&v, now);
                v.wipe();
                fresh
            })
            .ok_or_else(|| Renewal::Failed("ChatGPT's answer could not be read.".to_string()))
    } else {
        let (code, _) = error_text(&body);
        match code.as_str() {
            "invalid_grant"
            | "invalid_refresh_token"
            | "token_expired"
            | "refresh_token_expired"
            | "refresh_token_invalidated"
            | "refresh_token_reused" => Err(Renewal::SignInAgain),
            _ => Err(Renewal::Failed(format!(
                "ChatGPT could not renew the sign-in (HTTP status {status}). Try again in a moment."
            ))),
        }
    };
    agent_saifu_core::crypto::secret::zeroize_string(&mut body);
    outcome
}

/// Ends the session at OpenAI. Whether that was confirmed.
pub fn revoke(http: &dyn Http, account: &ChatGpt) -> bool {
    let Some(tokens) = &account.tokens else {
        return true;
    };
    let Some(endpoint) = get(http, DISCOVERY)
        .ok()
        .and_then(|b| json::parse(&b).ok())
        .map(|v| text_of(&v, "revocation_endpoint").to_string())
        .filter(|url| url.starts_with("https://auth.openai.com/"))
    else {
        return false;
    };
    let pairs = [
        ("token", tokens.refresh.expose()),
        ("token_type_hint", "refresh_token"),
        ("client_id", &account.client_id),
    ];
    matches!(post_form(http, &endpoint, &pairs), Ok((200, _)))
}

#[cfg(test)]
mod tests {
    use super::super::http::mock::Script;
    use super::*;

    fn attempt() -> Attempt {
        Attempt {
            state: "STATE".into(),
            nonce: "NONCE".into(),
            verifier: "VERIFIER".into(),
            redirect: "http://127.0.0.1:1455/auth/callback".into(),
        }
    }

    /// An RSA key made for these tests with OpenSSL, and tokens it signed.
    const KEYS: &str = include_str!("testdata/jwks.json");
    const TOKEN_OK: &str = include_str!("testdata/id_token.txt");

    fn check(token: &str, client: &str, nonce: &str, now: u64) -> Result<Identity, String> {
        let keys = json::parse(KEYS).unwrap();
        verify_id_token(token.trim(), &keys, client, nonce, now)
    }

    #[test]
    fn only_a_signed_token_for_this_attempt_is_accepted() {
        let who = check(TOKEN_OK, "oaiapp_test", "NONCE", 1000).unwrap();
        assert_eq!(
            (who.subject.as_str(), who.email.as_str()),
            ("user-1", "a@example.com")
        );
        assert!(check(TOKEN_OK, "another", "NONCE", 1000).is_err());
        assert!(check(TOKEN_OK, "oaiapp_test", "OTHER", 1000).is_err());
        assert!(
            check(TOKEN_OK, "oaiapp_test", "NONCE", 5_000_000_000).is_err(),
            "expired"
        );
        let parts: Vec<&str> = TOKEN_OK.trim().split('.').collect();
        let forged = base64::encode_url(br#"{"iss":"https://auth.openai.com","aud":"oaiapp_test","exp":4000000000,"nonce":"NONCE","sub":"evil"}"#);
        assert!(
            check(
                &format!("{}.{forged}.{}", parts[0], parts[2]),
                "oaiapp_test",
                "NONCE",
                1
            )
            .is_err()
        );
        let none = base64::encode_url(br#"{"alg":"none"}"#);
        assert!(check(&format!("{none}.{forged}."), "oaiapp_test", "NONCE", 1).is_err());
        assert!(check("", "oaiapp_test", "NONCE", 1).is_err());
    }

    #[test]
    fn the_first_sign_in_registers_and_later_ones_reuse_it() {
        let first = attempt().url(None, "urn:uuid:x");
        assert!(first.starts_with(
            "https://auth.openai.com/api/accounts/authorize?client_id=dynamic_agent_client&"
        ));
        for part in [
            "agent_name_hint=Saifu",
            "ext_agent_host_id=urn%3Auuid%3Ax",
            "chatgpt.tokens.use.direct",
            "code_challenge_method=S256",
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A1455%2Fauth%2Fcallback",
        ] {
            assert!(first.contains(part), "{part}");
        }
        assert!(!first.contains("VERIFIER"));
        let known = ChatGpt {
            client_id: "oaiapp_1".into(),
            id_token: SecretString::new("ID".into()),
            ..ChatGpt::default()
        };
        let again = attempt().url(Some(&known), "h");
        assert!(again.contains("client_id=oaiapp_1&") && again.contains("id_token_hint=ID"));
        assert!(!again.contains("agent_name_hint"));
    }

    #[test]
    fn callbacks_of_others_are_ignored() {
        let a = attempt();
        let read = |target: &str| read_callback(&format!("GET {target} HTTP/1.1"), &a);
        assert_eq!(read("/favicon.ico"), None);
        assert_eq!(read("/auth/callback?code=x&state=WRONG"), None);
        assert_eq!(read("/auth/callback?code=x"), None);
        let ok = read("/auth/callback?code=c%2B1&state=STATE&client_id=oaiapp_9")
            .unwrap()
            .unwrap();
        assert_eq!(
            (ok.code.as_str(), ok.client_id.as_deref()),
            ("c+1", Some("oaiapp_9"))
        );
        let denied = read("/auth/callback?error=access_denied&state=STATE").unwrap();
        assert!(denied.unwrap_err().ends_with("for this account."));
        let denied =
            "/auth/callback?error=access_denied&error_description=Plan+too+small&state=STATE";
        let why = read(denied).unwrap().unwrap_err();
        assert!(why.ends_with("ChatGPT said: Plan too small"), "{why}");
    }

    fn answer(scope: &str) -> Script {
        let tokens = format!(
            r#"{{"access_token":"AT","refresh_token":"RT","id_token":"{}","expires_in":3600,"scope":"{scope}"}}"#,
            TOKEN_OK.trim()
        );
        Script::new(vec![(200, tokens), (200, KEYS.to_string())])
    }

    fn text(failure: Failure) -> String {
        match failure {
            Failure::CodeRefused(why) | Failure::Other(why) => why,
        }
    }

    fn callback(id: Option<&str>) -> Callback {
        Callback {
            code: "C".into(),
            client_id: id.map(str::to_string),
        }
    }

    #[test]
    fn the_code_is_exchanged_and_plan_use_must_be_granted() {
        let http = answer(SCOPES);
        let a = exchange(
            &http,
            &attempt(),
            None,
            &callback(Some("oaiapp_test")),
            1000,
        )
        .unwrap();
        assert_eq!(
            (a.client_id.as_str(), a.email.as_str()),
            ("oaiapp_test", "a@example.com")
        );
        assert_eq!(a.tokens.as_ref().unwrap().expires_at, 4600);
        let sent = http.asked.lock().unwrap()[0].2.clone();
        assert!(sent.contains("code_verifier=VERIFIER") && sent.contains("client_id=oaiapp_test"));
        let go = |http: &Script, known: Option<&ChatGpt>, id| {
            exchange(http, &attempt(), known, &callback(id), 1000)
                .err()
                .map(text)
                .unwrap_or_default()
        };
        assert!(go(&answer("openid email"), None, Some("oaiapp_test")).contains("did not allow"));
        assert!(
            !go(&answer(SCOPES), None, None).is_empty(),
            "no new registration"
        );
        assert!(!go(&answer(SCOPES), Some(&a), Some("oaiapp_other")).is_empty());
        let someone = ChatGpt {
            subject: "user-2".into(),
            ..a.clone()
        };
        assert!(go(&answer(SCOPES), Some(&someone), None).contains("another ChatGPT account"));
        // Registered before, but that sign-in was never finished.
        let unfinished = ChatGpt {
            client_id: "oaiapp_test".into(),
            ..ChatGpt::default()
        };
        assert!(go(&answer(SCOPES), Some(&unfinished), None).is_empty());
    }

    #[test]
    fn a_refused_exchange_says_why() {
        let why = |status, body: &str| {
            let http = Script::new(vec![(status, body.to_string())]);
            exchange(&http, &attempt(), None, &callback(Some("oaiapp_1")), 1)
                .err()
                .map(text)
                .unwrap()
        };
        let plain = why(400, r#"{"error":"invalid_grant"}"#);
        assert!(plain.contains("400 (invalid_grant)"), "{plain}");
        let full = why(
            403,
            r#"{"error":{"code":"unsupported_country","message":"Not here."}}"#,
        );
        assert!(
            full.contains("403 (unsupported_country: Not here)"),
            "{full}"
        );
        assert!(why(502, "<html>").contains("status 502."));
        let cut = why(200, r#"{"access_token":"SECRET","#);
        assert!(cut.contains("could not be read") && !cut.contains("SECRET"));
    }

    #[test]
    fn renewals_rotate_or_ask_for_a_new_sign_in() {
        let account = ChatGpt {
            client_id: "c".into(),
            tokens: Some(Tokens {
                access: SecretString::new("old".into()),
                refresh: SecretString::new("R1".into()),
                expires_at: 1000,
            }),
            ..ChatGpt::default()
        };
        assert!(needs_renewal(account.tokens.as_ref().unwrap(), 900));
        assert!(!needs_renewal(account.tokens.as_ref().unwrap(), 800));
        let http = Script::new(vec![
            (
                200,
                r#"{"access_token":"new","refresh_token":"R2","expires_in":3600}"#.into(),
            ),
            (400, r#"{"error":"invalid_grant"}"#.into()),
            (503, "busy".into()),
        ]);
        let Ok(fresh) = renew(&http, &account, 1000) else {
            panic!()
        };
        assert_eq!(
            (fresh.access.expose(), fresh.refresh.expose()),
            ("new", "R2")
        );
        assert!(matches!(
            renew(&http, &account, 1000),
            Err(Renewal::SignInAgain)
        ));
        assert!(matches!(
            renew(&http, &account, 1000),
            Err(Renewal::Failed(_))
        ));
    }

    #[test]
    fn a_whole_sign_in_through_the_local_callback() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let browser = std::thread::spawn(move || {
            let visit = |path: &str| {
                let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
                s.write_all(format!("GET {path} HTTP/1.1\r\nhost: x\r\n\r\n").as_bytes())
                    .unwrap();
                let mut page = String::new();
                s.read_to_string(&mut page).unwrap();
                page
            };
            (
                visit("/favicon.ico"),
                visit("/auth/callback?code=C&state=STATE"),
            )
        });
        let got = wait_for_callback(&listener, &attempt(), &AtomicBool::new(false)).unwrap();
        assert_eq!(got.code, "C");
        let (other, page) = browser.join().unwrap();
        assert!(other.starts_with("HTTP/1.1 404") && page.contains("finishing the sign-in"));
        let stopped = wait_for_callback(&listener, &attempt(), &AtomicBool::new(true));
        assert!(stopped.unwrap_err().contains("cancelled"));
    }
}
