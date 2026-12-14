//! Structured launch targets and background target discovery.
//!
//! A target describes where the payload command runs. The local host is
//! the default. Container and SSH layers can be nested from outside to
//! inside. For example, `ssh:host/podman:web` runs a Podman container on
//! the remote host through the user's SSH client.
//!
//! Discovery and verification never run on the GPUI thread. The caller
//! owns the resulting snapshot. A discovered name is only a candidate:
//! the target is verified later with a bounded probe that uses the same
//! client and target chain as the interactive launch.

use super::LaunchError;
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime},
};

/// The name of the local launch target.
pub const LOCAL_TARGET: &str = "local";

const MAX_TARGET_LEN: usize = 1024;
const MAX_CONTAINER_NAME_LEN: usize = 128;
const MAX_SSH_DESTINATION_LEN: usize = 512;
const MAX_DISCOVERY_OUTPUT: usize = 1024 * 1024;

/// The container client used by one target layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContainerKind {
    /// Podman containers.
    Podman,
    /// Fedora Toolbox containers.
    Toolbox,
    /// Distrobox containers.
    Distrobox,
}

impl ContainerKind {
    /// Returns the client program name.
    pub fn program(self) -> &'static str {
        match self {
            Self::Podman => "podman",
            Self::Toolbox => "toolbox",
            Self::Distrobox => "distrobox",
        }
    }

    /// Returns the display name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Podman => "Podman",
            Self::Toolbox => "Toolbox",
            Self::Distrobox => "Distrobox",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "podman" => Some(Self::Podman),
            "toolbox" => Some(Self::Toolbox),
            "distrobox" => Some(Self::Distrobox),
            _ => None,
        }
    }
}

/// One layer of a launch target.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TargetLayer {
    /// A named container managed by one local container client.
    Container {
        /// The client that owns the container.
        kind: ContainerKind,
        /// The container name.
        name: String,
    },
    /// A destination handled by the user's SSH client.
    Ssh {
        /// The SSH destination, such as `host` or `user@host`.
        destination: String,
    },
}

impl TargetLayer {
    fn parse(text: &str) -> Result<Option<Self>, String> {
        let Some((prefix, value)) = text.split_once(':') else {
            return Ok(None);
        };
        if let Some(kind) = ContainerKind::from_name(prefix) {
            validate_container_name(value)?;
            return Ok(Some(Self::Container {
                kind,
                name: value.to_owned(),
            }));
        }
        if prefix == "ssh" {
            validate_ssh_destination(value)?;
            return Ok(Some(Self::Ssh {
                destination: value.to_owned(),
            }));
        }
        Ok(None)
    }

    fn label(&self) -> String {
        match self {
            Self::Container { kind, name } => format!("{} · {name}", kind.label()),
            Self::Ssh { destination } => format!("SSH · {destination}"),
        }
    }
}

/// Where a launched session runs.
///
/// `Chain` stores layers from the local launcher to the final target.
/// `Named` keeps an unknown target name so the resolver can report that
/// the target is unsupported.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum LaunchTarget {
    /// A process on this host, in a local PTY.
    #[default]
    Local,
    /// A chain of container and SSH layers.
    Chain(Vec<TargetLayer>),
    /// A destination that this version does not know.
    Named(String),
}

impl LaunchTarget {
    /// Returns the local target.
    pub fn local() -> Self {
        Self::Local
    }

    /// Builds an unknown named target.
    pub fn named(name: impl Into<String>) -> Self {
        Self::Named(name.into())
    }

    /// Builds an SSH target.
    pub fn ssh(destination: impl Into<String>) -> Self {
        Self::Chain(vec![TargetLayer::Ssh {
            destination: destination.into(),
        }])
    }

    /// Returns the canonical target name.
    pub fn name(&self) -> String {
        match self {
            Self::Local => LOCAL_TARGET.to_owned(),
            Self::Chain(layers) => {
                let mut name = String::new();
                for layer in layers {
                    if !name.is_empty() {
                        name.push('/');
                    }
                    match layer {
                        TargetLayer::Container {
                            kind,
                            name: container,
                        } => {
                            name.push_str(kind.program());
                            name.push(':');
                            name.push_str(container);
                        }
                        TargetLayer::Ssh { destination } => {
                            name.push_str("ssh:");
                            name.push_str(destination);
                        }
                    }
                }
                name
            }
            Self::Named(name) => name.clone(),
        }
    }

    /// Returns true for the local target.
    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    /// Returns the target layers from outside to inside.
    pub fn layers(&self) -> &[TargetLayer] {
        match self {
            Self::Chain(layers) => layers,
            _ => &[],
        }
    }

    /// Returns a short identity for status text and accessible labels.
    pub fn label(&self) -> String {
        match self {
            Self::Local => "Local".to_owned(),
            Self::Chain(layers) => layers
                .iter()
                .map(TargetLayer::label)
                .collect::<Vec<_>>()
                .join(" → "),
            Self::Named(name) => name.clone(),
        }
    }

    /// Parses `local`, a supported target chain or an unknown name.
    ///
    /// Supported chains use `/` between layers. Each layer is one of
    /// `podman:NAME`, `toolbox:NAME`, `distrobox:NAME` or `ssh:DEST`.
    pub fn from_name(name: &str) -> Result<Self, LaunchError> {
        validate_target_name(name).map_err(|message| LaunchError::Invalid {
            field: "target".to_owned(),
            message,
        })?;
        if name == LOCAL_TARGET {
            return Ok(Self::Local);
        }
        let parts = name.split('/').collect::<Vec<_>>();
        let mut layers = Vec::with_capacity(parts.len());
        for (index, part) in parts.iter().enumerate() {
            match TargetLayer::parse(part).map_err(|message| LaunchError::Invalid {
                field: "target".to_owned(),
                message,
            })? {
                Some(layer) => layers.push(layer),
                None if index == 0 => return Ok(Self::Named(name.to_owned())),
                None => {
                    return Err(LaunchError::Invalid {
                        field: "target".to_owned(),
                        message: "a target chain contains an unknown layer".to_owned(),
                    });
                }
            }
        }
        if layers.is_empty() {
            return Ok(Self::Named(name.to_owned()));
        }
        Ok(Self::Chain(layers))
    }

    pub(crate) fn validate(&self) -> Result<(), LaunchError> {
        match self {
            Self::Local => Ok(()),
            Self::Named(name) => {
                validate_target_name(name).map_err(|message| LaunchError::Invalid {
                    field: "target".to_owned(),
                    message,
                })
            }
            Self::Chain(layers) => {
                if layers.is_empty() {
                    return Err(LaunchError::Invalid {
                        field: "target".to_owned(),
                        message: "target chain is empty".to_owned(),
                    });
                }
                for layer in layers {
                    match layer {
                        TargetLayer::Container { name, .. } => {
                            validate_container_name(name).map_err(|message| {
                                LaunchError::Invalid {
                                    field: "target".to_owned(),
                                    message,
                                }
                            })?;
                        }
                        TargetLayer::Ssh { destination } => {
                            validate_ssh_destination(destination).map_err(|message| {
                                LaunchError::Invalid {
                                    field: "target".to_owned(),
                                    message,
                                }
                            })?;
                        }
                    }
                }
                Ok(())
            }
        }
    }
}

impl std::fmt::Display for LaunchTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Chain(layers) => {
                for (index, layer) in layers.iter().enumerate() {
                    if index > 0 {
                        f.write_str("/")?;
                    }
                    match layer {
                        TargetLayer::Container { kind, name } => {
                            write!(f, "{}:{name}", kind.program())?;
                        }
                        TargetLayer::Ssh { destination } => write!(f, "ssh:{destination}")?,
                    }
                }
                Ok(())
            }
            _ => f.write_str(&self.name()),
        }
    }
}

fn validate_target_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("target name is empty".to_owned());
    }
    if name.len() > MAX_TARGET_LEN {
        return Err(format!("target name is longer than {MAX_TARGET_LEN} bytes"));
    }
    if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("target name contains control or whitespace characters".to_owned());
    }
    Ok(())
}

fn validate_container_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("container name is empty".to_owned());
    }
    if name.len() > MAX_CONTAINER_NAME_LEN {
        return Err(format!(
            "container name is longer than {MAX_CONTAINER_NAME_LEN} bytes"
        ));
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid || name.starts_with('-') {
        return Err("container name must use ASCII letters, digits, '.', '_' or '-'".to_owned());
    }
    Ok(())
}

fn validate_ssh_destination(destination: &str) -> Result<(), String> {
    if destination.is_empty() {
        return Err("SSH destination is empty".to_owned());
    }
    if destination.len() > MAX_SSH_DESTINATION_LEN {
        return Err(format!(
            "SSH destination is longer than {MAX_SSH_DESTINATION_LEN} bytes"
        ));
    }
    if destination.starts_with('-') {
        return Err("SSH destination cannot start with '-'".to_owned());
    }
    if destination
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '/')
    {
        return Err("SSH destination contains an invalid character".to_owned());
    }
    Ok(())
}

/// The command payload that runs at the innermost target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TargetPayload {
    /// The target-side program. `None` selects the target's login shell.
    pub program: Option<std::ffi::OsString>,
    /// Literal target-side arguments.
    pub args: Vec<std::ffi::OsString>,
}

/// A concrete local command that enters a target chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BuiltCommand {
    pub program: std::ffi::OsString,
    pub args: Vec<std::ffi::OsString>,
}

/// Builds the local client command for a target chain.
///
/// The innermost layer receives the payload. An SSH layer passes one
/// shell-quoted command to the remote shell. This keeps literal argument
/// boundaries without invoking a local shell.
pub(crate) fn build_target_command(
    layers: &[TargetLayer],
    payload: &TargetPayload,
    interactive: bool,
) -> Result<BuiltCommand, LaunchError> {
    let mut current = payload.program.as_ref().map(|program| BuiltCommand {
        program: program.clone(),
        args: payload.args.clone(),
    });
    for layer in layers.iter().rev() {
        current = Some(match layer {
            TargetLayer::Container { kind, name } => {
                let payload = current.unwrap_or_else(|| BuiltCommand {
                    program: "/bin/sh".into(),
                    args: Vec::new(),
                });
                let mut args = Vec::new();
                match kind {
                    ContainerKind::Podman => {
                        args.push("exec".into());
                        if interactive {
                            args.push("-i".into());
                            args.push("-t".into());
                        }
                    }
                    ContainerKind::Toolbox => {
                        args.push("run".into());
                    }
                    ContainerKind::Distrobox => {
                        args.push("enter".into());
                        args.push("--name".into());
                        args.push(name.clone().into());
                    }
                }
                if kind != &ContainerKind::Distrobox {
                    args.push(name.clone().into());
                }
                if kind != &ContainerKind::Toolbox {
                    args.push("--".into());
                }
                args.push(payload.program);
                args.extend(payload.args);
                BuiltCommand {
                    program: kind.program().into(),
                    args,
                }
            }
            TargetLayer::Ssh { destination } => {
                let mut args = Vec::new();
                if interactive {
                    args.push("-t".into());
                } else {
                    args.push("-o".into());
                    args.push("BatchMode=yes".into());
                }
                args.push(destination.clone().into());
                if let Some(command) = current {
                    args.push(shell_quote_command(&command));
                }
                BuiltCommand {
                    program: "ssh".into(),
                    args,
                }
            }
        });
    }
    current.ok_or_else(|| LaunchError::Invalid {
        field: "target".to_owned(),
        message: "target chain is empty".to_owned(),
    })
}

fn shell_quote_command(command: &BuiltCommand) -> std::ffi::OsString {
    let mut words = Vec::with_capacity(command.args.len() + 1);
    words.push(shell_quote(&command.program));
    words.extend(command.args.iter().map(|arg| shell_quote(arg)));
    join_shell_words(&words)
}

#[cfg(unix)]
fn shell_quote(value: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut quoted = vec![b'\''];
    for byte in value.as_bytes() {
        if *byte == b'\'' {
            quoted.extend(b"'\"'\"'");
        } else {
            quoted.push(*byte);
        }
    }
    quoted.push(b'\'');
    std::ffi::OsString::from_vec(quoted)
}

#[cfg(not(unix))]
fn shell_quote(value: &std::ffi::OsStr) -> std::ffi::OsString {
    let text = value.to_string_lossy();
    format!("'{}'", text.replace('\'', "'\"'\"'")).into()
}

#[cfg(unix)]
fn join_shell_words(words: &[std::ffi::OsString]) -> std::ffi::OsString {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    let mut joined = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            joined.push(b' ');
        }
        joined.extend(word.as_bytes());
    }
    std::ffi::OsString::from_vec(joined)
}

#[cfg(not(unix))]
fn join_shell_words(words: &[std::ffi::OsString]) -> std::ffi::OsString {
    words
        .iter()
        .map(|word| word.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
        .into()
}

/// Whether a target has a verified live session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetEvidence {
    /// The destination is configured, but no live probe succeeded.
    Configured,
    /// A bounded probe reached the complete target chain.
    Verified {
        /// The effective UID of the local launcher, when it is known.
        local_uid: Option<u32>,
    },
    /// The session ended and the old evidence is no longer live.
    Disconnected,
}

/// Why a target probe did not verify the chain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetFailure {
    /// The local client program was not found.
    MissingTool,
    /// The probe exceeded its time limit.
    TimedOut,
    /// The client returned a failure status.
    Failed,
    /// The probe could not start.
    Io,
}

/// The result of one bounded target probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetVerification {
    /// The complete chain answered successfully.
    Verified,
    /// The chain could not be verified.
    Failed(TargetFailure),
}

/// Returns the effective UID of this process.
pub(crate) fn effective_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` has no preconditions and cannot fail.
        let uid = unsafe { libc::geteuid() };
        Some(uid)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Verifies a target chain with a harmless command.
///
/// The probe uses the same clients and layer order as the interactive
/// launch. SSH keeps the user's normal host verification rules. The
/// probe uses `BatchMode=yes` so it cannot wait for a password.
pub(crate) fn verify_target(
    layers: &[TargetLayer],
    timeout: Duration,
    path_search: Option<&std::ffi::OsStr>,
    cwd: &Path,
) -> TargetVerification {
    let Some(last) = layers.last() else {
        return TargetVerification::Verified;
    };
    let program = match last {
        TargetLayer::Ssh { .. } => "true",
        TargetLayer::Container { .. } => "/bin/true",
    };
    let payload = TargetPayload {
        program: Some(program.into()),
        args: Vec::new(),
    };
    let Ok(command) = build_target_command(layers, &payload, false) else {
        return TargetVerification::Failed(TargetFailure::Failed);
    };
    let Some(program_path) = locate_program(&command.program, path_search, cwd) else {
        return TargetVerification::Failed(TargetFailure::MissingTool);
    };
    match run_command(&program_path, &command.args, timeout, false) {
        CommandResult::Completed { status, .. } if status.success() => TargetVerification::Verified,
        CommandResult::Completed { .. } => TargetVerification::Failed(TargetFailure::Failed),
        CommandResult::TimedOut => TargetVerification::Failed(TargetFailure::TimedOut),
        CommandResult::Missing => TargetVerification::Failed(TargetFailure::MissingTool),
        CommandResult::TooLarge => TargetVerification::Failed(TargetFailure::Failed),
        CommandResult::Io => TargetVerification::Failed(TargetFailure::Io),
    }
}

/// The state of one optional discovery tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiscoveryStatus {
    /// The tool is not installed or not on `PATH`.
    Missing,
    /// The tool did not finish before the time limit.
    TimedOut,
    /// The tool returned an error or produced invalid output.
    Failed,
}

impl DiscoveryStatus {
    /// Returns the display name for this state.
    pub fn label(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::TimedOut => "timed out",
            Self::Failed => "failed",
        }
    }
}

/// A discovery problem for one optional tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveryIssue {
    /// The tool that failed.
    pub kind: ContainerKind,
    /// The failure state.
    pub status: DiscoveryStatus,
}

/// A container found by the background discovery worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredContainer {
    /// The client that owns the container.
    pub kind: ContainerKind,
    /// The container name.
    pub name: String,
}

impl DiscoveredContainer {
    /// Returns the target that opens this container.
    pub fn target(&self) -> LaunchTarget {
        LaunchTarget::Chain(vec![TargetLayer::Container {
            kind: self.kind,
            name: self.name.clone(),
        }])
    }
}

/// One point-in-time discovery snapshot.
///
/// The snapshot is not live session evidence. A target becomes verified
/// only after its own bounded probe succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetInventory {
    /// When this snapshot was taken.
    pub observed_at: SystemTime,
    /// Containers found by the optional tools.
    pub containers: Vec<DiscoveredContainer>,
    /// Tools that were missing, timed out or failed.
    pub issues: Vec<DiscoveryIssue>,
}

impl Default for TargetInventory {
    fn default() -> Self {
        Self {
            observed_at: SystemTime::UNIX_EPOCH,
            containers: Vec::new(),
            issues: Vec::new(),
        }
    }
}

/// Starts one background target discovery worker.
///
/// The worker reads no terminal state and sends one immutable snapshot.
pub fn start_discovery() -> io::Result<async_channel::Receiver<TargetInventory>> {
    let (sender, receiver) = async_channel::bounded(1);
    thread::Builder::new()
        .name("rterm-target-discovery".into())
        .spawn(move || {
            let inventory = discover();
            let _ = sender.send_blocking(inventory);
        })?;
    Ok(receiver)
}

#[derive(Clone, Debug)]
struct DiscoveryEnvironment {
    path: Option<std::ffi::OsString>,
    timeout: Duration,
}

fn discover() -> TargetInventory {
    discover_with(&DiscoveryEnvironment {
        path: env::var_os("PATH"),
        timeout: Duration::from_secs(2),
    })
}

fn discover_with(environment: &DiscoveryEnvironment) -> TargetInventory {
    let (podman, toolbox, distrobox) = thread::scope(|scope| {
        let podman = scope.spawn(|| discover_podman(environment));
        let toolbox = scope.spawn(|| discover_toolbox(environment));
        let distrobox = scope.spawn(|| discover_distrobox(environment));
        (
            podman.join().unwrap_or(Err(DiscoveryStatus::Failed)),
            toolbox.join().unwrap_or(Err(DiscoveryStatus::Failed)),
            distrobox.join().unwrap_or(Err(DiscoveryStatus::Failed)),
        )
    });
    let mut containers = Vec::new();
    let mut issues = Vec::new();
    for (kind, result) in [
        (ContainerKind::Podman, podman),
        (ContainerKind::Toolbox, toolbox),
        (ContainerKind::Distrobox, distrobox),
    ] {
        match result {
            Ok(names) => containers.extend(
                names
                    .into_iter()
                    .map(|name| DiscoveredContainer { kind, name }),
            ),
            Err(status) => issues.push(DiscoveryIssue { kind, status }),
        }
    }
    containers.sort_by(|left, right| {
        (left.kind, left.name.as_str()).cmp(&(right.kind, right.name.as_str()))
    });
    containers.dedup_by(|left, right| left.kind == right.kind && left.name == right.name);
    TargetInventory {
        observed_at: SystemTime::now(),
        containers,
        issues,
    }
}

fn discovery_program(environment: &DiscoveryEnvironment, name: &str) -> Option<PathBuf> {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    locate_program(
        std::ffi::OsStr::new(name),
        environment.path.as_deref(),
        &cwd,
    )
}

fn discover_podman(environment: &DiscoveryEnvironment) -> Result<Vec<String>, DiscoveryStatus> {
    let Some(program) = discovery_program(environment, "podman") else {
        return Err(DiscoveryStatus::Missing);
    };
    let args = ["ps", "--format", "{{.Names}}"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    match run_command(&program, &args, environment.timeout, true) {
        CommandResult::Completed { status, stdout, .. } if status.success() => {
            Ok(parse_lines(&stdout))
        }
        CommandResult::Completed { .. } => Err(DiscoveryStatus::Failed),
        CommandResult::TimedOut => Err(DiscoveryStatus::TimedOut),
        CommandResult::Missing => Err(DiscoveryStatus::Missing),
        CommandResult::TooLarge => Err(DiscoveryStatus::Failed),
        CommandResult::Io => Err(DiscoveryStatus::Failed),
    }
}

fn discover_toolbox(environment: &DiscoveryEnvironment) -> Result<Vec<String>, DiscoveryStatus> {
    let Some(program) = discovery_program(environment, "toolbox") else {
        return Err(DiscoveryStatus::Missing);
    };
    let args = ["list"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    match run_command(&program, &args, environment.timeout, true) {
        CommandResult::Completed { status, stdout, .. } if status.success() => {
            Ok(parse_toolbox_names(&stdout))
        }
        CommandResult::Completed { .. } => Err(DiscoveryStatus::Failed),
        CommandResult::TimedOut => Err(DiscoveryStatus::TimedOut),
        CommandResult::Missing => Err(DiscoveryStatus::Missing),
        CommandResult::TooLarge => Err(DiscoveryStatus::Failed),
        CommandResult::Io => Err(DiscoveryStatus::Failed),
    }
}

fn discover_distrobox(environment: &DiscoveryEnvironment) -> Result<Vec<String>, DiscoveryStatus> {
    let Some(program) = discovery_program(environment, "distrobox") else {
        return Err(DiscoveryStatus::Missing);
    };
    let args = ["list", "--no-color"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    match run_command(&program, &args, environment.timeout, true) {
        CommandResult::Completed { status, stdout, .. } if status.success() => {
            Ok(parse_distrobox_names(&stdout))
        }
        CommandResult::Completed { .. } => Err(DiscoveryStatus::Failed),
        CommandResult::TimedOut => Err(DiscoveryStatus::TimedOut),
        CommandResult::Missing => Err(DiscoveryStatus::Missing),
        CommandResult::TooLarge => Err(DiscoveryStatus::Failed),
        CommandResult::Io => Err(DiscoveryStatus::Failed),
    }
}

fn parse_lines(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| validate_container_name(line).is_ok())
        .map(str::to_owned)
        .collect()
}

fn parse_toolbox_names(output: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(output);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let header = lines.iter().enumerate().find_map(|(line_index, line)| {
        table_columns(line)
            .iter()
            .position(|column| column.eq_ignore_ascii_case("NAME"))
            .map(|column_index| (line_index, column_index))
    });
    let mut names = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        if header.is_some_and(|(header_index, _)| header_index == line_index) {
            continue;
        }
        let columns = table_columns(line);
        let candidate = if let Some((_, column_index)) = header {
            columns.get(column_index).copied()
        } else if columns.len() >= 2 {
            columns.get(1).copied()
        } else {
            columns.first().copied()
        };
        if let Some(candidate) = candidate
            && validate_container_name(candidate).is_ok()
        {
            names.push((*candidate).to_owned());
        }
    }
    names
}

fn table_columns(line: &str) -> Vec<&str> {
    if line.contains('|') {
        line.split('|').map(str::trim).collect()
    } else {
        line.split_whitespace().collect()
    }
}

fn parse_distrobox_names(output: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(output);
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let header = lines.iter().enumerate().find_map(|(line_index, line)| {
        line.split('|')
            .map(str::trim)
            .position(|column| column.eq_ignore_ascii_case("NAME"))
            .map(|column_index| (line_index, column_index))
    });
    let mut names = Vec::new();
    for (line_index, line) in lines.iter().enumerate() {
        if header.is_some_and(|(header_index, _)| header_index == line_index) {
            continue;
        }
        let columns = line.split('|').map(str::trim).collect::<Vec<_>>();
        let candidate = if let Some((_, column_index)) = header {
            columns.get(column_index).copied()
        } else if columns.len() >= 2 {
            columns.get(1).copied()
        } else {
            columns.first().copied()
        };
        if let Some(candidate) = candidate
            && validate_container_name(candidate).is_ok()
        {
            names.push(candidate.to_owned());
        }
    }
    names
}

enum CommandResult {
    Completed {
        status: std::process::ExitStatus,
        stdout: Vec<u8>,
    },
    Missing,
    TimedOut,
    TooLarge,
    Io,
}

fn run_command(
    program: &Path,
    args: &[std::ffi::OsString],
    timeout: Duration,
    capture: bool,
) -> CommandResult {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(if capture {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stderr(Stdio::null());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return CommandResult::Missing,
        Err(_) => return CommandResult::Io,
    };
    let (reader, receiver) = if capture {
        let (sender, receiver) = mpsc::channel();
        let reader = child.stdout.take().map(|pipe| {
            thread::spawn(move || {
                let mut output = Vec::new();
                let mut limited = pipe.take((MAX_DISCOVERY_OUTPUT + 1) as u64);
                let _ = limited.read_to_end(&mut output);
                let _ = sender.send(output);
            })
        });
        (reader, Some(receiver))
    } else {
        (None, None)
    };
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return CommandResult::Io;
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            // Do not wait for a reader held by a surviving grandchild.
            return CommandResult::TimedOut;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let Some(status) = status else {
        return CommandResult::Io;
    };
    let stdout = match receiver {
        Some(receiver) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match receiver.recv_timeout(remaining) {
                Ok(stdout) => stdout,
                Err(mpsc::RecvTimeoutError::Timeout) => return CommandResult::TimedOut,
                Err(mpsc::RecvTimeoutError::Disconnected) => return CommandResult::Io,
            }
        }
        None => Vec::new(),
    };
    drop(reader);
    if stdout.len() > MAX_DISCOVERY_OUTPUT {
        return CommandResult::TooLarge;
    }
    CommandResult::Completed { status, stdout }
}

fn locate_program(
    program: &std::ffi::OsStr,
    path_search: Option<&std::ffi::OsStr>,
    cwd: &Path,
) -> Option<PathBuf> {
    if program.to_string_lossy().as_bytes().contains(&b'/') {
        let path = Path::new(program);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        return is_executable(&candidate).then_some(candidate);
    }
    let search = path_search
        .map(std::ffi::OsString::from)
        .or_else(|| env::var_os("PATH"))
        .unwrap_or_else(|| std::ffi::OsString::from("/bin:/usr/bin"));
    for entry in split_search_path(&search) {
        let candidate = if entry.as_os_str().is_empty() {
            cwd.join(program)
        } else if entry.is_absolute() {
            entry.join(program)
        } else {
            cwd.join(entry).join(program)
        };
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(unix)]
fn split_search_path(search: &std::ffi::OsStr) -> Vec<PathBuf> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    search
        .as_bytes()
        .split(|byte| *byte == b':')
        .map(|part| PathBuf::from(std::ffi::OsString::from_vec(part.to_vec())))
        .collect()
}

#[cfg(not(unix))]
fn split_search_path(search: &std::ffi::OsStr) -> Vec<PathBuf> {
    search
        .to_string_lossy()
        .split(':')
        .map(PathBuf::from)
        .collect()
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = env::temp_dir().join(format!(
                "rterm-target-test-{}-{counter}-{label}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn executable(&self, name: &str, body: &str) -> PathBuf {
            let path = self.0.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn target_names_parse_local_known_and_unknown_values() {
        assert_eq!(
            LaunchTarget::from_name("local").unwrap(),
            LaunchTarget::Local
        );
        assert_eq!(
            LaunchTarget::from_name("ssh:host").unwrap(),
            LaunchTarget::Chain(vec![TargetLayer::Ssh {
                destination: "host".into()
            }])
        );
        assert_eq!(
            LaunchTarget::from_name("podman:web").unwrap(),
            LaunchTarget::Chain(vec![TargetLayer::Container {
                kind: ContainerKind::Podman,
                name: "web".into()
            }])
        );
        assert_eq!(
            LaunchTarget::from_name("future:thing").unwrap(),
            LaunchTarget::Named("future:thing".into())
        );
        assert!(LaunchTarget::from_name("ssh:").is_err());
        assert!(LaunchTarget::from_name("ssh:host/bad:layer").is_err());
        assert!(LaunchTarget::from_name("podman:bad name").is_err());
    }

    #[test]
    fn nested_targets_build_from_the_inside_out() {
        let target = LaunchTarget::from_name("ssh:host/podman:web").unwrap();
        let payload = TargetPayload {
            program: Some("/bin/bash".into()),
            args: vec!["-l".into(), "two words".into()],
        };
        let command = build_target_command(target.layers(), &payload, true).unwrap();
        assert_eq!(command.program, "ssh");
        assert_eq!(command.args[0], "-t");
        assert_eq!(command.args[1], "host");
        let remote = command.args[2].to_string_lossy();
        assert!(remote.starts_with("'podman' 'exec'"), "{remote}");
        assert!(remote.contains("'exec' '-i' '-t'"), "{remote}");
        assert!(
            remote.contains("'web' '--' '/bin/bash' '-l' 'two words'"),
            "{remote}"
        );
    }

    #[test]
    fn container_clients_receive_the_payload_without_changing_the_chain() {
        let payload = TargetPayload {
            program: Some("/bin/sh".into()),
            args: vec!["-l".into()],
        };
        let podman = build_target_command(
            &[TargetLayer::Container {
                kind: ContainerKind::Podman,
                name: "web".into(),
            }],
            &payload,
            true,
        )
        .unwrap();
        assert_eq!(podman.program, "podman");
        assert_eq!(
            podman.args,
            ["exec", "-i", "-t", "web", "--", "/bin/sh", "-l"]
        );

        let toolbox = build_target_command(
            &[TargetLayer::Container {
                kind: ContainerKind::Toolbox,
                name: "web".into(),
            }],
            &payload,
            true,
        )
        .unwrap();
        assert_eq!(toolbox.program, "toolbox");
        assert_eq!(toolbox.args, ["run", "web", "/bin/sh", "-l"]);

        let distrobox = build_target_command(
            &[TargetLayer::Container {
                kind: ContainerKind::Distrobox,
                name: "web".into(),
            }],
            &payload,
            true,
        )
        .unwrap();
        assert_eq!(distrobox.program, "distrobox");
        assert_eq!(
            distrobox.args,
            ["enter", "--name", "web", "--", "/bin/sh", "-l"]
        );
    }

    #[test]
    fn ssh_quotes_arguments_without_a_local_shell() {
        let command = BuiltCommand {
            program: "/bin/sh".into(),
            args: vec!["a'b".into(), "two words".into()],
        };
        assert_eq!(
            shell_quote_command(&command).to_string_lossy(),
            "'/bin/sh' 'a'\"'\"'b' 'two words'"
        );
    }

    #[test]
    fn discovery_reads_each_optional_tool_off_thread() {
        let dir = TestDir::new("discovery");
        dir.executable("podman", "#!/bin/sh\nprintf 'web\\ndb\\n'\n");
        dir.executable(
            "toolbox",
            "#!/bin/sh\nprintf 'ID NAME IMAGE STATUS\\n123456 toolbox-box image Running\\n'\n",
        );
        dir.executable(
            "distrobox",
            "#!/bin/sh\nprintf 'ID | NAME | STATUS | IMAGE\\n1 | fedora | Up | image\\n'\n",
        );
        let environment = DiscoveryEnvironment {
            path: Some(dir.path().as_os_str().to_owned()),
            timeout: Duration::from_secs(1),
        };
        let inventory = discover_with(&environment);
        assert!(inventory.issues.is_empty(), "{inventory:?}");
        assert_eq!(
            inventory
                .containers
                .iter()
                .map(|container| (container.kind, container.name.as_str()))
                .collect::<Vec<_>>(),
            [
                (ContainerKind::Podman, "db"),
                (ContainerKind::Podman, "web"),
                (ContainerKind::Toolbox, "toolbox-box"),
                (ContainerKind::Distrobox, "fedora"),
            ]
        );
    }

    #[test]
    fn discovery_reports_missing_tools_and_timeouts() {
        let dir = TestDir::new("discovery-failures");
        dir.executable("podman", "#!/bin/sh\nexec sleep 5\n");
        let environment = DiscoveryEnvironment {
            path: Some(dir.path().as_os_str().to_owned()),
            timeout: Duration::from_millis(50),
        };
        let inventory = discover_with(&environment);
        assert!(inventory.containers.is_empty());
        assert!(inventory.issues.iter().any(|issue| {
            issue.kind == ContainerKind::Podman && issue.status == DiscoveryStatus::TimedOut
        }));
        assert!(inventory.issues.iter().any(|issue| {
            issue.kind == ContainerKind::Toolbox && issue.status == DiscoveryStatus::Missing
        }));
    }

    #[test]
    fn a_descendant_cannot_hold_discovery_past_its_timeout() {
        let dir = TestDir::new("bounded-output");
        let program = dir.executable("producer", "#!/bin/sh\nsleep 2 &\nexit 0\n");
        let started = Instant::now();
        assert!(matches!(
            run_command(&program, &[], Duration::from_millis(50), true,),
            CommandResult::TimedOut
        ));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the output reader exceeded the command timeout"
        );
    }

    #[test]
    fn verification_uses_the_configured_client_and_chain() {
        let dir = TestDir::new("verify");
        let log = dir.path().join("args");
        dir.executable(
            "ssh",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
                log.display()
            ),
        );
        let target = LaunchTarget::from_name("ssh:host").unwrap();
        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_secs(1),
                Some(dir.path().as_os_str()),
                dir.path(),
            ),
            TargetVerification::Verified
        );
        let args = fs::read_to_string(log).unwrap();
        assert!(args.contains("BatchMode=yes\n"), "{args}");
        assert!(args.contains("host\n"), "{args}");
        assert!(args.contains("'true'\n"), "{args}");
        assert!(!args.contains("StrictHostKeyChecking"), "{args}");
    }

    #[test]
    fn verification_reports_missing_tools_failures_and_timeouts() {
        let dir = TestDir::new("verify-failures");
        let target = LaunchTarget::from_name("ssh:host").unwrap();
        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_secs(1),
                Some(dir.path().as_os_str()),
                dir.path(),
            ),
            TargetVerification::Failed(TargetFailure::MissingTool)
        );

        dir.executable("ssh", "#!/bin/sh\nexit 7\n");
        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_secs(1),
                Some(dir.path().as_os_str()),
                dir.path(),
            ),
            TargetVerification::Failed(TargetFailure::Failed)
        );

        dir.executable("ssh", "#!/bin/sh\nexec sleep 5\n");
        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_millis(50),
                Some(dir.path().as_os_str()),
                dir.path(),
            ),
            TargetVerification::Failed(TargetFailure::TimedOut)
        );
    }

    #[test]
    fn local_client_lookup_uses_empty_and_relative_path_entries() {
        let dir = TestDir::new("client-path");
        dir.executable("ssh", "#!/bin/sh\nexit 0\n");
        dir.executable("tools/ssh", "#!/bin/sh\nexit 0\n");
        let target = LaunchTarget::from_name("ssh:host").unwrap();

        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_secs(1),
                Some(std::ffi::OsStr::new("")),
                dir.path(),
            ),
            TargetVerification::Verified
        );
        assert_eq!(
            verify_target(
                target.layers(),
                Duration::from_secs(1),
                Some(std::ffi::OsStr::new("tools")),
                dir.path(),
            ),
            TargetVerification::Verified
        );
    }

    #[cfg(unix)]
    #[test]
    fn effective_uid_matches_the_current_process_identity() {
        let expected = unsafe { libc::geteuid() };
        assert_eq!(effective_uid(), Some(expected));
    }
}
