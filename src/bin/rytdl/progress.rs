use std::io::{self, IsTerminal};

use indicatif::{ProgressBar, ProgressStyle};
use rytdl::Progress;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING,
    GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, SetConsoleMode,
};

pub struct Display {
    bar: ProgressBar,
    previous_mode: Option<(HANDLE, u32)>,
}

impl Display {
    pub fn new(quiet: bool) -> Self {
        if quiet || !io::stderr().is_terminal() {
            return Self {
                bar: ProgressBar::hidden(),
                previous_mode: None,
            };
        }
        // indicatif fills the last column. Defer line wrapping so a redraw
        // replaces this row even in the classic Windows console. Save the
        // original flags before the terminal library enables VT processing.
        let previous_mode = unsafe {
            let handle = GetStdHandle(STD_ERROR_HANDLE);
            let mut previous = 0;
            if GetConsoleMode(handle, &mut previous) != 0 {
                let mode = previous
                    | ENABLE_PROCESSED_OUTPUT
                    | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                    | DISABLE_NEWLINE_AUTO_RETURN;
                SetConsoleMode(handle, mode);
                Some((handle, previous))
            } else {
                None
            }
        };
        Self {
            bar: ProgressBar::new_spinner(),
            previous_mode,
        }
    }

    pub fn status(&self, message: &'static str) {
        if self.bar.is_hidden() {
            return;
        }
        if self.bar.message() != message {
            self.bar.set_style(ProgressStyle::default_spinner());
            self.bar.set_message(message);
        }
        self.bar.tick();
    }

    pub fn downloading(&self, progress: Progress) {
        let bar = &self.bar;
        if bar.is_hidden() {
            return;
        }
        let label = if progress.label.is_empty() {
            "Downloading".to_owned()
        } else {
            progress.label
        };
        // A fallback to another stream starts a fresh byte count and ETA.
        if bar.length() != progress.total
            || bar.message() != label
            || bar.position() > progress.bytes
        {
            let template = if let Some(total) = progress.total {
                bar.set_length(total);
                "{msg} [{wide_bar:.cyan/blue}] {percent:>3}%  {bytes_per_sec}  ETA {eta_precise}"
            } else {
                bar.unset_length();
                "{spinner:.cyan} {msg}  {bytes}  {bytes_per_sec}"
            };
            bar.set_style(
                ProgressStyle::with_template(template)
                    .unwrap()
                    .progress_chars("=> "),
            );
            bar.set_message(label);
            bar.set_position(progress.bytes);
            bar.reset_elapsed();
        } else {
            bar.set_position(progress.bytes);
        }
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        self.bar.finish_and_clear();
        if let Some((handle, previous)) = self.previous_mode {
            // The process borrows stderr from the shell. Never close it.
            unsafe { SetConsoleMode(handle, previous) };
        }
    }
}
