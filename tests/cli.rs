use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct TempConfig {
    dir: PathBuf,
    file: PathBuf,
}

impl TempConfig {
    fn new(contents: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "rterm-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("config.toml");
        fs::write(&file, contents).expect("write temp config");
        Self { dir, file }
    }

    fn file(&self) -> &Path {
        &self.file
    }
}

impl Drop for TempConfig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn rterm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rterm"))
        .args(args)
        .env_remove("RTERM_CONFIG")
        .output()
        .expect("run rterm")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn help_prints_usage_and_succeeds() {
    let output = rterm(&["--help"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage: rterm"), "{stdout}");
    assert!(stdout.contains("--profile NAME"), "{stdout}");
    assert!(stdout.contains("--target TARGET"), "{stdout}");
    assert!(stdout.contains("--restore"), "{stdout}");
    assert!(stdout.contains("--no-restore"), "{stdout}");
    assert!(stdout.contains("-e PROGRAM [ARG...]"), "{stdout}");
}

#[test]
fn command_line_errors_exit_two() {
    for args in [
        &["--unknown"][..],
        &["--working-directory", "/tmp", "/tmp"][..],
        &["-e"][..],
    ] {
        let output = rterm(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(!stderr(&output).is_empty(), "{args:?}");
    }
}

#[test]
fn conflicting_restore_options_are_reported() {
    let output = rterm(&["--restore", "--no-restore"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--restore"), "{}", stderr(&output));
}

#[test]
fn unsupported_target_is_reported() {
    let output = rterm(&["--target", "future:host"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("not supported"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn unknown_profile_is_reported() {
    let config = TempConfig::new("version = 1\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rterm"))
        .env("RTERM_CONFIG", config.file())
        .args(["--profile", "ghost"])
        .output()
        .expect("run rterm");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("unknown profile"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn missing_profile_binary_is_reported() {
    let config =
        TempConfig::new("version = 1\n[profiles.broken]\nprogram = \"/rterm-no-such-program\"\n");
    let output = Command::new(env!("CARGO_BIN_EXE_rterm"))
        .env("RTERM_CONFIG", config.file())
        .args(["--profile", "broken"])
        .output()
        .expect("run rterm");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("program not found or not executable"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn profile_directory_errors_are_reported() {
    let config = TempConfig::new(
        "version = 1\n[profiles.work]\nprogram = \"/bin/sh\"\ncwd = \"/rterm-no-such-directory\"\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_rterm"))
        .env("RTERM_CONFIG", config.file())
        .args(["--profile", "work"])
        .output()
        .expect("run rterm");
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("invalid directory"),
        "{}",
        stderr(&output)
    );
}
