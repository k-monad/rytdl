#![cfg(windows)]

use std::process::{Command, Output};

const YOUTUBE: &str = "https://youtu.be/abcDEF_12-3";
const DIRECT: &str = "https://media.example/video.mp4";

fn run(args: &[&str]) -> Output {
    let directory = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rytdl"))
        .current_dir(directory.path())
        .args(args)
        .output()
        .unwrap();
    assert!(
        directory.path().read_dir().unwrap().next().is_none(),
        "{args:?}"
    );
    output
}

#[test]
fn help_and_version_go_to_stdout_without_a_url() {
    for (flag, expected) in [
        ("--help", "--list-resolutions"),
        ("--version", concat!("rytdl ", env!("CARGO_PKG_VERSION"))),
    ] {
        let output = run(&[flag]);
        assert_eq!(output.status.code(), Some(0), "{flag}: {output:?}");
        assert!(output.stderr.is_empty(), "{flag}: {output:?}");
        assert!(String::from_utf8(output.stdout).unwrap().contains(expected));
    }
}

fn usage_error(args: &[&str]) {
    let output = run(args);
    assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
    assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    assert!(!output.stderr.is_empty(), "{args:?}: {output:?}");
}

#[test]
fn requires_one_valid_url() {
    usage_error(&[]);
    usage_error(&["https://youtu.be/short"]);
    usage_error(&[DIRECT, YOUTUBE]);
}

#[test]
fn rejects_invalid_or_conflicting_resolutions() {
    usage_error(&[YOUTUBE, "--resolution", "0p"]);
    usage_error(&[YOUTUBE, "-r", "1080px"]);
    usage_error(&[YOUTUBE, "--list-resolutions", "-r", "720p"]);
    usage_error(&[DIRECT, "-r", "1080p"]);
}

#[test]
fn rejects_missing_output_directory_before_downloading() {
    usage_error(&[DIRECT, "--output", "missing folder"]);
}
