//! Shared video selection, transfer and muxing for the Windows app and CLI.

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
mod windows_text;
#[cfg(any(windows, test))]
mod youtube;

#[cfg(windows)]
pub use download::{Download, Failure, Progress, Qualities, State};
#[cfg(windows)]
pub use video_url::Source;
