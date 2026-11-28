//! KeySW for macOS: a menu bar app that watches typing and fixes words typed
//! in the wrong layout. See `app.rs` for the macOS side.

#[cfg(target_os = "macos")]
mod app;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod keymap;
#[cfg(target_os = "macos")]
mod sys;

fn main() {
    #[cfg(target_os = "macos")]
    app::run();
    #[cfg(not(target_os = "macos"))]
    eprintln!("keysw-mac runs on macOS only; on this OS try `keysw` (the CLI).");
}
