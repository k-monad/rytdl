//! Standalone Windows downloader. Build with `cargo build --locked --release`.
//! Paste a YouTube watch, Shorts, share or direct HTTPS file link and choose a folder.
//! Use only for videos you have permission to download. The app works without a
//! sign-in and skips live, restricted and encrypted streams.

#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod download;
#[cfg(any(windows, test))]
mod mux;
#[cfg(windows)]
mod net;
#[cfg(any(windows, test))]
mod video_url;
#[cfg(any(windows, test))]
mod webm;
#[cfg(windows)]
mod window;
#[cfg(windows)]
mod windows_text;
#[cfg(any(windows, test))]
mod youtube;

#[cfg(windows)]
fn main() {
    window::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Video Downloader requires Windows.");
}
