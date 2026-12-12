//! The Objects tab of a Sui wallet: NFTs, names and everything else it holds besides coins.

use dioxus::prelude::*;

use crate::backend::{Args, Backend, OBJECTS};
use crate::fmt::short_address;
use crate::images::{Picture, use_picture};
use crate::model::{ObjectList, SuiObject, parse_objects};
use crate::state::{AppState, Sheet};
use crate::widgets::*;

const PAGE: u64 = 20;

#[component]
pub fn ObjectsPanel(wallet: String) -> Element {
    let mut state = use_context::<AppState>();
    let mut busy = use_signal(|| false);
    let mut problem = use_signal(|| None::<String>);
    let name = wallet.clone();
    let mut load = move |cursor: Option<String>| {
        if *busy.peek() {
            return;
        }
        busy.set(true);
        problem.set(None);
        let backend = consume_context::<Backend>();
        let name = name.clone();
        spawn(async move {
            let args = Args::new()
                .text("wallet_name", &name)
                .int("limit", PAGE)
                .opt("cursor", cursor.as_deref().unwrap_or_default())
                .build();
            match backend.call(OBJECTS, args).await {
                Ok(answer) => {
                    let page = parse_objects(&name, &answer);
                    let mut shown = state.objects.write();
                    match &mut *shown {
                        Some(list) if cursor.is_some() && list.wallet == name => list.append(page),
                        // A refresh dropped the list meanwhile: start over from its first page.
                        _ if cursor.is_some() => {}
                        _ => *shown = Some(page),
                    }
                }
                Err(message) => problem.set(Some(message)),
            }
            busy.set(false);
        });
    };
    let list: Option<ObjectList> = state.objects.read().clone().filter(|l| l.wallet == wallet);
    // Loads when the tab opens and again after a refresh dropped the list, but does not repeat
    // a failure on its own.
    let missing = list.is_none() && !*busy.read();
    let mut first_load = load.clone();
    use_effect(use_reactive!(|missing| {
        if missing && problem.peek().is_none() {
            first_load(None);
        }
    }));
    let cursor = list.as_ref().and_then(|l| l.next_cursor.clone());
    let retry_cursor = cursor.clone();
    let mut retry = load.clone();
    rsx! {
        if let Some(list) = &list {
            if list.objects.is_empty() && cursor.is_none() {
                div { class: "empty sub", "No objects yet. NFTs, names and other Sui objects appear here." }
            }
            div { class: "object-grid",
                for object in list.objects.iter().cloned() {
                    ObjectCard { key: "{object.id}", object }
                }
            }
            for warning in list.warnings.iter() {
                Notice { warn: true, "{warning}" }
            }
        }
        if let Some(message) = problem.read().clone() {
            Alert { message: format!("Objects could not be loaded: {message}") }
            button { class: "secondary", onclick: move |_| retry(retry_cursor.clone()), "Try again" }
        } else if *busy.read() {
            Busy { label: "Loading objects…" }
        } else if cursor.is_some() {
            button { class: "secondary", onclick: move |_| load(cursor.clone()), "Show more" }
        }
        if list.is_some_and(|l| !l.objects.is_empty()) {
            p { class: "sub hint", "Anyone can send objects to a wallet. Do not follow links or offers in ones you do not recognise." }
        }
    }
}

#[component]
fn ObjectImage(object: SuiObject) -> Element {
    let picture = use_picture(object.image.clone());
    // The bytes looked like an image, but the web view may still not be able to draw them.
    let mut broken = use_signal(|| false);
    let initial: String = object.name.chars().take(1).collect();
    rsx! {
        span { class: "object-image",
            match picture {
                Picture::Ready(image) if !*broken.read() => rsx! {
                    img { src: "{image}", alt: "{object.name}", onerror: move |_| broken.set(true) }
                },
                Picture::Loading => rsx! { span { class: "spin", aria_label: "Loading image" } },
                _ => rsx! { span { aria_hidden: "true", "{initial}" } },
            }
        }
    }
}

#[component]
fn ObjectCard(object: SuiObject) -> Element {
    let state = use_context::<AppState>();
    let picked = object.clone();
    rsx! {
        button { class: "object-card", onclick: move |_| state.open(Sheet::Object(picked.clone())),
            ObjectImage { object: object.clone() }
            strong { "{object.name}" }
            span { class: "sub", "{object.kind}" }
        }
    }
}

#[component]
pub fn ObjectSheet(object: SuiObject) -> Element {
    let state = use_context::<AppState>();
    let id = object.id.clone();
    let link = object.explorer_url.clone();
    rsx! {
        SheetFrame { title: object.name.clone(),
            div { class: "object-large", ObjectImage { object: object.clone() } }
            if !object.description.is_empty() {
                p { class: "sub", "{object.description}" }
            }
            Detail { label: "Object ID", value: object.id.clone() }
            Detail { label: "Type", value: object.type_repr.clone() }
            if let Some(kiosk) = &object.kiosk {
                Detail { label: "Held in kiosk", value: short_address(kiosk) }
            }
            Detail { label: "Transferable", value: if object.transferable { "Yes" } else { "Restricted by its type" } }
            button { class: "primary", onclick: move |_| copy_text(id.clone(), state), "Copy object ID" }
            button { class: "secondary", onclick: move |_| copy_text(link.clone(), state), "Copy explorer link" }
        }
    }
}
