//! Dioxus app for agent-saifu (desktop, Android, iOS). The wallet itself lives in `../core`.

// The demo wallet bypasses the real one, so some of its plumbing is unused there.
#![cfg_attr(feature = "demo", allow(dead_code))]

mod agent;
mod app;
mod backend;
mod browser;
#[cfg(feature = "demo")]
mod demo;
mod fmt;
mod images;
mod model;
mod objects;
mod pages;
mod picker;
mod qr;
mod sheets;
mod state;
mod swap;
mod tokens;
mod tx;
mod widgets;

/// `assets/icons/256x256.png` as raw RGBA pixels, so no image decoder is needed.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub const WINDOW_ICON: &[u8] = include_bytes!("../assets/icons/window-256.rgba");
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub const WINDOW_ICON_SIZE: u32 = 256;

fn main() {
    // The agent's browser runs as a second copy of this program, without the wallet.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if std::env::args().nth(1).as_deref() == Some(browser::HELPER_ARG) {
        browser::helper::run();
        return;
    }
    #[cfg(feature = "desktop")]
    {
        use dioxus::desktop::{Config, LogicalSize, WindowBuilder};
        let window = WindowBuilder::new()
            .with_title("Saifu")
            .with_inner_size(LogicalSize::new(520.0, 900.0))
            .with_min_inner_size(LogicalSize::new(340.0, 560.0));
        let mut config = Config::new().with_window(window).with_menu(None);
        // The window's and the taskbar's icon; installers get theirs from Dioxus.toml.
        if let Ok(icon) = dioxus::desktop::tao::window::Icon::from_rgba(
            WINDOW_ICON.to_vec(),
            WINDOW_ICON_SIZE,
            WINDOW_ICON_SIZE,
        ) {
            config = config.with_icon(icon);
        }
        dioxus::LaunchBuilder::new()
            .with_cfg(config)
            .launch(app::App);
    }
    #[cfg(not(feature = "desktop"))]
    dioxus::launch(app::App);
}
