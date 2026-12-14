//! The desktop browser: a separate process with one OS webview (WebKitGTK, WebView2 or
//! WKWebView), started as `agent-saifu-ui --browser-helper`. It never sees a key, a password or
//! the wallet; it only loads pages and runs the agent's page script.
//!
//! It talks to the app over its stdin and stdout, one JSON object per line:
//! - in: `{"id":1,"op":"navigate","url":"https://…"}`, `{"id":2,"op":"eval","js":"…"}`,
//!   `{"id":3,"op":"show"}`, `{"id":4,"op":"hide"}`, `{"id":5,"op":"url"}`
//! - out: `{"id":1,"ok":true,"value":…}` or `{"id":1,"ok":false,"error":"…"}`, and events such
//!   as `{"event":"load","state":"finished","url":"…"}` or `{"event":"popup","url":"…"}`.
//!
//! When the app closes stdin, for example by quitting, the helper ends.

use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};

use agent_saifu_core::json::{self, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, PageLoadEvent, WebViewBuilder};

use super::{PAGE_SCRIPT, allowed_address};

enum Order {
    Line(Value),
    Closed,
}

type Out = Arc<Mutex<std::io::Stdout>>;

/// The page size sites see: a common laptop screen.
const WIDTH: f64 = 1280.0;
const HEIGHT: f64 = 900.0;

fn send(out: &Out, message: Value) {
    if let Ok(mut out) = out.lock() {
        let _ = writeln!(out, "{}", message.to_json());
        let _ = out.flush();
    }
}

fn reply(out: &Out, id: &Value, outcome: Result<Value, String>) {
    let mut pairs = vec![("id", id.clone())];
    match outcome {
        Ok(value) => pairs.extend([("ok", Value::Bool(true)), ("value", value)]),
        Err(why) => pairs.extend([("ok", Value::Bool(false)), ("error", Value::String(why))]),
    }
    send(out, Value::object(pairs));
}

fn event(out: &Out, kind: &str, fields: Vec<(&str, Value)>) {
    let mut pairs = vec![("event", Value::str(kind))];
    pairs.extend(fields);
    send(out, Value::object(pairs));
}

pub fn run() {
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    if let Err(why) = serve(out.clone()) {
        event(&out, "failed", vec![("error", Value::String(why))]);
    }
}

fn serve(out: Out) -> Result<(), String> {
    let event_loop = EventLoopBuilder::<Order>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(order) = json::parse(&line) {
                let _ = proxy.send_event(Order::Line(order));
            }
        }
        let _ = proxy.send_event(Order::Closed);
    });

    let shown = std::env::var("SAIFU_BROWSER_VISIBLE").is_ok_and(|v| v == "1");
    let icon = tao::window::Icon::from_rgba(
        crate::WINDOW_ICON.to_vec(),
        crate::WINDOW_ICON_SIZE,
        crate::WINDOW_ICON_SIZE,
    )
    .ok();
    let window = WindowBuilder::new()
        .with_title("Saifu · agent browser")
        .with_window_icon(icon)
        .with_visible(shown)
        .with_inner_size(LogicalSize::new(WIDTH, HEIGHT))
        .build(&event_loop)
        .map_err(|e| format!("cannot open the browser window: {e}"))?;

    let loads = out.clone();
    let popups = out.clone();
    let builder = WebViewBuilder::new()
        .with_initialization_script_for_main_only(PAGE_SCRIPT, true)
        // No saved logins or cookies between runs.
        .with_incognito(true)
        .with_navigation_handler(|url| allowed_address(&url).is_ok() || url == "about:blank")
        .with_new_window_req_handler(move |url, _| {
            // New windows are not opened; the agent can open the address itself.
            event(&popups, "popup", vec![("url", Value::String(url))]);
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |state, url| {
            let state = match state {
                PageLoadEvent::Started => "started",
                PageLoadEvent::Finished => "finished",
            };
            event(
                &loads,
                "load",
                vec![("state", Value::str(state)), ("url", Value::String(url))],
            );
        })
        .with_url("about:blank");

    // A hidden window has no size, so pages would lay out at zero width. GTK can draw into an
    // offscreen window instead, which works on X11 and Wayland and is never shown.
    #[cfg(target_os = "linux")]
    let _offscreen;
    #[cfg(target_os = "linux")]
    let webview = {
        use gtk::prelude::*;
        use wry::WebViewBuilderExtUnix;
        if shown {
            use tao::platform::unix::WindowExtUnix;
            let vbox = window
                .default_vbox()
                .ok_or("the browser window has no content area")?;
            _offscreen = None;
            builder.build_gtk(vbox)
        } else {
            let offscreen = gtk::OffscreenWindow::new();
            offscreen.set_default_size(WIDTH as i32, HEIGHT as i32);
            let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
            offscreen.add(&area);
            let built = builder.build_gtk(&area);
            offscreen.show_all();
            _offscreen = Some(offscreen);
            built
        }
    };
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window);
    let webview = webview.map_err(|e| format!("cannot start the web view: {e}"))?;
    event(&out, "ready", vec![]);

    event_loop.run(move |happened, _, flow| {
        *flow = ControlFlow::Wait;
        match happened {
            Event::UserEvent(Order::Closed) => *flow = ControlFlow::Exit,
            Event::UserEvent(Order::Line(order)) => {
                let id = order.get("id").cloned().unwrap_or(Value::Null);
                let text = |key: &str| order.get(key).and_then(Value::as_str).unwrap_or_default();
                match text("op") {
                    "navigate" => {
                        let outcome = allowed_address(text("url")).and_then(|url| {
                            webview.load_url(&url).map_err(|e| e.to_string())?;
                            Ok(Value::String(url))
                        });
                        reply(&out, &id, outcome);
                    }
                    "eval" => {
                        let answer = out.clone();
                        let asked = id.clone();
                        let started =
                            webview.evaluate_script_with_callback(text("js"), move |result| {
                                reply(&answer, &asked, Ok(Value::String(result)));
                            });
                        if let Err(e) = started {
                            reply(&out, &id, Err(e.to_string()));
                        }
                    }
                    "url" => reply(
                        &out,
                        &id,
                        webview.url().map(Value::String).map_err(|e| e.to_string()),
                    ),
                    "show" | "hide" => {
                        window.set_visible(text("op") == "show");
                        reply(&out, &id, Ok(Value::Null));
                    }
                    other => reply(&out, &id, Err(format!("unknown order \"{other}\""))),
                }
            }
            // Closing a shown window only hides it; the agent may still be using the page.
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => window.set_visible(false),
            _ => {}
        }
    });
}
