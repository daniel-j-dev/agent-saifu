//! Building blocks shared by every screen.

use agent_saifu_core::blockchain::Blockchain;
use agent_saifu_core::crypto::secret::zeroize_string;
use agent_saifu_core::json::Value;
use agent_saifu_core::service::max_native_warning;
use dioxus::prelude::*;

use crate::backend::Backend;
use crate::fmt::{
    BETA_HINT, MAX_TEXT, humanize_key, is_max, is_test_network, network_label, quantum_label,
};
use crate::images::native_icon;
use crate::state::AppState;

#[derive(Clone, PartialEq, Debug)]
pub enum Task {
    Idle,
    Busy,
    Done(Value),
    Failed(String),
}

impl Task {
    pub fn is_busy(&self) -> bool {
        matches!(self, Task::Busy)
    }

    pub fn answer(&self) -> Option<&Value> {
        match self {
            Task::Done(v) => Some(v),
            _ => None,
        }
    }
}

/// A task whose answer (which can hold a recovery phrase or key) is wiped when its screen goes.
pub fn use_task() -> Signal<Task> {
    let mut task = use_signal(|| Task::Idle);
    use_drop(move || {
        if let Ok(mut current) = task.try_write()
            && let Task::Done(answer) = &mut *current
        {
            answer.wipe();
        }
    });
    task
}

/// A text signal that is overwritten with zeros when its screen goes away. Use for passwords,
/// recovery phrases and keys.
pub fn use_secret() -> Signal<String> {
    let secret = use_signal(String::new);
    use_drop(move || wipe(secret));
    secret
}

pub fn wipe(mut secret: Signal<String>) {
    if let Ok(mut text) = secret.try_write() {
        zeroize_string(&mut text);
    }
}

/// The network a simulation ran on.
pub fn reviewed_network(simulation: &Task) -> Option<String> {
    simulation
        .answer()
        .and_then(|v| v.get("network"))
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Runs a wallet tool without blocking the screen. `on_ok` sees the answer before the task
/// switches to `Done`.
pub fn run_tool(
    mut task: Signal<Task>,
    name: &'static str,
    args: Value,
    on_ok: impl FnOnce(&Value) + 'static,
) {
    if task.peek().is_busy() {
        return;
    }
    task.set(Task::Busy);
    let backend = consume_context::<Backend>();
    spawn(async move {
        match backend.call(name, args).await {
            Ok(answer) => {
                on_ok(&answer);
                task.set(Task::Done(answer));
            }
            Err(message) => task.set(Task::Failed(message)),
        }
    });
}

/// Shows progress or the error of a task; nothing otherwise.
#[component]
pub fn TaskStatus(
    task: Signal<Task>,
    #[props(default = "Working…".to_string())] label: String,
) -> Element {
    match &*task.read() {
        Task::Busy => rsx! { Busy { label } },
        Task::Failed(message) => rsx! { Alert { message: message.clone() } },
        _ => rsx! {},
    }
}

#[component]
pub fn Busy(label: String) -> Element {
    rsx! {
        div { class: "busy", role: "status",
            span { class: "spin" }
            "{label}"
        }
    }
}

#[component]
pub fn Alert(message: String) -> Element {
    rsx! { div { class: "notice warn", role: "alert", "{message}" } }
}

#[component]
pub fn Notice(#[props(default)] warn: bool, children: Element) -> Element {
    let class = if warn { "notice warn" } else { "notice" };
    rsx! { div { class: "{class}", {children} } }
}

/// Says whether a wallet is post-quantum safe; shown wherever a wallet is named.
#[component]
pub fn QuantumBadge(
    post_quantum: bool,
    /// Off where space is tight, as on the wallet card.
    #[props(default = true)]
    show_beta: bool,
) -> Element {
    let (label, hint) = quantum_label(post_quantum);
    let class = if post_quantum {
        "badge quantum safe"
    } else {
        "badge quantum"
    };
    rsx! {
        span { class, title: hint,
            span { aria_hidden: "true", if post_quantum { "⛨ " } else { "○ " } }
            "{label}"
        }
        if post_quantum && show_beta {
            BetaBadge {}
        }
    }
}

/// Marks post-quantum wallets while their signing library has no independent audit.
#[component]
pub fn BetaBadge() -> Element {
    rsx! { span { class: "badge quantum beta", title: BETA_HINT, "Beta" } }
}

/// Marks a wallet whose coins are only for testing; nothing on mainnet.
#[component]
pub fn TestNetworkBadge(chain: Blockchain, network: String) -> Element {
    if !is_test_network(&network) {
        return rsx! {};
    }
    let label = network_label(chain, &network);
    rsx! {
        span { class: "badge testnet", title: "A test network: its coins have no value.", "{label}" }
    }
}

#[component]
pub fn Detail(label: String, value: String) -> Element {
    rsx! {
        div { class: "details",
            span { "{label}" }
            span { class: "wrap", "{value}" }
        }
    }
}

fn field_id(label: &str) -> String {
    let slug: String = label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    format!("f-{slug}")
}

#[component]
pub fn Field(
    label: String,
    value: Signal<String>,
    #[props(default)] placeholder: String,
    #[props(default = "text".to_string())] kind: String,
    #[props(default)] hint: String,
) -> Element {
    let id = field_id(&label);
    let mode = if kind == "number" { "decimal" } else { "text" };
    rsx! {
        div { class: "field",
            label { r#for: "{id}", "{label}" }
            input {
                id: "{id}",
                r#type: if kind == "number" { "text" } else { "{kind}" },
                inputmode: "{mode}",
                value: "{value}",
                placeholder: "{placeholder}",
                autocomplete: "off",
                autocapitalize: "off",
                spellcheck: "false",
                oninput: move |e| value.set(e.value()),
            }
            if !hint.is_empty() {
                p { class: "sub hint", "{hint}" }
            }
        }
    }
}

/// The input of an amount that can be "Max". Tapping it then clears it for typing a number.
#[component]
pub fn AmountInput(
    value: Signal<String>,
    label: String,
    #[props(default)] id: String,
    #[props(default)] class: String,
) -> Element {
    rsx! {
        input {
            id: "{id}",
            class: "{class}",
            aria_label: "{label}",
            inputmode: "decimal",
            value: "{value}",
            placeholder: "0.00",
            autocomplete: "off",
            autocapitalize: "off",
            spellcheck: "false",
            onfocus: move |_| {
                if is_max(&value.peek()) {
                    value.set(String::new());
                }
            },
            oninput: move |e| value.set(e.value()),
        }
    }
}

/// Picks the most the wallet can send or swap; the wallet works out the number.
#[component]
pub fn MaxButton(value: Signal<String>) -> Element {
    let active = is_max(&value.read());
    rsx! {
        button {
            class: if active { "max-btn active" } else { "max-btn" },
            r#type: "button",
            aria_label: "Use the maximum amount",
            aria_pressed: "{active}",
            onclick: move |_| value.set(MAX_TEXT.to_string()),
            "MAX"
        }
    }
}

/// Says what the maximum of a coin means, and warns when it is the coin that pays for gas.
#[component]
pub fn MaxNotice(chain: Blockchain, symbol: String, native: bool) -> Element {
    if !native {
        return rsx! {};
    }
    let warning = max_native_warning(chain, &symbol);
    let mut letters = warning.chars();
    let first: String = letters
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .collect();
    rsx! {
        Notice { warn: true, "⚠  {first}{letters.as_str()}." }
    }
}

#[component]
pub fn PasswordField(
    value: Signal<String>,
    #[props(default = "Wallet password".to_string())] label: String,
) -> Element {
    rsx! { Field { label, value, kind: "password", placeholder: "Enter your password" } }
}

#[component]
pub fn TextArea(
    label: String,
    value: Signal<String>,
    #[props(default)] placeholder: String,
) -> Element {
    let id = field_id(&label);
    rsx! {
        div { class: "field",
            label { r#for: "{id}", "{label}" }
            textarea {
                id: "{id}",
                value: "{value}",
                placeholder: "{placeholder}",
                autocomplete: "off",
                autocapitalize: "off",
                spellcheck: "false",
                oninput: move |e| value.set(e.value()),
            }
        }
    }
}

#[component]
pub fn SelectField(
    label: String,
    value: Signal<String>,
    options: Vec<(String, String)>,
) -> Element {
    let id = field_id(&label);
    rsx! {
        div { class: "field",
            label { r#for: "{id}", "{label}" }
            select {
                id: "{id}",
                value: "{value}",
                onchange: move |e| value.set(e.value()),
                for (v , l) in options.iter() {
                    option { value: "{v}", selected: *v == *value.read(), "{l}" }
                }
            }
        }
    }
}

fn glyph(symbol: &str) -> String {
    match symbol {
        "ETH" => "⟠".to_string(),
        "SUI" => "◒".to_string(),
        "SOL" => "≋".to_string(),
        "BTC" => "₿".to_string(),
        "USDC" | "USDT" | "DAI" => "$".to_string(),
        other => other
            .chars()
            .next()
            .map(String::from)
            .unwrap_or_else(|| "?".to_string()),
    }
}

#[component]
pub fn Coin(
    symbol: String,
    #[props(default)] small: bool,
    /// A `data:` URL. A letter is shown without one, or when it cannot be drawn.
    #[props(default)]
    image: Option<String>,
) -> Element {
    let mut broken = use_signal(|| None::<String>);
    let image = image.filter(|i| broken.read().as_ref() != Some(i));
    let size = if small { " small" } else { "" };
    match image {
        Some(image) => rsx! {
            span { class: "coin pictured{size}",
                img { src: "{image}", alt: "", onerror: move |_| broken.set(Some(image.clone())) }
            }
        },
        None => rsx! {
            span { class: "coin {symbol.to_lowercase()}{size}", "{glyph(&symbol)}" }
        },
    }
}

/// The icon of a blockchain's own coin.
#[component]
pub fn ChainIcon(symbol: String, #[props(default)] small: bool) -> Element {
    let image = native_icon(&symbol).map(str::to_string);
    rsx! { Coin { symbol, small, image } }
}

/// Enter in a text field presses the first enabled primary button inside `container`.
pub fn press_primary_on_enter(event: &KeyboardEvent, container: &str) {
    if event.key() != Key::Enter {
        return;
    }
    let script = format!(
        "const a = document.activeElement; \
         if (a && a.tagName === 'INPUT') {{ \
           const b = document.querySelector('{container} button.primary:not(:disabled)'); \
           if (b) b.click(); }}"
    );
    document::eval(&script);
}

/// A bottom sheet (a centred card on wide screens) over the current screen.
#[component]
pub fn SheetFrame(title: String, children: Element) -> Element {
    let state = use_context::<AppState>();
    rsx! {
        div {
            class: "overlay",
            onclick: move |_| state.close(),
            section {
                class: "sheet",
                role: "dialog",
                aria_modal: "true",
                aria_label: "{title}",
                onclick: move |e| e.stop_propagation(),
                onkeydown: move |e| press_primary_on_enter(&e, ".sheet"),
                div { class: "sheet-grip" }
                div { class: "sheet-head",
                    h2 { "{title}" }
                    button {
                        class: "icon-btn",
                        aria_label: "Close",
                        onclick: move |_| state.close(),
                        "✕"
                    }
                }
                {children}
            }
        }
    }
}

#[component]
pub fn Intro(title: String, subtitle: String) -> Element {
    rsx! {
        div { class: "intro",
            h1 { "{title}" }
            p { class: "sub", "{subtitle}" }
        }
    }
}

#[component]
pub fn LinkRow(
    icon: String,
    title: String,
    subtitle: String,
    onclick: EventHandler<MouseEvent>,
) -> Element {
    rsx! {
        button { class: "list-link", onclick: move |e| onclick.call(e),
            span { class: "listicon", "{icon}" }
            span { class: "grow",
                strong { "{title}" }
                span { class: "sub", "{subtitle}" }
            }
            b { "›" }
        }
    }
}

/// Renders any wallet answer as labelled rows, for details that have no dedicated layout.
#[component]
pub fn JsonView(value: Value) -> Element {
    rsx! { div { class: "json", {rows(&value)} } }
}

fn scalar(value: &Value) -> String {
    match value {
        Value::Null => "—".to_string(),
        Value::Bool(true) => "yes".to_string(),
        Value::Bool(false) => "no".to_string(),
        Value::Number(n) => n.clone(),
        Value::String(s) if s.is_empty() => "—".to_string(),
        Value::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn rows(value: &Value) -> Element {
    match value {
        Value::Object(pairs) => rsx! {
            for (key , v) in pairs.iter() {
                {node(Some(key), v)}
            }
        },
        Value::Array(items) => rsx! {
            for v in items.iter() {
                {node(None, v)}
            }
        },
        other => rsx! { div { class: "kv", span { class: "v", "{scalar(other)}" } } },
    }
}

fn node(key: Option<&str>, value: &Value) -> Element {
    let label = key.map(humanize_key).unwrap_or_default();
    match value {
        Value::Object(_) | Value::Array(_) => {
            let plain_list = matches!(value, Value::Array(items) if items.iter().all(|i| !matches!(i, Value::Object(_) | Value::Array(_))));
            if plain_list {
                let joined = match value {
                    Value::Array(items) => items.iter().map(scalar).collect::<Vec<_>>().join(", "),
                    _ => String::new(),
                };
                let joined = if joined.is_empty() {
                    "—".to_string()
                } else {
                    joined
                };
                return rsx! {
                    div { class: "kv",
                        span { class: "k", "{label}" }
                        span { class: "v", "{joined}" }
                    }
                };
            }
            rsx! {
                div { class: "kv-group",
                    if key.is_some() {
                        div { class: "k-head", "{label}" }
                    }
                    div { class: "kv-children", {rows(value)} }
                }
            }
        }
        other => rsx! {
            div { class: "kv",
                if key.is_some() {
                    span { class: "k", "{label}" }
                }
                span { class: "v", "{scalar(other)}" }
            }
        },
    }
}

/// Copies text to the clipboard (falls back to the old selection trick on webviews that deny
/// the clipboard API) and reports the result in a toast.
pub fn copy_text(text: String, state: AppState) {
    spawn(async move {
        let script = r#"
            const text = await dioxus.recv();
            try { await navigator.clipboard.writeText(text); return true; } catch (e) {}
            try {
                const box = document.createElement('textarea');
                box.value = text; box.style.position = 'fixed'; box.style.opacity = '0';
                document.body.appendChild(box); box.select();
                const ok = document.execCommand('copy');
                document.body.removeChild(box);
                return ok;
            } catch (e) { return false; }
        "#;
        let eval = document::eval(script);
        let _ = eval.send(text);
        let copied = matches!(eval.join::<bool>().await, Ok(true));
        state.toast(if copied {
            "Copied"
        } else {
            "Copy is unavailable here. Select the text instead."
        });
    });
}

/// A small button with the usual two-sheets copy icon.
#[component]
pub fn CopyButton(text: String, label: String) -> Element {
    let state = use_context::<AppState>();
    rsx! {
        button {
            class: "copy-btn",
            aria_label: "{label}",
            title: "{label}",
            onclick: move |_| copy_text(text.clone(), state),
            svg {
                view_box: "0 0 24 24",
                width: "14",
                height: "14",
                fill: "none",
                stroke: "currentColor",
                stroke_width: "2",
                stroke_linecap: "round",
                stroke_linejoin: "round",
                rect {
                    x: "9",
                    y: "9",
                    width: "12",
                    height: "12",
                    rx: "2",
                }
                path { d: "M5 15H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1h10a1 1 0 0 1 1 1v1" }
            }
        }
    }
}

/// Reads the clipboard into `target`.
pub fn paste_into(mut target: Signal<String>, state: AppState) {
    spawn(async move {
        let script =
            "try { return await navigator.clipboard.readText(); } catch (e) { return ''; }";
        match document::eval(script).join::<String>().await {
            Ok(text) if !text.is_empty() => target.set(text),
            _ => state.toast("Paste is unavailable here. Long-press the field to paste."),
        }
    });
}
