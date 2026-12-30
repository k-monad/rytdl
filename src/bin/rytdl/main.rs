#[cfg(windows)]
mod cli;
#[cfg(windows)]
mod progress;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    cli::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("{} requires Windows.", env!("CARGO_BIN_NAME"));
    std::process::ExitCode::FAILURE
}
