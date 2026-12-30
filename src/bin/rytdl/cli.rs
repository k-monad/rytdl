use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use clap::Parser;
use rytdl::{Download, Failure, Qualities, Source, State};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};

use crate::progress::Display;

#[derive(Parser)]
#[command(
    name = env!("CARGO_BIN_NAME"),
    version,
    about = "Save one YouTube video, Short or direct HTTPS video file.",
    after_help = "Prints the saved path on success. Press Ctrl+C to cancel. Existing files are never overwritten."
)]
struct Args {
    /// YouTube link or direct HTTPS video URL
    url: String,

    /// Download this exact YouTube resolution, e.g. 1080p (default: best available)
    #[arg(short, long, value_name = "SIZE", value_parser = resolution)]
    resolution: Option<u32>,

    /// Save in an existing directory (default: current directory)
    #[arg(short, long, value_name = "DIRECTORY")]
    output: Option<PathBuf>,

    /// Print available YouTube resolutions without downloading
    #[arg(short, long, conflicts_with_all = ["resolution", "output"])]
    list_resolutions: bool,

    /// Hide progress while keeping results and errors
    #[arg(short, long, visible_alias = "no-progress")]
    quiet: bool,
}

fn resolution(input: &str) -> Result<u32, &'static str> {
    let digits = input.strip_suffix(['p', 'P']).unwrap_or(input);
    if digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(size @ 1..) = digits.parse()
    {
        return Ok(size);
    }
    Err("expected a positive resolution such as 720p or 1080")
}

static INTERRUPTED: AtomicBool = AtomicBool::new(false);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

// Windows invokes this on a separate thread. Leave cleanup and reporting to
// the main loop and worker, which can close files before removing staging.
unsafe extern "system" fn interrupt(event: u32) -> i32 {
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        INTERRUPTED.store(true, Ordering::Relaxed);
        return 1;
    }
    0
}

struct Error(u8, String);

impl Error {
    fn usage(message: &str) -> Self {
        Self(2, message.to_owned())
    }

    fn cancelled() -> Self {
        Self(130, "Cancelled.".into())
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self(1, error.to_string())
    }
}

impl From<Failure> for Error {
    fn from(error: Failure) -> Self {
        let code = match error {
            Failure::ResolutionUnavailable(_) => 3,
            Failure::AlreadyExists => 4,
            Failure::Other(_) => 1,
        };
        Self(code, error.to_string())
    }
}

fn list(source: Source) -> Result<(), Error> {
    let qualities = Qualities::start(source)?;
    loop {
        if INTERRUPTED.load(Ordering::Relaxed) {
            // Dropping the lookup cancels it. It never creates output files.
            return Err(Error::cancelled());
        }
        if let Some(result) = qualities.result() {
            let mut stdout = io::stdout().lock();
            for size in result.map_err(|message| Error(1, message))? {
                writeln!(stdout, "{size}p")?;
            }
            return Ok(());
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn download(source: Source, args: &Args) -> Result<PathBuf, Error> {
    let folder = std::path::absolute(args.output.as_deref().unwrap_or_else(|| Path::new(".")))?;
    if !folder.is_dir() {
        return Err(Error::usage("Choose an existing directory for --output."));
    }
    let task = Download::start(source, folder.clone(), args.resolution)?;
    let display = Display::new(args.quiet);
    loop {
        let cancelling = INTERRUPTED.load(Ordering::Relaxed);
        if cancelling {
            task.cancel();
        }
        match task.state() {
            // Wait for the worker's final state even on Ctrl+C. A completed
            // publish wins if the interrupt arrived just after the move.
            State::Saved(path) => {
                // Preserve the user's absolute directory instead of printing
                // the internal Windows canonical path with a verbatim prefix.
                return Ok(folder.join(path.file_name().unwrap()));
            }
            State::Failed(error) => return Err(error.into()),
            State::Cancelled => return Err(Error::cancelled()),
            _ if cancelling => display.status("Cancelling..."),
            State::Connecting => display.status("Opening video link..."),
            State::Downloading(progress) => display.downloading(progress),
            State::Combining => display.status("Combining video and audio..."),
            State::Finishing => display.status("Saving video..."),
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn execute(args: Args) -> Result<(), Error> {
    let source = Source::parse(&args.url).map_err(Error::usage)?;
    if matches!(source, Source::File(_)) && (args.resolution.is_some() || args.list_resolutions) {
        return Err(Error::usage("Direct links use the original file quality."));
    }
    // SAFETY: the callback uses only a process-lifetime atomic flag and has
    // the Windows handler ABI. This command handles exactly one operation.
    if unsafe { SetConsoleCtrlHandler(Some(interrupt), 1) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    if args.list_resolutions {
        return list(source);
    }
    let path = download(source, &args)?;
    writeln!(io::stdout().lock(), "{}", path.display())?;
    Ok(())
}

pub fn run() -> ExitCode {
    match execute(Args::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error(code, message)) => {
            eprintln!("{}: {message}", env!("CARGO_BIN_NAME"));
            ExitCode::from(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_positive_pixel_heights() {
        for value in ["1080", "1080p", "1080P"] {
            assert_eq!(resolution(value), Ok(1080));
        }
        for value in ["", "0", "p", "4K", "720pp", "7.2", "-1", "+1", "4294967296"] {
            assert!(resolution(value).is_err(), "{value}");
        }
    }

    #[test]
    fn errors_have_distinct_exit_codes() {
        assert_eq!(Error::from(Failure::Other("network".into())).0, 1);
        assert_eq!(Error::usage("test").0, 2);
        assert_eq!(Error::from(Failure::ResolutionUnavailable(240)).0, 3);
        assert_eq!(Error::from(Failure::AlreadyExists).0, 4);
        assert_eq!(Error::cancelled().0, 130);
    }
}
