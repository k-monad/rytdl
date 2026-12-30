//! Standalone Windows downloader. Build with `cargo build --locked --release`.
//! Paste a YouTube watch, Shorts, share or direct HTTPS file link and choose a folder.
//! Use only for videos you have permission to download. The app works without a
//! sign-in and skips live, restricted and encrypted streams.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod window;
#[cfg(windows)]
mod windows_text;

#[cfg(windows)]
fn main() {
    window::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("{} requires Windows.", env!("CARGO_BIN_NAME"));
}
