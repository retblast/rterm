//! Launch specifications for the CLI, profiles, tabs and splits.
//!
//! One [`LaunchSpec`] describes one pane launch. A profile is a named
//! spec stored in the `[profiles]` table of `config.toml`. That table
//! already survives settings saves. This module reads it. It never
//! writes it.
//!
//! ```text
//! [profiles.work]
//! shell = "/bin/bash"          # alias: program (program wins)
//! args = ["-l"]                # literal argument strings
//! cwd = "~/work"               # alias: working_directory (cwd wins)
//! font_family = "JetBrains Mono"
//! font_size = 16
//! palette = "light"            # dark | light | custom
//! accent = "#7a9e43"           # or an integer in 0..=16777215
//! target = "local"             # or podman:NAME, toolbox:NAME,
//!                               # distrobox:NAME, ssh:HOST
//!
//! [profiles.work.env]
//! EDITOR = "nvim"
//! ```
//!
//! Unknown profile keys stay in [`LaunchProfile::raw`]. A later
//! version can read them without a migration.
//!
//! Precedence, highest first:
//!
//! - Program and arguments: `-e` argv, then the profile, then
//!   `$SHELL`, then `/bin/sh`.
//! - Profile choice: `--profile`, then `default_profile` from
//!   settings, then no profile.
//! - Target: `--target`, then the profile `target`, then the local host.
//! - Working directory: a CLI directory, then the profile `cwd`,
//!   then an inherited live directory, then the process directory.
//! - Environment: profile values override the process environment
//!   per key. There is no `-e` style environment flag in this
//!   version. [`LaunchSpec::overlay_env`] merges extra values.
//!
//! The `-e` form consumes the rest of the argv literally. The
//! program is the first token. Every later token is one argument,
//! byte for byte. No token is split, joined or shell-quoted. Empty
//! arguments and leading dashes stay as they are.
//!
//! Environment values and argument values can hold secrets. This
//! module never prints them. Manual `Debug` output shows argument
//! counts and environment key names only. Error messages name
//! fields and keys. They do not echo values. Profiles are trusted
//! local configuration. Callers must still treat specs as sensitive
//! in memory.
//!
//! Targets can select a local process, a container client or an SSH
//! destination. Target chains use `/` between layers. For example,
//! `ssh:host/podman:web` runs a Podman container on `host` through the
//! user's SSH client. Unknown target names fail with
//! [`LaunchError::UnsupportedTarget`].
//!
//! This module does not spawn a process and does not depend on the
//! UI. [`ResolvedLaunch::command`] builds a direct
//! [`std::process::Command`] for the existing PTY spawn path.

use crate::settings::{FONT_SIZE_MAX, FONT_SIZE_MIN, LoadedSettings, PaletteChoice};
use target::build_target_command;
pub use target::{
    ContainerKind, DiscoveredContainer, DiscoveryIssue, DiscoveryStatus, LaunchTarget,
    TargetEvidence, TargetFailure, TargetInventory, TargetLayer, TargetPayload, TargetVerification,
    start_discovery,
};
pub(crate) use target::{effective_uid, verify_target};

mod target;
use std::{
    collections::BTreeMap,
    env,
    error::Error,
    ffi::{OsStr, OsString},
    fmt, fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The help text for the `rterm` command.
pub const USAGE: &str = "\
Usage: rterm [DIRECTORY]
       rterm [OPTIONS] [DIRECTORY]
       rterm -e PROGRAM [ARG...]

Options:
  -h, --help                  Show this help and exit
      --profile NAME          Use the [profiles.NAME] launch profile
      --target TARGET         Run in a local, container or SSH target
      --working-directory DIR Start in DIR (alias: --cwd)
      --restore               Restore the saved workspace layout
      --no-restore            Start a fresh workspace
      --toggle                Show or hide the quick terminal
  -e PROGRAM [ARG...]         Run PROGRAM with literal arguments;
                              all remaining tokens are arguments

A positional DIRECTORY and --working-directory are alternatives.
Use -- before a directory that starts with a dash. With -e, every
token after -e is literal, including --help and --.

Without launch options, rterm restores the saved workspace. --no-restore
starts fresh. --restore cannot be combined with a launch option.

--toggle asks for the quick terminal. The first request starts a process
that owns the quick terminal. Every later request shows the window when it
is hidden and hides it when it is visible. The session keeps running
while the window is hidden. --toggle cannot be combined with a launch
option, --restore or --no-restore.

Targets:
  local                      Run on this host (the default)
  podman:NAME                Run in a Podman container
  toolbox:NAME               Run in a Toolbox container
  distrobox:NAME             Run in a Distrobox container
  ssh:HOST                   Run through the user's SSH client
  ssh:HOST/podman:NAME       Run in a container on an SSH host
";

/// The shell used when no program is set and `$SHELL` is empty.
pub const DEFAULT_SHELL: &str = "/bin/sh";

const MAX_PROFILE_NAME_LEN: usize = 64;
const MAX_FONT_ALIAS_LEN: usize = 128;

/// Checks a profile name against the settings rule.
///
/// A name has 1 to 64 bytes from `[A-Za-z0-9_.-]`. It does not
/// start with a dot.
pub fn validate_profile_name(name: &str) -> Result<(), LaunchError> {
    let valid = !name.is_empty()
        && name.len() <= MAX_PROFILE_NAME_LEN
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !name.starts_with('.');
    if valid {
        Ok(())
    } else {
        Err(LaunchError::InvalidProfileName {
            name: name.to_owned(),
        })
    }
}

/// An error from CLI parsing, profile parsing, validation or
/// resolution.
///
/// Messages never contain environment values or argument values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchError {
    /// The command line holds an unrecognized option.
    UnknownOption {
        /// The option text, truncated for display.
        option: String,
    },
    /// An option that needs a value has none.
    MissingOptionValue {
        /// The canonical option name.
        option: &'static str,
    },
    /// An option appears more than once.
    DuplicateOption {
        /// The canonical option name.
        option: &'static str,
    },
    /// An extra positional argument appears.
    UnexpectedArgument {
        /// The argument text, truncated for display.
        argument: String,
    },
    /// A positional directory and `--working-directory` both appear.
    ConflictingDirectories,
    /// Restore options conflict with each other or with a launch option.
    ConflictingRestore {
        /// A short explanation without user values.
        message: &'static str,
    },
    /// The quick terminal action conflicts with another option.
    ConflictingToggle {
        /// A short explanation without user values.
        message: &'static str,
    },
    /// `-e` has no program token after it.
    MissingCommand,
    /// An option value is present but empty.
    EmptyOptionValue {
        /// The canonical option name.
        option: &'static str,
    },
    /// A profile name breaks the naming rule.
    InvalidProfileName {
        /// The rejected name.
        name: String,
    },
    /// A requested profile is not defined.
    UnknownProfile {
        /// The missing profile name.
        name: String,
    },
    /// A spec value breaks a syntax rule. No file access happened.
    Invalid {
        /// The field name, for example `font_size`.
        field: String,
        /// Why the value is invalid. Values are not echoed.
        message: String,
    },
    /// A profile value breaks a rule.
    InvalidProfile {
        /// The profile name.
        profile: String,
        /// The field path, for example `profiles.work.font_size`.
        field: String,
        /// Why the value is invalid. Values are not echoed.
        message: String,
    },
    /// A working directory cannot be used.
    InvalidDirectory {
        /// The path as given, before resolution.
        path: PathBuf,
        /// Why the path cannot be used.
        message: String,
    },
    /// The program is missing or is not an executable file.
    MissingBinary {
        /// The program as given.
        program: OsString,
    },
    /// The target is named, but this version cannot spawn it.
    UnsupportedTarget {
        /// The target name.
        target: String,
    },
    /// A target does not support one launch setting.
    UnsupportedTargetFeature {
        /// The target name.
        target: String,
        /// The unsupported setting.
        feature: &'static str,
    },
}

fn invalid(field: &str, message: impl Into<String>) -> LaunchError {
    LaunchError::Invalid {
        field: field.to_owned(),
        message: message.into(),
    }
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownOption { option } => write!(f, "unknown option {option}"),
            Self::MissingOptionValue { option } => {
                write!(f, "option {option} needs a value")
            }
            Self::DuplicateOption { option } => {
                write!(f, "option {option} was given more than once")
            }
            Self::UnexpectedArgument { argument } => {
                write!(f, "unexpected argument {argument}")
            }
            Self::ConflictingDirectories => write!(
                f,
                "give either a positional directory or --working-directory, not both"
            ),
            Self::ConflictingRestore { message } => write!(f, "{message}"),
            Self::ConflictingToggle { message } => write!(f, "{message}"),
            Self::MissingCommand => write!(f, "option -e needs a program"),
            Self::EmptyOptionValue { option } => {
                write!(f, "option {option} has an empty value")
            }
            Self::InvalidProfileName { name } => {
                write!(f, "invalid profile name {name:?}")
            }
            Self::UnknownProfile { name } => write!(f, "unknown profile {name:?}"),
            Self::Invalid { field, message } => write!(f, "invalid {field}: {message}"),
            Self::InvalidProfile { field, message, .. } => write!(f, "invalid {field}: {message}"),
            Self::InvalidDirectory { path, message } => {
                write!(f, "invalid directory {}: {message}", path.display())
            }
            Self::MissingBinary { program } => write!(
                f,
                "program not found or not executable: {}",
                program.to_string_lossy()
            ),
            Self::UnsupportedTarget { target } => {
                write!(f, "target {target:?} is not supported yet")
            }
            Self::UnsupportedTargetFeature { target, feature } => {
                write!(f, "target {target:?} does not support {feature}")
            }
        }
    }
}

impl Error for LaunchError {}

#[cfg(unix)]
fn os_bytes(value: &OsStr) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    value.as_bytes().to_vec()
}

#[cfg(not(unix))]
fn os_bytes(value: &OsStr) -> Vec<u8> {
    value.to_string_lossy().as_bytes().to_vec()
}

#[cfg(unix)]
fn split_search_path(search: &OsStr) -> Vec<PathBuf> {
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    search
        .as_bytes()
        .split(|byte| *byte == b':')
        .map(|part| PathBuf::from(OsString::from_vec(part.to_vec())))
        .collect()
}

#[cfg(not(unix))]
fn split_search_path(search: &OsStr) -> Vec<PathBuf> {
    search
        .to_string_lossy()
        .split(':')
        .map(PathBuf::from)
        .collect()
}

fn env_keys(env: &BTreeMap<OsString, OsString>) -> Vec<String> {
    env.keys()
        .map(|key| key.to_string_lossy().into_owned())
        .collect()
}

fn validate_font_alias(alias: &str, field: &str) -> Result<(), LaunchError> {
    if alias.is_empty() {
        return Err(invalid(field, "font family is empty"));
    }
    if alias != alias.trim() {
        return Err(invalid(
            field,
            "font family has leading or trailing whitespace",
        ));
    }
    if alias.len() > MAX_FONT_ALIAS_LEN {
        return Err(invalid(
            field,
            format!("font family is longer than {MAX_FONT_ALIAS_LEN} bytes"),
        ));
    }
    if alias.chars().any(|c| c.is_control()) {
        return Err(invalid(field, "font family contains control characters"));
    }
    Ok(())
}

fn validate_env(env: &BTreeMap<OsString, OsString>) -> Result<(), LaunchError> {
    for (key, value) in env {
        let key_bytes = os_bytes(key);
        let key_bad = key_bytes.is_empty()
            || key_bytes
                .iter()
                .any(|byte| *byte == b'=' || *byte == 0 || *byte < 0x20 || *byte == 0x7f);
        if key_bad {
            return Err(invalid(
                "env",
                format!(
                    "environment variable name {:?} is invalid",
                    key.to_string_lossy()
                ),
            ));
        }
        if os_bytes(value).contains(&0) {
            return Err(invalid(
                "env",
                format!(
                    "environment variable {:?} contains a NUL byte",
                    key.to_string_lossy()
                ),
            ));
        }
    }
    Ok(())
}

/// One named launch profile from `[profiles]` in the config file.
///
/// `font_family` names the terminal grid font alias. The interface
/// font stays a global setting. `shell` in the file is stored in
/// the `program` field here.
///
/// The raw table keeps every key from the file, including keys
/// this version does not read. Get it with [`LaunchProfile::raw`].
#[derive(Clone, PartialEq)]
pub struct LaunchProfile {
    /// The profile name.
    pub name: String,
    /// The program to run. `None` uses the default shell at
    /// resolution time.
    pub program: Option<OsString>,
    /// Literal arguments for the program.
    pub args: Vec<OsString>,
    /// The working directory as written in the file. It is not
    /// resolved here. A leading `~` expands at resolution time.
    pub cwd: Option<PathBuf>,
    /// The terminal font alias, if the profile sets one.
    pub font_family: Option<String>,
    /// The terminal font size, if the profile sets one.
    pub font_size: Option<f32>,
    /// The ANSI palette choice, if the profile sets one.
    pub palette: Option<PaletteChoice>,
    /// The accent colour as `0xRRGGBB`, if the profile sets one.
    pub accent: Option<u32>,
    /// Environment overrides for the launched process.
    pub env: BTreeMap<OsString, OsString>,
    /// The launch target. `Local` unless the profile names one.
    pub target: LaunchTarget,
    raw: toml::Table,
}

impl LaunchProfile {
    /// Returns the profile table as read from the config file.
    ///
    /// Unknown keys stay here for forward compatibility.
    pub fn raw(&self) -> &toml::Table {
        &self.raw
    }

    /// Converts this profile into a launch specification.
    pub fn to_spec(&self) -> LaunchSpec {
        LaunchSpec {
            profile_name: Some(self.name.clone()),
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            palette: self.palette,
            accent: self.accent,
            env: self.env.clone(),
            target: self.target.clone(),
        }
    }

    fn from_entry(name: &str, table: &toml::Table) -> Result<Self, LaunchError> {
        validate_profile_name(name)?;
        let program =
            entry_string_preferred(table, &["program", "shell"], name)?.map(OsString::from);
        let args = entry_string_array(table, "args", name)?;
        let cwd =
            entry_string_preferred(table, &["cwd", "working_directory"], name)?.map(PathBuf::from);
        let font_family = entry_string(table, "font_family", name)?;
        let font_size = entry_font_size(table, name)?;
        let palette = entry_palette(table, name)?;
        let accent = match table.get("accent") {
            None => None,
            Some(value) => Some(parse_accent_value(value, name)?),
        };
        let target = match entry_string(table, "target", name)? {
            None => LaunchTarget::Local,
            Some(text) => LaunchTarget::from_name(&text).map_err(|error| match error {
                LaunchError::Invalid { message, .. } => LaunchError::InvalidProfile {
                    profile: name.to_owned(),
                    field: profile_field(name, "target"),
                    message,
                },
                other => other,
            })?,
        };
        let env = entry_env(table, name)?;
        let profile = Self {
            name: name.to_owned(),
            program,
            args,
            cwd,
            font_family,
            font_size,
            palette,
            accent,
            env,
            target,
            raw: table.clone(),
        };
        profile.to_spec().validate().map_err(|error| match error {
            LaunchError::Invalid { field, message } => LaunchError::InvalidProfile {
                profile: name.to_owned(),
                field: format!("profiles.{name}.{field}"),
                message,
            },
            other => other,
        })?;
        Ok(profile)
    }
}

impl fmt::Debug for LaunchProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = self
            .program
            .as_ref()
            .map(|value| value.to_string_lossy().into_owned());
        f.debug_struct("LaunchProfile")
            .field("name", &self.name)
            .field("program", &program)
            .field("arg_count", &self.args.len())
            .field("cwd", &self.cwd)
            .field("font_family", &self.font_family)
            .field("font_size", &self.font_size)
            .field("palette", &self.palette)
            .field("accent", &self.accent)
            .field("env_keys", &env_keys(&self.env))
            .field("target", &self.target)
            .field("raw_keys", &self.raw.len())
            .finish()
    }
}

fn profile_field(profile: &str, key: &str) -> String {
    format!("profiles.{profile}.{key}")
}

fn invalid_profile(profile: &str, key: &str, message: &str) -> LaunchError {
    LaunchError::InvalidProfile {
        profile: profile.to_owned(),
        field: profile_field(profile, key),
        message: message.to_owned(),
    }
}

fn entry_string(
    table: &toml::Table,
    key: &str,
    profile: &str,
) -> Result<Option<String>, LaunchError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(invalid_profile(profile, key, "expected a string")),
    }
}

fn entry_string_preferred(
    table: &toml::Table,
    keys: &[&str],
    profile: &str,
) -> Result<Option<String>, LaunchError> {
    for key in keys.iter().copied() {
        if table.contains_key(key) {
            return entry_string(table, key, profile);
        }
    }
    Ok(None)
}

fn entry_string_array(
    table: &toml::Table,
    key: &str,
    profile: &str,
) -> Result<Vec<OsString>, LaunchError> {
    match table.get(key) {
        None => Ok(Vec::new()),
        Some(toml::Value::Array(items)) => {
            let mut args = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    toml::Value::String(text) => args.push(OsString::from(text)),
                    _ => {
                        return Err(invalid_profile(
                            profile,
                            key,
                            "array elements must be strings",
                        ));
                    }
                }
            }
            Ok(args)
        }
        Some(_) => Err(invalid_profile(
            profile,
            key,
            "expected an array of strings",
        )),
    }
}

fn entry_font_size(table: &toml::Table, profile: &str) -> Result<Option<f32>, LaunchError> {
    match table.get("font_size") {
        None => Ok(None),
        Some(toml::Value::Integer(value)) => Ok(Some(*value as f32)),
        Some(toml::Value::Float(value)) => Ok(Some(*value as f32)),
        Some(_) => Err(invalid_profile(profile, "font_size", "expected a number")),
    }
}

fn entry_palette(table: &toml::Table, profile: &str) -> Result<Option<PaletteChoice>, LaunchError> {
    match entry_string(table, "palette", profile)? {
        None => Ok(None),
        Some(text) => PaletteChoice::from_name(&text).map(Some).ok_or_else(|| {
            invalid_profile(
                profile,
                "palette",
                "unknown palette; use \"dark\", \"light\", or \"custom\"",
            )
        }),
    }
}

fn parse_hex_accent(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

fn parse_accent_value(value: &toml::Value, profile: &str) -> Result<u32, LaunchError> {
    match value {
        toml::Value::String(text) => parse_hex_accent(text)
            .ok_or_else(|| invalid_profile(profile, "accent", "accent must look like \"#rrggbb\"")),
        toml::Value::Integer(number) => u32::try_from(*number)
            .ok()
            .filter(|accent| *accent <= 0x00ff_ffff)
            .ok_or_else(|| {
                invalid_profile(profile, "accent", "accent integer is outside 0..=16777215")
            }),
        _ => Err(invalid_profile(
            profile,
            "accent",
            "expected a \"#rrggbb\" string or an integer",
        )),
    }
}

fn entry_env(
    table: &toml::Table,
    profile: &str,
) -> Result<BTreeMap<OsString, OsString>, LaunchError> {
    let mut env = BTreeMap::new();
    let Some(value) = table.get("env") else {
        return Ok(env);
    };
    let toml::Value::Table(inner) = value else {
        return Err(invalid_profile(
            profile,
            "env",
            "expected a table of strings",
        ));
    };
    for (key, item) in inner {
        match item {
            toml::Value::String(text) => {
                env.insert(OsString::from(key), OsString::from(text));
            }
            _ => {
                return Err(LaunchError::InvalidProfile {
                    profile: profile.to_owned(),
                    field: format!("profiles.{profile}.env.{key}"),
                    message: "expected a string value".to_owned(),
                });
            }
        }
    }
    Ok(env)
}

/// All launch profiles from one config table.
///
/// Build one with [`LaunchProfiles::from_table`] from the preserved
/// settings table, or with [`LaunchProfiles::from_loaded_settings`]
/// from [`LoadedSettings`]. One invalid profile fails the whole
/// parse. No profile is dropped silently.
#[derive(Clone, Default, PartialEq)]
pub struct LaunchProfiles {
    profiles: BTreeMap<String, LaunchProfile>,
}

impl LaunchProfiles {
    /// Reads `[profiles]` from a whole config table.
    ///
    /// A missing `profiles` key gives an empty set. A present but
    /// non-table value is an error.
    pub fn from_table(table: &toml::Table) -> Result<Self, LaunchError> {
        let mut profiles = BTreeMap::new();
        let Some(value) = table.get("profiles") else {
            return Ok(Self { profiles });
        };
        let toml::Value::Table(inner) = value else {
            return Err(invalid("profiles", "expected a table"));
        };
        for (name, entry) in inner {
            let toml::Value::Table(entry_table) = entry else {
                return Err(LaunchError::InvalidProfile {
                    profile: name.clone(),
                    field: format!("profiles.{name}"),
                    message: "expected a table".to_owned(),
                });
            };
            let profile = LaunchProfile::from_entry(name, entry_table)?;
            profiles.insert(name.clone(), profile);
        }
        Ok(Self { profiles })
    }

    /// Reads `[profiles]` from loaded settings.
    pub fn from_loaded_settings(loaded: &LoadedSettings) -> Result<Self, LaunchError> {
        Self::from_table(&loaded.table)
    }

    /// Returns the profile with this name, if defined.
    pub fn get(&self, name: &str) -> Option<&LaunchProfile> {
        self.profiles.get(name)
    }

    /// Returns true when a profile with this name is defined.
    pub fn contains(&self, name: &str) -> bool {
        self.profiles.contains_key(name)
    }

    /// Returns the number of defined profiles.
    pub fn len(&self) -> usize {
        self.profiles.len()
    }

    /// Returns true when no profile is defined.
    pub fn is_empty(&self) -> bool {
        self.profiles.is_empty()
    }

    /// Returns every profile name in sorted order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.profiles.keys().map(String::as_str)
    }

    /// Returns every profile in name order.
    pub fn iter(&self) -> impl Iterator<Item = &LaunchProfile> {
        self.profiles.values()
    }

    /// Chooses a profile name. An explicit name wins over the
    /// default. A chosen name must be valid and defined.
    pub fn select(
        &self,
        explicit: Option<&str>,
        default: Option<&str>,
    ) -> Result<Option<String>, LaunchError> {
        let chosen = explicit.or(default);
        let Some(name) = chosen else {
            return Ok(None);
        };
        validate_profile_name(name)?;
        if self.contains(name) {
            Ok(Some(name.to_owned()))
        } else {
            Err(LaunchError::UnknownProfile {
                name: name.to_owned(),
            })
        }
    }

    /// Returns the specification for one defined profile.
    pub fn spec_for(&self, name: &str) -> Result<LaunchSpec, LaunchError> {
        validate_profile_name(name)?;
        self.get(name)
            .map(LaunchProfile::to_spec)
            .ok_or_else(|| LaunchError::UnknownProfile {
                name: name.to_owned(),
            })
    }
}

impl fmt::Debug for LaunchProfiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchProfiles")
            .field("names", &self.names().collect::<Vec<_>>())
            .finish()
    }
}

/// One launch specification for a CLI start, a tab or a split.
///
/// `None` fields fall back at resolution time. The program falls
/// back to the default shell. The working directory falls back to
/// an inherited or process directory. Font, palette and accent
/// stay unset so global settings apply.
///
/// This is a plain value. It does no I/O until
/// [`LaunchSpec::resolve`] runs.
#[derive(Clone, Default, PartialEq)]
pub struct LaunchSpec {
    /// The profile this spec came from, if any.
    pub profile_name: Option<String>,
    /// The program to run. `None` uses the default shell.
    pub program: Option<OsString>,
    /// Literal arguments for the program.
    pub args: Vec<OsString>,
    /// The working directory as given. `None` inherits at
    /// resolution time. A leading `~` expands at resolution time.
    pub cwd: Option<PathBuf>,
    /// The terminal font alias override.
    pub font_family: Option<String>,
    /// The terminal font size override, in points.
    pub font_size: Option<f32>,
    /// The ANSI palette override.
    pub palette: Option<PaletteChoice>,
    /// The accent colour override as `0xRRGGBB`.
    pub accent: Option<u32>,
    /// Environment overrides for the launched process.
    pub env: BTreeMap<OsString, OsString>,
    /// The launch target.
    pub target: LaunchTarget,
}

impl LaunchSpec {
    /// Returns an empty local specification.
    pub fn local() -> Self {
        Self::default()
    }

    /// Checks syntax rules only. This does no file access.
    ///
    /// Rejected values: an empty program, a NUL byte in the
    /// program, an argument, a path or an environment value, an
    /// invalid font alias or size, a bad environment name, an
    /// accent outside `0x000000..=0xffffff`, and an invalid
    /// profile or target name. Empty arguments are valid.
    pub fn validate(&self) -> Result<(), LaunchError> {
        if let Some(name) = &self.profile_name {
            validate_profile_name(name)?;
        }
        if let Some(program) = &self.program {
            if program.is_empty() {
                return Err(invalid("program", "program is empty"));
            }
            if os_bytes(program).contains(&0) {
                return Err(invalid("program", "program contains a NUL byte"));
            }
        }
        for (index, arg) in self.args.iter().enumerate() {
            if os_bytes(arg).contains(&0) {
                return Err(invalid(
                    "args",
                    format!("argument {index} contains a NUL byte"),
                ));
            }
        }
        if let Some(cwd) = &self.cwd {
            if cwd.as_os_str().is_empty() {
                return Err(invalid("cwd", "working directory is empty"));
            }
            if os_bytes(cwd.as_os_str()).contains(&0) {
                return Err(invalid("cwd", "working directory contains a NUL byte"));
            }
        }
        if let Some(alias) = &self.font_family {
            validate_font_alias(alias, "font_family")?;
        }
        if let Some(size) = self.font_size
            && (!size.is_finite() || !(FONT_SIZE_MIN..=FONT_SIZE_MAX).contains(&size))
        {
            return Err(invalid(
                "font_size",
                format!("font size is outside {FONT_SIZE_MIN}..={FONT_SIZE_MAX}"),
            ));
        }
        if let Some(accent) = self.accent
            && accent > 0x00ff_ffff
        {
            return Err(invalid(
                "accent",
                "accent colour is outside 0x000000..=0xffffff",
            ));
        }
        validate_env(&self.env)?;
        self.target.validate()
    }

    /// Applies command line choices on top of this spec.
    ///
    /// A CLI profile name replaces `profile_name`. A CLI directory
    /// replaces `cwd`. A CLI `-e` program replaces both `program`
    /// and `args` as one unit. A CLI target replaces the profile
    /// target. Other fields stay unchanged.
    pub fn apply_cli(&mut self, cli: &CliLaunch) {
        if let Some(name) = &cli.profile {
            self.profile_name = Some(name.clone());
        }
        if let Some(directory) = cli.effective_directory() {
            self.cwd = Some(directory.to_path_buf());
        }
        if let Some(execute) = &cli.execute {
            self.program = Some(execute.program.clone());
            self.args = execute.args.clone();
        }
        if let Some(target) = &cli.target {
            self.target = target.clone();
            if !target.is_local() && cli.effective_directory().is_none() {
                // A local profile directory does not identify a directory
                // inside a container or on a remote host.
                self.cwd = None;
            }
        }
    }

    /// Merges environment values into this spec. Given values win
    /// per key.
    pub fn overlay_env(&mut self, env: &BTreeMap<OsString, OsString>) {
        for (key, value) in env {
            self.env.insert(key.clone(), value.clone());
        }
    }

    /// Returns a copy for a new tab or split next to a live pane.
    ///
    /// The copy keeps the program, arguments, environment, font,
    /// palette, accent, profile and target. A local session inherits
    /// the live directory. A container or SSH session keeps its own
    /// target because a local path does not name a directory there.
    pub fn inherit_for_new_tab(&self, live_cwd: Option<&Path>) -> Self {
        let mut spec = self.clone();
        if self.target.is_local()
            && let Some(path) = live_cwd.filter(|path| !path.as_os_str().is_empty())
        {
            spec.cwd = Some(path.to_path_buf());
        }
        spec
    }

    /// Resolves this spec into a concrete launch.
    ///
    /// Resolution fills in the default shell, picks and checks the
    /// working directory, and checks that the program exists and
    /// is executable. See [`ResolveContext`] for the fallbacks.
    /// A container or SSH target resolves to its local client command.
    /// An unknown named target fails with
    /// [`LaunchError::UnsupportedTarget`].
    pub fn resolve(&self, ctx: &ResolveContext) -> Result<ResolvedLaunch, LaunchError> {
        self.validate()?;
        match &self.target {
            LaunchTarget::Local => self.resolve_local(ctx),
            LaunchTarget::Named(name) => Err(LaunchError::UnsupportedTarget {
                target: name.clone(),
            }),
            LaunchTarget::Chain(layers) => self.resolve_target(ctx, layers),
        }
    }

    fn resolve_local(&self, ctx: &ResolveContext) -> Result<ResolvedLaunch, LaunchError> {
        let cwd = self.resolve_cwd(ctx)?;
        let program = match &self.program {
            Some(program) => program.clone(),
            None => ctx
                .default_shell
                .clone()
                .filter(|shell| !shell.is_empty())
                .unwrap_or_else(|| OsString::from(DEFAULT_SHELL)),
        };
        if program.is_empty() || os_bytes(&program).contains(&0) {
            return Err(invalid(
                "program",
                "program is empty or contains a NUL byte",
            ));
        }
        let search_entries = search_entries(ctx, &self.env);
        if !program_is_located(&program, &cwd, &search_entries) {
            return Err(LaunchError::MissingBinary { program });
        }
        Ok(ResolvedLaunch {
            profile_name: self.profile_name.clone(),
            program: program.clone(),
            args: self.args.clone(),
            payload: TargetPayload {
                program: Some(program),
                args: self.args.clone(),
            },
            cwd,
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            palette: self.palette,
            accent: self.accent,
            env: self.env.clone(),
            target: self.target.clone(),
        })
    }

    fn resolve_target(
        &self,
        ctx: &ResolveContext,
        layers: &[TargetLayer],
    ) -> Result<ResolvedLaunch, LaunchError> {
        if self.cwd.is_some() {
            return Err(LaunchError::UnsupportedTargetFeature {
                target: self.target.name(),
                feature: "working directories",
            });
        }
        if self.env.keys().any(|key| key != &OsString::from("PATH")) {
            return Err(LaunchError::UnsupportedTargetFeature {
                target: self.target.name(),
                feature: "environment overrides",
            });
        }
        let payload = TargetPayload {
            program: self.program.clone(),
            args: self.args.clone(),
        };
        let command = build_target_command(layers, &payload, true)?;
        let cwd = resolve_directory(&ctx.current_dir, &ctx.current_dir, ctx.home_dir.as_deref())?;
        // The launch environment decides how the local client is found.
        // Empty and relative PATH entries resolve against the child
        // working directory.
        let search_entries = search_entries(ctx, &self.env);
        if !program_is_located(&command.program, &cwd, &search_entries) {
            return Err(LaunchError::MissingBinary {
                program: command.program,
            });
        }
        Ok(ResolvedLaunch {
            profile_name: self.profile_name.clone(),
            program: command.program,
            args: command.args,
            payload,
            cwd,
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            palette: self.palette,
            accent: self.accent,
            env: self.env.clone(),
            target: self.target.clone(),
        })
    }

    fn resolve_cwd(&self, ctx: &ResolveContext) -> Result<PathBuf, LaunchError> {
        if let Some(cwd) = &self.cwd {
            return resolve_directory(cwd, &ctx.current_dir, ctx.home_dir.as_deref());
        }
        if let Some(inherited) = &ctx.inherited_cwd
            && let Ok(path) =
                resolve_directory(inherited, &ctx.current_dir, ctx.home_dir.as_deref())
        {
            return Ok(path);
        }
        resolve_directory(&ctx.current_dir, &ctx.current_dir, ctx.home_dir.as_deref())
    }
}

impl fmt::Debug for LaunchSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = self
            .program
            .as_ref()
            .map(|value| value.to_string_lossy().into_owned());
        f.debug_struct("LaunchSpec")
            .field("profile_name", &self.profile_name)
            .field("program", &program)
            .field("arg_count", &self.args.len())
            .field("cwd", &self.cwd)
            .field("font_family", &self.font_family)
            .field("font_size", &self.font_size)
            .field("palette", &self.palette)
            .field("accent", &self.accent)
            .field("env_keys", &env_keys(&self.env))
            .field("target", &self.target)
            .finish()
    }
}

/// Inputs for resolution that come from the caller process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolveContext {
    /// The fallback directory. Relative spec paths resolve
    /// against this directory.
    pub current_dir: PathBuf,
    /// The live directory of a source pane, for new tabs and
    /// splits. An unusable value falls back to `current_dir`.
    pub inherited_cwd: Option<PathBuf>,
    /// The default shell, usually `$SHELL`. `None` or empty uses
    /// `/bin/sh`.
    pub default_shell: Option<OsString>,
    /// The `PATH` value for bare program lookup. `None` reads the
    /// process `PATH` at resolution time.
    pub path_search: Option<OsString>,
    /// The home directory for `~` expansion. `None` leaves a
    /// leading `~` literal.
    pub home_dir: Option<PathBuf>,
}

impl ResolveContext {
    /// Builds a context from one current directory. Other fields
    /// stay unset and read the process environment at resolution
    /// time where the field docs say so.
    pub fn new(current_dir: impl Into<PathBuf>) -> Self {
        Self {
            current_dir: current_dir.into(),
            inherited_cwd: None,
            default_shell: None,
            path_search: None,
            home_dir: None,
        }
    }

    /// Builds a context from the process environment: the current
    /// directory, `$SHELL`, `$PATH` and `$HOME`.
    pub fn from_process_env() -> Self {
        Self {
            current_dir: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            inherited_cwd: None,
            default_shell: env::var_os("SHELL").filter(|value| !value.is_empty()),
            path_search: env::var_os("PATH"),
            home_dir: env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    }
}

/// Builds the search path for program lookup.
///
/// A `PATH` value in the launch environment wins over the inherited
/// path. The inherited path is used only when the launch environment
/// does not set `PATH`. An empty value still counts as an override:
/// it leaves the search path empty instead of falling back.
fn search_entries(ctx: &ResolveContext, env: &BTreeMap<OsString, OsString>) -> Vec<PathBuf> {
    if let Some(search) = env.get(&OsString::from("PATH")) {
        return split_search_path(search);
    }
    inherited_search_entries(ctx)
}

/// Builds the search path inherited from the caller process.
fn inherited_search_entries(ctx: &ResolveContext) -> Vec<PathBuf> {
    if let Some(search) = &ctx.path_search {
        return split_search_path(search);
    }
    if let Some(search) = env::var_os("PATH") {
        return split_search_path(&search);
    }
    vec![PathBuf::from("/bin"), PathBuf::from("/usr/bin")]
}

fn expand_home(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    if path.as_os_str() == "~" {
        return home.to_path_buf();
    }
    match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

fn resolve_directory(
    candidate: &Path,
    base: &Path,
    home: Option<&Path>,
) -> Result<PathBuf, LaunchError> {
    let bad = |message: &str| LaunchError::InvalidDirectory {
        path: candidate.to_path_buf(),
        message: message.to_owned(),
    };
    if candidate.as_os_str().is_empty() {
        return Err(bad("path is empty"));
    }
    if os_bytes(candidate.as_os_str()).contains(&0) {
        return Err(bad("path contains a NUL byte"));
    }
    let expanded = expand_home(candidate, home);
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    };
    let canonical = joined
        .canonicalize()
        .map_err(|_| bad("cannot resolve directory"))?;
    if !canonical.is_dir() {
        return Err(bad("path is not a directory"));
    }
    Ok(canonical)
}

fn is_executable_file(path: &Path) -> bool {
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

fn program_is_located(program: &OsStr, cwd: &Path, search_entries: &[PathBuf]) -> bool {
    if os_bytes(program).contains(&b'/') {
        let path = Path::new(program);
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        return is_executable_file(&candidate);
    }
    search_entries.iter().any(|entry| {
        let candidate = if entry.as_os_str().is_empty() {
            cwd.join(program)
        } else if entry.is_absolute() {
            entry.join(program)
        } else {
            // A relative search entry belongs to the child working
            // directory, not to the parent process directory.
            cwd.join(entry).join(program)
        };
        is_executable_file(&candidate)
    })
}

/// A concrete launch. Every field is ready to spawn.
///
/// `program` and `args` are the literal argv of the local process. For a
/// container or SSH target, they name the local client and its literal
/// arguments. `payload` keeps the target-side program and arguments so
/// a new tab can inherit the same target without wrapping it twice.
#[derive(Clone, PartialEq)]
pub struct ResolvedLaunch {
    /// The profile this launch came from, if any.
    pub profile_name: Option<String>,
    /// The concrete local program. Never empty.
    pub program: OsString,
    /// The literal arguments for the local program.
    pub args: Vec<OsString>,
    /// The command payload that runs at the innermost target.
    pub payload: TargetPayload,
    /// The absolute local working directory. Canonical and a directory.
    pub cwd: PathBuf,
    /// The terminal font alias override, if set.
    pub font_family: Option<String>,
    /// The terminal font size override, if set.
    pub font_size: Option<f32>,
    /// The ANSI palette override, if set.
    pub palette: Option<PaletteChoice>,
    /// The accent colour override as `0xRRGGBB`, if set.
    pub accent: Option<u32>,
    /// Environment overrides for the launched process.
    pub env: BTreeMap<OsString, OsString>,
    /// The launch target.
    pub target: LaunchTarget,
}

impl ResolvedLaunch {
    /// Returns the full argv: the program, then every argument.
    pub fn argv(&self) -> Vec<OsString> {
        let mut argv = Vec::with_capacity(self.args.len() + 1);
        argv.push(self.program.clone());
        argv.extend(self.args.iter().cloned());
        argv
    }

    /// Builds a direct process command for this launch.
    ///
    /// The command sets the working directory and the environment
    /// overrides. It sets no shell and no stdin, stdout or stderr.
    /// The PTY spawn path owns those.
    pub fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .current_dir(&self.cwd)
            .envs(&self.env);
        command
    }

    /// Returns the specification this launch resolved from.
    ///
    /// A local launch keeps its concrete program and directory. A target
    /// launch keeps the target-side payload and target chain.
    pub fn to_spec(&self) -> LaunchSpec {
        let local = self.target.is_local();
        LaunchSpec {
            profile_name: self.profile_name.clone(),
            program: self.payload.program.clone(),
            args: self.payload.args.clone(),
            cwd: local.then(|| self.cwd.clone()),
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            palette: self.palette,
            accent: self.accent,
            env: self.env.clone(),
            target: self.target.clone(),
        }
    }

    /// Returns a spec for a new tab or split from this session.
    ///
    /// A local session replaces the launch directory with the given live
    /// directory. A container or SSH session keeps its target and does
    /// not copy a local path into the remote context.
    pub fn new_tab_spec(&self, live_cwd: Option<&Path>) -> LaunchSpec {
        self.to_spec().inherit_for_new_tab(live_cwd)
    }
}

impl fmt::Debug for ResolvedLaunch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedLaunch")
            .field("profile_name", &self.profile_name)
            .field("program", &self.program.to_string_lossy().into_owned())
            .field("arg_count", &self.args.len())
            .field("cwd", &self.cwd)
            .field("font_family", &self.font_family)
            .field("font_size", &self.font_size)
            .field("palette", &self.palette)
            .field("accent", &self.accent)
            .field("env_keys", &env_keys(&self.env))
            .field("target", &self.target)
            .finish()
    }
}

/// A literal `-e` command: a program and its arguments.
///
/// Values are raw `OsString` values. Nothing splits or converts
/// them. Debug output hides the argument values.
#[derive(Clone, PartialEq, Eq)]
pub struct ExecuteArgv {
    /// The program token, exactly as given.
    pub program: OsString,
    /// Every token after the program, exactly as given.
    pub args: Vec<OsString>,
}

impl fmt::Debug for ExecuteArgv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecuteArgv")
            .field("program", &self.program.to_string_lossy().into_owned())
            .field("arg_count", &self.args.len())
            .finish()
    }
}

/// The command-line policy for saved workspace restoration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestorePolicy {
    /// Restore when the command line has no launch selector.
    #[default]
    Auto,
    /// Restore the saved layout.
    Enabled,
    /// Start a fresh workspace.
    Disabled,
}

/// Parsed command line choices. Nothing is resolved yet.
///
/// `directory` is the retained positional form. Prefer
/// [`CliLaunch::effective_directory`] over reading both fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliLaunch {
    /// The `--profile` value, if given.
    pub profile: Option<String>,
    /// The positional directory, if given.
    pub directory: Option<PathBuf>,
    /// The `--working-directory` value, if given.
    pub working_directory: Option<PathBuf>,
    /// The `-e` command, if given.
    pub execute: Option<ExecuteArgv>,
    /// The explicit target, if given.
    pub target: Option<LaunchTarget>,
    /// The saved-layout restoration policy.
    pub restore: RestorePolicy,
    /// True when the command line asks for the quick terminal.
    pub toggle: bool,
}

impl CliLaunch {
    /// Returns the CLI directory from either spelling.
    ///
    /// Parsing rejects a command line that gives both spellings.
    pub fn effective_directory(&self) -> Option<&Path> {
        match (&self.working_directory, &self.directory) {
            (Some(path), _) => Some(path.as_path()),
            (None, Some(path)) => Some(path.as_path()),
            (None, None) => None,
        }
    }

    /// Returns true when the command line selects a new launch.
    pub fn has_launch_selector(&self) -> bool {
        self.profile.is_some()
            || self.effective_directory().is_some()
            || self.execute.is_some()
            || self.target.is_some()
    }

    /// Returns true when this start should restore the saved layout.
    ///
    /// The quick terminal holds one pane. It never restores the saved
    /// workspace.
    pub fn restore_enabled(&self) -> bool {
        if self.toggle {
            return false;
        }
        match self.restore {
            RestorePolicy::Auto => !self.has_launch_selector(),
            RestorePolicy::Enabled => true,
            RestorePolicy::Disabled => false,
        }
    }

    /// Returns true when the command line asks for the quick terminal.
    pub fn toggle_enabled(&self) -> bool {
        self.toggle
    }
}

/// The result of command line parsing.
#[derive(Clone, Debug, PartialEq)]
pub enum CliOutcome {
    /// Print [`USAGE`] and exit without launching.
    Help,
    /// Launch with these choices.
    Launch(CliLaunch),
}

fn lossy_arg(token: &OsStr) -> String {
    token.to_string_lossy().chars().take(64).collect()
}

fn set_cli_profile(cli: &mut CliLaunch, value: &OsStr) -> Result<(), LaunchError> {
    let Some(name) = value.to_str() else {
        return Err(LaunchError::InvalidProfileName {
            name: lossy_arg(value),
        });
    };
    validate_profile_name(name)?;
    cli.profile = Some(name.to_owned());
    Ok(())
}

fn set_cli_directory(
    cli: &mut CliLaunch,
    option: &'static str,
    value: &OsStr,
) -> Result<(), LaunchError> {
    if value.is_empty() {
        return Err(LaunchError::EmptyOptionValue { option });
    }
    cli.working_directory = Some(PathBuf::from(value));
    Ok(())
}

fn set_cli_target(cli: &mut CliLaunch, value: &OsStr) -> Result<(), LaunchError> {
    if value.is_empty() {
        return Err(LaunchError::EmptyOptionValue { option: "--target" });
    }
    let Some(text) = value.to_str() else {
        return Err(LaunchError::Invalid {
            field: "target".to_owned(),
            message: "target name is not valid UTF-8".to_owned(),
        });
    };
    cli.target = Some(LaunchTarget::from_name(text)?);
    Ok(())
}

fn set_cli_restore(cli: &mut CliLaunch, restore: RestorePolicy) -> Result<(), LaunchError> {
    match (cli.restore, restore) {
        (RestorePolicy::Auto, restore) => {
            cli.restore = restore;
            Ok(())
        }
        (current, requested) if current == requested => Err(LaunchError::DuplicateOption {
            option: if requested == RestorePolicy::Enabled {
                "--restore"
            } else {
                "--no-restore"
            },
        }),
        _ => Err(LaunchError::ConflictingRestore {
            message: "give either --restore or --no-restore, not both",
        }),
    }
}

/// Parses command line arguments after the program name.
///
/// Grammar:
///
/// ```text
/// rterm [DIRECTORY]
/// rterm [--profile NAME] [--target TARGET] [--working-directory DIR] [DIRECTORY]
/// rterm [options] -e PROGRAM [ARG...]
/// ```
///
/// `-h` and `--help` give [`CliOutcome::Help`] when they appear
/// before `-e`. The `-e` and `--execute` forms consume every
/// remaining token literally. `--` makes every later token a
/// positional directory. A token that starts with `-` and is not
/// an option is an error, so a dash directory needs `--` first.
/// Repeated `--profile`, `--target` or `--working-directory` is an error.
/// Both directory spellings together are an error.
pub fn parse_cli<I>(args: I) -> Result<CliOutcome, LaunchError>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    let mut cli = CliLaunch::default();
    let mut positional_only = false;
    let mut index = 0;
    while index < args.len() {
        let token = &args[index];
        let text = token.to_str();
        if !positional_only {
            if text == Some("-h") || text == Some("--help") {
                return Ok(CliOutcome::Help);
            }
            if text == Some("--restore") {
                set_cli_restore(&mut cli, RestorePolicy::Enabled)?;
                index += 1;
                continue;
            }
            if text == Some("--no-restore") {
                set_cli_restore(&mut cli, RestorePolicy::Disabled)?;
                index += 1;
                continue;
            }
            if text == Some("--toggle") {
                if cli.toggle {
                    return Err(LaunchError::DuplicateOption { option: "--toggle" });
                }
                cli.toggle = true;
                index += 1;
                continue;
            }
            if text == Some("-e") || text == Some("--execute") {
                let Some(program) = args.get(index + 1) else {
                    return Err(LaunchError::MissingCommand);
                };
                cli.execute = Some(ExecuteArgv {
                    program: program.clone(),
                    args: args[index + 2..].to_vec(),
                });
                break;
            }
            if text == Some("--") {
                positional_only = true;
                index += 1;
                continue;
            }
            if text == Some("--profile")
                || text == Some("--working-directory")
                || text == Some("--cwd")
                || text == Some("--target")
            {
                let canonical: &'static str = match text {
                    Some("--profile") => "--profile",
                    Some("--target") => "--target",
                    _ => "--working-directory",
                };
                let duplicate = match canonical {
                    "--profile" => cli.profile.is_some(),
                    "--target" => cli.target.is_some(),
                    _ => cli.working_directory.is_some(),
                };
                if duplicate {
                    return Err(LaunchError::DuplicateOption { option: canonical });
                }
                let Some(value) = args.get(index + 1) else {
                    return Err(LaunchError::MissingOptionValue { option: canonical });
                };
                match canonical {
                    "--profile" => set_cli_profile(&mut cli, value)?,
                    "--target" => set_cli_target(&mut cli, value)?,
                    _ => set_cli_directory(&mut cli, canonical, value)?,
                }
                index += 2;
                continue;
            }
            if let Some(whole) = text
                && let Some(equal) = whole.find('=')
                && whole.starts_with("--")
            {
                let (option, value) = whole.split_at(equal);
                let value = &value[1..];
                match option {
                    "--profile" => {
                        if cli.profile.is_some() {
                            return Err(LaunchError::DuplicateOption {
                                option: "--profile",
                            });
                        }
                        set_cli_profile(&mut cli, OsStr::new(value))?;
                    }
                    "--working-directory" | "--cwd" => {
                        if cli.working_directory.is_some() {
                            return Err(LaunchError::DuplicateOption {
                                option: "--working-directory",
                            });
                        }
                        set_cli_directory(&mut cli, "--working-directory", OsStr::new(value))?;
                    }
                    "--target" => {
                        if cli.target.is_some() {
                            return Err(LaunchError::DuplicateOption { option: "--target" });
                        }
                        set_cli_target(&mut cli, OsStr::new(value))?;
                    }
                    _ => {
                        return Err(LaunchError::UnknownOption {
                            option: lossy_arg(token),
                        });
                    }
                }
                index += 1;
                continue;
            }
            let looks_like_option = match text {
                Some(value) => value.len() > 1 && value.starts_with('-'),
                None => os_bytes(token).first() == Some(&b'-'),
            };
            if looks_like_option {
                return Err(LaunchError::UnknownOption {
                    option: lossy_arg(token),
                });
            }
        }
        if cli.directory.is_some() {
            return Err(LaunchError::UnexpectedArgument {
                argument: lossy_arg(token),
            });
        }
        cli.directory = Some(PathBuf::from(token.clone()));
        index += 1;
    }
    if cli.directory.is_some() && cli.working_directory.is_some() {
        return Err(LaunchError::ConflictingDirectories);
    }
    if cli.toggle && cli.has_launch_selector() {
        return Err(LaunchError::ConflictingToggle {
            message: "--toggle cannot be combined with a launch option",
        });
    }
    if cli.toggle && cli.restore != RestorePolicy::Auto {
        return Err(LaunchError::ConflictingToggle {
            message: "--toggle cannot be combined with --restore or --no-restore",
        });
    }
    if cli.restore == RestorePolicy::Enabled && cli.has_launch_selector() {
        return Err(LaunchError::ConflictingRestore {
            message: "--restore cannot be combined with a launch option",
        });
    }
    Ok(CliOutcome::Launch(cli))
}

/// Parses [`std::env::args_os`] after the program name.
pub fn parse_cli_from_env() -> Result<CliOutcome, LaunchError> {
    parse_cli(env::args_os().skip(1))
}

/// Resolves a command line against profiles into a concrete launch.
///
/// The profile choice is the CLI `--profile` value, else the
/// given settings default. The CLI choices then overlay the
/// profile spec. See [`LaunchSpec::apply_cli`].
pub fn resolve_launch(
    cli: &CliLaunch,
    profiles: &LaunchProfiles,
    default_profile: Option<&str>,
    ctx: &ResolveContext,
) -> Result<ResolvedLaunch, LaunchError> {
    let selected = profiles.select(cli.profile.as_deref(), default_profile)?;
    let mut spec = match &selected {
        Some(name) => profiles.spec_for(name)?,
        None => LaunchSpec::default(),
    };
    spec.apply_cli(cli);
    spec.resolve(ctx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "rterm-launch-test-{}-{counter}-{label}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn make_dir(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn make_file(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, "x\n").unwrap();
            path
        }

        fn make_executable(&self, relative: &str) -> PathBuf {
            let path = self.make_file(relative);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            path
        }

        fn canonical(&self, relative: &str) -> PathBuf {
            self.0.join(relative).canonicalize().unwrap()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn os(value: &str) -> OsString {
        OsString::from(value)
    }

    fn ctx(dir: &Path) -> ResolveContext {
        ResolveContext {
            current_dir: dir.to_path_buf(),
            inherited_cwd: None,
            default_shell: Some(os("/bin/sh")),
            path_search: Some(os("/bin:/usr/bin")),
            home_dir: Some(dir.to_path_buf()),
        }
    }

    fn table(text: &str) -> toml::Table {
        text.parse().unwrap()
    }

    fn profiles(text: &str) -> LaunchProfiles {
        LaunchProfiles::from_table(&table(text)).unwrap()
    }

    fn parse_launch(args: Vec<OsString>) -> CliLaunch {
        match parse_cli(args).unwrap() {
            CliOutcome::Launch(cli) => cli,
            CliOutcome::Help => panic!("unexpected help outcome"),
        }
    }

    #[test]
    fn retained_positional_directory_still_parses() {
        let cli = parse_launch(vec![os("some dir")]);
        assert_eq!(cli.directory, Some(PathBuf::from("some dir")));
        assert_eq!(cli.effective_directory(), Some(Path::new("some dir")));
        assert_eq!(cli.profile, None);
        assert_eq!(cli.execute, None);
    }

    #[test]
    fn help_comes_before_execute_only() {
        assert_eq!(parse_cli(vec![os("--help")]).unwrap(), CliOutcome::Help);
        assert_eq!(
            parse_cli(vec![os("--profile"), os("work"), os("-h")]).unwrap(),
            CliOutcome::Help
        );
        let cli = parse_launch(vec![os("-e"), os("/bin/echo"), os("--help")]);
        let execute = cli.execute.unwrap();
        assert_eq!(execute.program, os("/bin/echo"));
        assert_eq!(execute.args, vec![os("--help")]);
    }

    #[test]
    fn execute_consumes_literal_argv() {
        let cli = parse_launch(vec![
            os("-e"),
            os("/opt/my tools/run-thing"),
            os("-n"),
            os(""),
            os("--"),
            os("héllo wörld"),
            os("-l"),
        ]);
        let execute = cli.execute.unwrap();
        assert_eq!(execute.program, os("/opt/my tools/run-thing"));
        assert_eq!(
            execute.args,
            vec![os("-n"), os(""), os("--"), os("héllo wörld"), os("-l")]
        );
    }

    #[test]
    fn execute_program_may_start_with_a_dash() {
        let cli = parse_launch(vec![os("--execute"), os("-weird"), os("x")]);
        let execute = cli.execute.unwrap();
        assert_eq!(execute.program, os("-weird"));
        assert_eq!(execute.args, vec![os("x")]);
    }

    #[test]
    fn execute_without_program_is_an_error() {
        assert_eq!(
            parse_cli(vec![os("-e")]).unwrap_err(),
            LaunchError::MissingCommand
        );
    }

    #[test]
    fn profile_and_working_directory_options_parse() {
        let cli = parse_launch(vec![
            os("--profile=work"),
            os("--working-directory"),
            os("/tmp/some where"),
        ]);
        assert_eq!(cli.profile.as_deref(), Some("work"));
        assert_eq!(
            cli.working_directory,
            Some(PathBuf::from("/tmp/some where"))
        );
        let cli = parse_launch(vec![os("--cwd=/elsewhere")]);
        assert_eq!(cli.working_directory, Some(PathBuf::from("/elsewhere")));
        assert_eq!(cli.directory, None);
        let cli = parse_launch(vec![os("--target=ssh:box")]);
        assert_eq!(cli.target, Some(LaunchTarget::ssh("box")));
        let cli = parse_launch(vec![os("--target"), os("podman:web")]);
        assert_eq!(
            cli.target,
            Some(LaunchTarget::Chain(vec![TargetLayer::Container {
                kind: ContainerKind::Podman,
                name: "web".into()
            }]))
        );
    }

    #[test]
    fn restore_policy_defaults_to_auto_and_respects_launch_selectors() {
        let cli = parse_launch(Vec::new());
        assert_eq!(cli.restore, RestorePolicy::Auto);
        assert!(cli.restore_enabled());

        let cli = parse_launch(vec![os("--no-restore")]);
        assert_eq!(cli.restore, RestorePolicy::Disabled);
        assert!(!cli.restore_enabled());

        let cli = parse_launch(vec![os("--profile"), os("work")]);
        assert!(!cli.restore_enabled());

        let cli = parse_launch(vec![os("/tmp")]);
        assert!(!cli.restore_enabled());

        let cli = parse_launch(vec![os("-e"), os("/bin/sh")]);
        assert!(!cli.restore_enabled());
    }

    #[test]
    fn explicit_restore_conflicts_with_launch_selectors_and_itself() {
        assert!(matches!(
            parse_cli(vec![os("--restore"), os("/tmp")]).unwrap_err(),
            LaunchError::ConflictingRestore { .. }
        ));
        assert!(matches!(
            parse_cli(vec![os("--restore"), os("--no-restore")]).unwrap_err(),
            LaunchError::ConflictingRestore { .. }
        ));
        assert_eq!(
            parse_cli(vec![os("--restore"), os("--restore")]).unwrap_err(),
            LaunchError::DuplicateOption {
                option: "--restore"
            }
        );
        let cli = parse_launch(vec![os("--restore")]);
        assert!(cli.restore_enabled());
    }

    #[test]
    fn the_toggle_action_asks_for_the_quick_terminal() {
        let cli = parse_launch(vec![os("--toggle")]);
        assert!(cli.toggle_enabled());
        // The quick terminal holds one pane. It never restores the
        // saved workspace.
        assert!(!cli.restore_enabled());
        assert_eq!(
            parse_cli(vec![os("--toggle"), os("--toggle")]).unwrap_err(),
            LaunchError::DuplicateOption { option: "--toggle" }
        );
    }

    #[test]
    fn the_toggle_action_conflicts_with_other_options() {
        for args in [
            vec![os("--toggle"), os("/tmp")],
            vec![os("--toggle"), os("--profile"), os("work")],
            vec![os("--toggle"), os("--cwd"), os("/tmp")],
            vec![os("--toggle"), os("--target"), os("ssh:box")],
            vec![os("--toggle"), os("-e"), os("/bin/sh")],
            vec![os("--toggle"), os("--restore")],
            vec![os("--toggle"), os("--no-restore")],
        ] {
            assert!(
                matches!(
                    parse_cli(args).unwrap_err(),
                    LaunchError::ConflictingToggle { .. }
                ),
                "the toggle action must stand alone"
            );
        }
    }

    #[test]
    fn duplicate_and_missing_option_values_fail() {
        assert_eq!(
            parse_cli(vec![os("--profile"), os("a"), os("--profile=b")]).unwrap_err(),
            LaunchError::DuplicateOption {
                option: "--profile"
            }
        );
        assert_eq!(
            parse_cli(vec![os("--cwd"), os("/a"), os("--working-directory=/b")]).unwrap_err(),
            LaunchError::DuplicateOption {
                option: "--working-directory"
            }
        );
        assert_eq!(
            parse_cli(vec![os("--profile")]).unwrap_err(),
            LaunchError::MissingOptionValue {
                option: "--profile"
            }
        );
        assert_eq!(
            parse_cli(vec![os("--working-directory=")]).unwrap_err(),
            LaunchError::EmptyOptionValue {
                option: "--working-directory"
            }
        );
        assert_eq!(
            parse_cli(vec![os("--target"), os("ssh:box"), os("--target=ssh:box")]).unwrap_err(),
            LaunchError::DuplicateOption { option: "--target" }
        );
        assert_eq!(
            parse_cli(vec![os("--target")]).unwrap_err(),
            LaunchError::MissingOptionValue { option: "--target" }
        );
    }

    #[test]
    fn unknown_options_and_extra_arguments_fail() {
        assert!(matches!(
            parse_cli(vec![os("--nope")]).unwrap_err(),
            LaunchError::UnknownOption { .. }
        ));
        assert!(matches!(
            parse_cli(vec![os("-x")]).unwrap_err(),
            LaunchError::UnknownOption { .. }
        ));
        assert!(matches!(
            parse_cli(vec![os("one"), os("two")]).unwrap_err(),
            LaunchError::UnexpectedArgument { .. }
        ));
    }

    #[test]
    fn directory_spellings_conflict_and_dash_needs_separator() {
        assert_eq!(
            parse_cli(vec![os("--working-directory"), os("/a"), os("/b")]).unwrap_err(),
            LaunchError::ConflictingDirectories
        );
        let cli = parse_launch(vec![os("--"), os("-dashdir")]);
        assert_eq!(cli.directory, Some(PathBuf::from("-dashdir")));
        assert!(matches!(
            parse_cli(vec![os("-dashdir")]).unwrap_err(),
            LaunchError::UnknownOption { .. }
        ));
    }

    #[test]
    fn invalid_cli_profile_names_fail() {
        assert!(matches!(
            parse_cli(vec![os("--profile"), os("bad name")]).unwrap_err(),
            LaunchError::InvalidProfileName { .. }
        ));
        assert!(matches!(
            parse_cli(vec![os("--profile=")]).unwrap_err(),
            LaunchError::InvalidProfileName { .. }
        ));
        assert_eq!(
            validate_profile_name(".hidden"),
            Err(LaunchError::InvalidProfileName {
                name: ".hidden".to_owned()
            })
        );
        assert!(validate_profile_name("work-1.x").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_argv_after_execute_stays_literal() {
        use std::os::unix::ffi::OsStringExt;
        let cli = parse_launch(vec![
            os("-e"),
            OsString::from_vec(vec![0xff, 0xfe]),
            OsString::from_vec(vec![b'a', 0xff]),
        ]);
        let execute = cli.execute.unwrap();
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(execute.program.as_os_str()),
            [0xff, 0xfe]
        );
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(execute.args[0].as_os_str()),
            [b'a', 0xff]
        );
        let cli = parse_launch(vec![
            os("-e"),
            os("/bin/echo"),
            OsString::from_vec(vec![0x80]),
        ]);
        assert_eq!(cli.execute.unwrap().args.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_directory_stays_literal() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(vec![b'd', 0xff]);
        let cli = parse_launch(vec![raw]);
        let directory = cli.directory.unwrap();
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(directory.as_os_str()),
            [b'd', 0xff]
        );
    }

    #[test]
    fn full_profile_parses_and_keeps_unknown_keys() {
        let dir = TestDir::new("profile-full");
        let exe = dir.make_executable("fake-shell");
        let text = format!(
            concat!(
                "[profiles.work]\n",
                "program = {:?}\n",
                "args = [\"-l\", \"\", \"--flag=x\", \"héllo\"]\n",
                "cwd = \"~/work\"\n",
                "font_family = \"JetBrains Mono\"\n",
                "font_size = 16.5\n",
                "palette = \"light\"\n",
                "accent = \"#0a1B2c\"\n",
                "target = \"local\"\n",
                "future_key = 7\n",
                "[profiles.work.env]\n",
                "EDITOR = \"nvim\"\n",
                "SECRET_TOKEN = \"s3cr3t-value\"\n",
            ),
            exe.to_string_lossy()
        );
        let profiles = profiles(&text);
        let profile = profiles.get("work").unwrap();
        assert_eq!(profile.program, Some(exe.as_os_str().to_owned()));
        assert_eq!(
            profile.args,
            vec![os("-l"), os(""), os("--flag=x"), os("héllo")]
        );
        assert_eq!(profile.cwd, Some(PathBuf::from("~/work")));
        assert_eq!(profile.font_family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(profile.font_size, Some(16.5));
        assert_eq!(profile.palette, Some(PaletteChoice::Light));
        assert_eq!(profile.accent, Some(0x0a1b2c));
        assert_eq!(profile.target, LaunchTarget::Local);
        assert_eq!(profile.env.get(&os("EDITOR")), Some(&os("nvim")));
        assert_eq!(
            profile.raw().get("future_key"),
            Some(&toml::Value::Integer(7))
        );
        let shown = format!("{profile:?}");
        assert!(!shown.contains("s3cr3t-value"), "{shown}");
        assert!(!shown.contains("\"-l\""), "{shown}");
        assert!(shown.contains("SECRET_TOKEN"), "{shown}");
    }

    #[test]
    fn profile_aliases_and_integer_accent_parse() {
        let dev_profiles = profiles(
            "[profiles.dev]\nshell = \"/bin/sh\"\nworking_directory = \"/tmp\"\naccent = 0x112233\n\
			 [profiles.dev.env]\nEMPTY = \"\"\nEQ = \"a=b\"\n",
        );
        let profile = dev_profiles.get("dev").unwrap();
        assert_eq!(profile.program, Some(os("/bin/sh")));
        assert_eq!(profile.cwd, Some(PathBuf::from("/tmp")));
        assert_eq!(profile.accent, Some(0x11_2233));
        assert_eq!(profile.env.get(&os("EMPTY")), Some(&os("")));
        assert_eq!(profile.env.get(&os("EQ")), Some(&os("a=b")));
        let both = profiles("[profiles.x]\nprogram = \"/bin/true\"\nshell = \"/bin/false\"\n");
        assert_eq!(both.get("x").unwrap().program, Some(os("/bin/true")));
    }

    #[test]
    fn missing_profiles_table_is_empty_and_bad_shapes_fail() {
        assert!(
            LaunchProfiles::from_table(&table("version = 1\n"))
                .unwrap()
                .is_empty()
        );
        assert!(LaunchProfiles::from_table(&table("profiles = 3\n")).is_err());
        assert!(LaunchProfiles::from_table(&table("[profiles.work]\nprogram = 3\n")).is_err());
        assert!(matches!(
            LaunchProfiles::from_table(&table("[profiles]\nwork = \"/bin/sh\"\n")).unwrap_err(),
            LaunchError::InvalidProfile { .. }
        ));
        assert!(matches!(
            LaunchProfiles::from_table(&table("[profiles.\"bad name\"]\n")).unwrap_err(),
            LaunchError::InvalidProfileName { .. }
        ));
    }

    #[test]
    fn profile_errors_never_echo_values() {
        let text = "[profiles.x.env]\nSECRET_TOKEN = 424242\n";
        let error = LaunchProfiles::from_table(&table(text)).unwrap_err();
        assert!(!error.to_string().contains("424242"), "{error}");
        assert!(!format!("{error:?}").contains("424242"), "{error:?}");
        let text = "[profiles.x]\nargs = [\"s3cr3t\", 9]\n";
        let error = LaunchProfiles::from_table(&table(text)).unwrap_err();
        assert!(!error.to_string().contains("s3cr3t"), "{error}");
        let text = "[profiles.x.env]\n\"BAD=KEY\" = \"s3cr3t\"\n";
        let error = LaunchProfiles::from_table(&table(text)).unwrap_err();
        assert!(!error.to_string().contains("s3cr3t"), "{error}");
        assert!(matches!(error, LaunchError::InvalidProfile { .. }));
    }

    #[test]
    fn bad_profile_field_values_fail_the_parse() {
        for text in [
            "[profiles.x]\nfont_size = \"big\"\n",
            "[profiles.x]\nfont_size = 999\n",
            "[profiles.x]\nfont_family = \"\"\n",
            "[profiles.x]\npalette = \"sepia\"\n",
            "[profiles.x]\naccent = \"#xyz\"\n",
            "[profiles.x]\naccent = 999999999\n",
            "[profiles.x]\nargs = \"-l\"\n",
            "[profiles.x]\nenv = [\"A=1\"]\n",
            "[profiles.x]\ntarget = \"has space\"\n",
        ] {
            assert!(
                LaunchProfiles::from_table(&table(text)).is_err(),
                "accepted bad profile: {text}"
            );
        }
    }

    #[test]
    fn known_targets_parse_and_unknown_targets_are_rejected() {
        let profiles = profiles("[profiles.ssh]\ntarget = \"ssh:box\"\n");
        let spec = profiles.spec_for("ssh").unwrap();
        assert_eq!(
            spec.target,
            LaunchTarget::Chain(vec![TargetLayer::Ssh {
                destination: "box".into()
            }])
        );
        assert_eq!(spec.target.name(), "ssh:box");
        let dir = TestDir::new("named-target");
        let unknown = LaunchSpec {
            target: LaunchTarget::from_name("future:box").unwrap(),
            ..Default::default()
        };
        assert_eq!(
            unknown.resolve(&ctx(dir.path())).unwrap_err(),
            LaunchError::UnsupportedTarget {
                target: "future:box".to_owned()
            }
        );
        assert_eq!(
            LaunchTarget::from_name("local").unwrap(),
            LaunchTarget::Local
        );
        assert!(LaunchTarget::from_name("").is_err());
    }

    #[test]
    fn remote_targets_resolve_to_the_local_client_without_losing_the_payload() {
        let dir = TestDir::new("remote-target");
        let bin = dir.make_dir("bin");
        dir.make_executable("bin/ssh");
        let live = dir.make_dir("live");
        let mut context = ctx(dir.path());
        context.path_search = Some(bin.into_os_string());
        let spec = LaunchSpec {
            program: Some(os("/bin/sh")),
            args: vec![os("-l"), os("two words")],
            target: LaunchTarget::ssh("host"),
            ..Default::default()
        };
        let resolved = spec.resolve(&context).unwrap();
        assert_eq!(resolved.program, "ssh");
        assert_eq!(resolved.args[0], "-t");
        assert_eq!(resolved.args[1], "host");
        assert!(resolved.args[2].to_string_lossy().contains("'/bin/sh'"));
        assert_eq!(resolved.payload.program, Some(os("/bin/sh")));
        assert_eq!(resolved.payload.args, vec![os("-l"), os("two words")]);
        let inherited = resolved.new_tab_spec(Some(&live));
        assert_eq!(inherited.target, LaunchTarget::ssh("host"));
        assert_eq!(inherited.cwd, None);
        assert_eq!(inherited.program, Some(os("/bin/sh")));
        assert_eq!(inherited.args, vec![os("-l"), os("two words")]);
    }

    #[test]
    fn remote_targets_reject_host_paths_and_environment_values() {
        let dir = TestDir::new("remote-unsupported");
        let context = ctx(dir.path());
        let base = LaunchSpec {
            target: LaunchTarget::ssh("host"),
            ..Default::default()
        };
        let with_cwd = LaunchSpec {
            cwd: Some(dir.path().to_path_buf()),
            ..base.clone()
        };
        assert!(matches!(
            with_cwd.resolve(&context).unwrap_err(),
            LaunchError::UnsupportedTargetFeature {
                feature: "working directories",
                ..
            }
        ));
        let mut with_env = base.clone();
        with_env.env.insert(os("SECRET_TOKEN"), os("secret-value"));
        assert!(matches!(
            with_env.resolve(&context).unwrap_err(),
            LaunchError::UnsupportedTargetFeature {
                feature: "environment overrides",
                ..
            }
        ));
        let mut missing = ctx(dir.path());
        missing.path_search = Some(os("/nonexistent"));
        assert_eq!(
            base.resolve(&missing).unwrap_err(),
            LaunchError::MissingBinary { program: os("ssh") }
        );
    }

    #[test]
    fn remote_client_lookup_follows_the_launch_path() {
        let dir = TestDir::new("remote-client-path");
        dir.make_executable("tools/ssh");
        let inherited = dir.make_dir("inherited");
        dir.make_executable("inherited/ssh");
        let mut context = ctx(dir.path());
        context.path_search = Some(inherited.into_os_string());
        let spec = LaunchSpec {
            target: LaunchTarget::ssh("host"),
            env: BTreeMap::from([(OsString::from("PATH"), os("tools"))]),
            ..Default::default()
        };
        let resolved = spec.resolve(&context).unwrap();
        assert_eq!(resolved.program, "ssh");
        assert_eq!(
            resolved.env.get(&OsString::from("PATH")).cloned(),
            Some(os("tools"))
        );

        let empty_path = LaunchSpec {
            target: LaunchTarget::ssh("host"),
            env: BTreeMap::from([(OsString::from("PATH"), OsString::new())]),
            ..Default::default()
        };
        dir.make_executable("ssh");
        assert!(empty_path.resolve(&context).is_ok());
    }

    #[test]
    fn spec_syntax_validation_rejects_bad_values() {
        let base = LaunchSpec {
            program: Some(os("")),
            ..Default::default()
        };
        let mut spec = base.clone();
        assert!(matches!(spec.validate(), Err(LaunchError::Invalid { .. })));
        spec.program = Some(OsString::from("bad\0prog"));
        assert!(spec.validate().is_err());
        spec.program = Some(os("/bin/sh"));
        spec.args = vec![OsString::from("topsecret\0part")];
        let error = spec.validate().unwrap_err();
        assert!(!error.to_string().contains("topsecret"), "{error}");
        spec.args = vec![os(""), os("-leading-dash"), os("héllo")];
        assert!(spec.validate().is_ok());
        spec.cwd = Some(PathBuf::from(""));
        assert!(spec.validate().is_err());
        spec.cwd = None;
        spec.font_family = Some("  Mono".to_owned());
        assert!(spec.validate().is_err());
        spec.font_family = Some("x".repeat(129));
        assert!(spec.validate().is_err());
        spec.font_family = Some("Mono\u{7}".to_owned());
        assert!(spec.validate().is_err());
        spec.font_family = Some("Mono".to_owned());
        for bad_size in [5.9, 72.1, f32::NAN, f32::INFINITY] {
            spec.font_size = Some(bad_size);
            assert!(spec.validate().is_err(), "{bad_size}");
        }
        spec.font_size = Some(6.0);
        assert!(spec.validate().is_ok());
        spec.font_size = Some(72.0);
        assert!(spec.validate().is_ok());
        spec.accent = Some(0x0100_0000);
        assert!(spec.validate().is_err());
        spec.accent = None;
        spec.env.insert(os("A=B"), os("v"));
        assert!(spec.validate().is_err());
        spec.env.clear();
        spec.env.insert(os("GOOD"), OsString::from("sec\0ret"));
        let error = spec.validate().unwrap_err();
        assert!(!error.to_string().contains("sec"), "{error}");
        spec.env.clear();
        spec.target = LaunchTarget::named("");
        assert!(spec.validate().is_err());
        spec.target = LaunchTarget::Local;
        spec.profile_name = Some("bad name".to_owned());
        assert!(matches!(
            spec.validate(),
            Err(LaunchError::InvalidProfileName { .. })
        ));
    }

    #[test]
    fn default_shell_fallbacks_resolve() {
        let dir = TestDir::new("default-shell");
        let fake = dir.make_executable("my-shell");
        let mut context = ctx(dir.path());
        context.default_shell = Some(fake.clone().into_os_string());
        let resolved = LaunchSpec::default().resolve(&context).unwrap();
        assert_eq!(resolved.program, fake.as_os_str());
        assert_eq!(resolved.cwd, dir.canonical("."));
        context.default_shell = None;
        let resolved = LaunchSpec::default().resolve(&context).unwrap();
        assert_eq!(resolved.program, os(DEFAULT_SHELL));
    }

    #[test]
    fn bare_program_name_uses_path_search() {
        let dir = TestDir::new("path-search");
        let bin = dir.make_dir("bin");
        dir.make_executable("bin/fake-shell");
        let mut context = ctx(dir.path());
        context.path_search = Some(bin.clone().into_os_string());
        let spec = LaunchSpec {
            program: Some(os("fake-shell")),
            ..Default::default()
        };
        let resolved = spec.resolve(&context).unwrap();
        assert_eq!(resolved.program, os("fake-shell"));
        assert_eq!(resolved.argv()[0], os("fake-shell"));
        context.path_search = Some(os("/nonexistent"));
        assert_eq!(
            spec.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary {
                program: os("fake-shell")
            }
        );
    }

    #[test]
    fn launch_env_path_overrides_the_inherited_search_path() {
        let dir = TestDir::new("env-path-override");
        let bin = dir.make_dir("bin");
        dir.make_executable("bin/profile-shell");
        let other = dir.make_dir("other");
        dir.make_executable("other/inherited-shell");
        let mut context = ctx(dir.path());
        context.path_search = Some(other.into_os_string());
        let path = BTreeMap::from([(OsString::from("PATH"), bin.clone().into_os_string())]);
        let spec = LaunchSpec {
            program: Some(os("profile-shell")),
            env: path.clone(),
            ..Default::default()
        };
        let resolved = spec.resolve(&context).unwrap();
        assert_eq!(resolved.program, os("profile-shell"));
        assert_eq!(
            resolved.env.get(&OsString::from("PATH")).cloned(),
            Some(bin.into_os_string())
        );

        // The inherited path stays out of the search when the launch
        // environment sets PATH.
        let inherited_only = LaunchSpec {
            program: Some(os("inherited-shell")),
            env: path,
            ..Default::default()
        };
        assert_eq!(
            inherited_only.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary {
                program: os("inherited-shell")
            }
        );
    }

    #[test]
    fn empty_launch_path_searches_only_the_child_directory() {
        let dir = TestDir::new("empty-env-path");
        let work = dir.make_dir("work");
        dir.make_executable("work/local-shell");
        let bin = dir.make_dir("bin");
        dir.make_executable("bin/inherited-shell");
        let mut context = ctx(dir.path());
        context.path_search = Some(bin.into_os_string());
        let path = BTreeMap::from([(OsString::from("PATH"), OsString::new())]);
        let spec = LaunchSpec {
            program: Some(os("local-shell")),
            cwd: Some(work.clone()),
            env: path.clone(),
            ..Default::default()
        };
        let resolved = spec.resolve(&context).unwrap();
        assert_eq!(resolved.cwd, dir.canonical("work"));
        let inherited = LaunchSpec {
            program: Some(os("inherited-shell")),
            cwd: Some(work),
            env: path,
            ..Default::default()
        };
        assert_eq!(
            inherited.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary {
                program: os("inherited-shell")
            }
        );
    }

    #[test]
    fn relative_launch_path_entries_use_the_child_directory() {
        let dir = TestDir::new("relative-env-path");
        let work = dir.make_dir("work");
        dir.make_executable("work/tools/child-shell");
        dir.make_executable("tools/parent-shell");
        let mut context = ctx(dir.path());
        context.path_search = Some(os("/nonexistent"));
        let path = BTreeMap::from([(OsString::from("PATH"), os("tools"))]);
        let spec = LaunchSpec {
            program: Some(os("child-shell")),
            cwd: Some(work.clone()),
            env: path.clone(),
            ..Default::default()
        };
        assert!(spec.resolve(&context).is_ok());
        // A program that only exists beside the parent directory stays
        // missing. The relative entry belongs to the child directory.
        let parent_only = LaunchSpec {
            program: Some(os("parent-shell")),
            cwd: Some(work),
            env: path,
            ..Default::default()
        };
        assert_eq!(
            parent_only.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary {
                program: os("parent-shell")
            }
        );
    }

    #[test]
    fn missing_and_non_executable_programs_fail() {
        let dir = TestDir::new("missing-binary");
        let context = ctx(dir.path());
        let missing = LaunchSpec {
            program: Some(os("/definitely/missing/rterm-nope")),
            ..Default::default()
        };
        assert!(matches!(
            missing.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary { .. }
        ));
        let plain = dir.make_file("plain");
        let plain_spec = LaunchSpec {
            program: Some(plain.into_os_string()),
            ..Default::default()
        };
        assert!(matches!(
            plain_spec.resolve(&context).unwrap_err(),
            LaunchError::MissingBinary { .. }
        ));
        let tool = dir.make_executable("tools/tool");
        let relative = LaunchSpec {
            program: Some(os("tools/tool")),
            cwd: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        assert!(relative.resolve(&context).is_ok());
        assert!(tool.is_file());
    }

    #[test]
    fn working_directory_precedence_and_fallbacks() {
        let dir = TestDir::new("cwd-precedence");
        dir.make_dir("a");
        dir.make_dir("b");
        dir.make_dir("c");
        let mut context = ctx(&dir.path().join("c"));
        context.inherited_cwd = Some(dir.path().join("b"));
        let spec_a = LaunchSpec {
            cwd: Some(dir.path().join("a")),
            ..Default::default()
        };
        assert_eq!(spec_a.resolve(&context).unwrap().cwd, dir.canonical("a"));
        let spec = LaunchSpec::default();
        assert_eq!(spec.resolve(&context).unwrap().cwd, dir.canonical("b"));
        context.inherited_cwd = Some(dir.path().join("gone"));
        assert_eq!(spec.resolve(&context).unwrap().cwd, dir.canonical("c"));
        context.inherited_cwd = None;
        assert_eq!(spec.resolve(&context).unwrap().cwd, dir.canonical("c"));
    }

    #[test]
    fn relative_and_tilde_directories_resolve() {
        let dir = TestDir::new("cwd-relative");
        dir.make_dir("base/sub");
        dir.make_dir("home/proj");
        let mut context = ctx(&dir.path().join("base"));
        context.home_dir = Some(dir.path().join("home"));
        let sub = LaunchSpec {
            cwd: Some(PathBuf::from("sub")),
            ..Default::default()
        };
        assert_eq!(
            sub.resolve(&context).unwrap().cwd,
            dir.canonical("base/sub")
        );
        let proj = LaunchSpec {
            cwd: Some(PathBuf::from("~/proj")),
            ..Default::default()
        };
        assert_eq!(
            proj.resolve(&context).unwrap().cwd,
            dir.canonical("home/proj")
        );
        let home = LaunchSpec {
            cwd: Some(PathBuf::from("~")),
            ..Default::default()
        };
        assert_eq!(home.resolve(&context).unwrap().cwd, dir.canonical("home"));
    }

    #[test]
    fn invalid_directories_fail_without_fallback() {
        let dir = TestDir::new("cwd-invalid");
        dir.make_file("afile");
        let context = ctx(dir.path());
        for candidate in ["missing", "afile"] {
            let spec = LaunchSpec {
                cwd: Some(dir.path().join(candidate)),
                ..Default::default()
            };
            assert!(matches!(
                spec.resolve(&context).unwrap_err(),
                LaunchError::InvalidDirectory { .. }
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directory_resolves_to_its_target() {
        let dir = TestDir::new("cwd-symlink");
        dir.make_dir("real");
        std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).unwrap();
        let spec = LaunchSpec {
            cwd: Some(dir.path().join("link")),
            ..Default::default()
        };
        assert_eq!(
            spec.resolve(&ctx(dir.path())).unwrap().cwd,
            dir.canonical("real")
        );
    }

    #[test]
    fn command_carries_literal_argv_cwd_and_env() {
        let dir = TestDir::new("command");
        let exe = dir.make_executable("prog");
        let work = dir.make_dir("work");
        let mut spec = LaunchSpec {
            program: Some(exe.clone().into_os_string()),
            args: vec![os("-c"), os("echo hi"), os("")],
            cwd: Some(work.clone()),
            ..Default::default()
        };
        spec.env.insert(os("RTERM_TEST_VALUE"), os("present"));
        let resolved = spec.resolve(&ctx(dir.path())).unwrap();
        assert_eq!(
            resolved.argv(),
            vec![exe.as_os_str().to_owned(), os("-c"), os("echo hi"), os("")]
        );
        let command = resolved.command();
        assert_eq!(command.get_program(), exe.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                os("-c").as_os_str(),
                os("echo hi").as_os_str(),
                os("").as_os_str()
            ]
        );
        assert_eq!(
            command.get_current_dir(),
            Some(work.canonicalize().unwrap().as_path())
        );
        let envs: Vec<(String, Option<String>)> = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&(
            os("RTERM_TEST_VALUE").to_string_lossy().into_owned(),
            Some("present".to_owned())
        )));
    }

    #[test]
    fn debug_output_redacts_values_but_keeps_keys() {
        let mut spec = LaunchSpec {
            program: Some(os("/bin/sh")),
            args: vec![os("hidden-argument")],
            ..Default::default()
        };
        spec.env.insert(os("SECRET_TOKEN"), os("hidden-value"));
        let shown = format!("{spec:?}");
        assert!(!shown.contains("hidden-argument"), "{shown}");
        assert!(!shown.contains("hidden-value"), "{shown}");
        assert!(shown.contains("SECRET_TOKEN"), "{shown}");
        assert!(shown.contains("arg_count"), "{shown}");
    }

    #[test]
    fn env_overlay_merges_per_key() {
        let dir = TestDir::new("env-overlay");
        let exe = dir.make_executable("prog");
        let mut spec = LaunchSpec {
            program: Some(exe.into_os_string()),
            ..Default::default()
        };
        spec.env.insert(os("A"), os("1"));
        spec.env.insert(os("B"), os("2"));
        let mut extra = BTreeMap::new();
        extra.insert(os("B"), os("3"));
        extra.insert(os("C"), os("4"));
        spec.overlay_env(&extra);
        let resolved = spec.resolve(&ctx(dir.path())).unwrap();
        assert_eq!(resolved.env.get(&os("A")), Some(&os("1")));
        assert_eq!(resolved.env.get(&os("B")), Some(&os("3")));
        assert_eq!(resolved.env.get(&os("C")), Some(&os("4")));
    }

    #[test]
    fn new_tab_spec_inherits_session_and_live_directory() {
        let dir = TestDir::new("new-tab");
        let exe = dir.make_executable("prog");
        let start = dir.make_dir("start");
        let live = dir.make_dir("live");
        let mut spec = LaunchSpec {
            profile_name: Some("work".to_owned()),
            program: Some(exe.clone().into_os_string()),
            args: vec![os("-l")],
            cwd: Some(start),
            font_family: Some("Mono".to_owned()),
            font_size: Some(18.0),
            palette: Some(PaletteChoice::Dark),
            accent: Some(0x112233),
            ..Default::default()
        };
        spec.env.insert(os("EDITOR"), os("nvim"));
        let resolved = spec.resolve(&ctx(dir.path())).unwrap();
        let inherited = resolved.new_tab_spec(Some(&live));
        assert_eq!(inherited.program, Some(exe.as_os_str().to_owned()));
        assert_eq!(inherited.args, vec![os("-l")]);
        assert_eq!(inherited.cwd, Some(live.clone()));
        assert_eq!(inherited.font_size, Some(18.0));
        assert_eq!(inherited.palette, Some(PaletteChoice::Dark));
        assert_eq!(inherited.accent, Some(0x112233));
        assert_eq!(inherited.env.get(&os("EDITOR")), Some(&os("nvim")));
        assert_eq!(inherited.profile_name.as_deref(), Some("work"));
        let again = inherited.resolve(&ctx(dir.path())).unwrap();
        assert_eq!(again.cwd, live.canonicalize().unwrap());
        let kept = resolved.new_tab_spec(None);
        assert_eq!(kept.cwd, Some(dir.canonical("start")));
        let from_spec = spec.inherit_for_new_tab(Some(&live));
        assert_eq!(from_spec.cwd, Some(live));
    }

    #[test]
    fn resolve_launch_selects_default_then_cli_profile() {
        let dir = TestDir::new("resolve-selection");
        let work_exe = dir.make_executable("work-shell");
        let dev_exe = dir.make_executable("dev-shell");
        let text = format!(
            "[profiles.work]\nprogram = {:?}\n[profiles.dev]\nprogram = {:?}\n",
            work_exe.to_string_lossy(),
            dev_exe.to_string_lossy()
        );
        let profiles = profiles(&text);
        assert_eq!(profiles.names().collect::<Vec<_>>(), ["dev", "work"]);
        let empty = CliLaunch::default();
        let resolved = resolve_launch(&empty, &profiles, Some("work"), &ctx(dir.path())).unwrap();
        assert_eq!(resolved.profile_name.as_deref(), Some("work"));
        assert_eq!(resolved.program, work_exe.as_os_str());
        let cli = parse_launch(vec![os("--profile"), os("dev")]);
        let resolved = resolve_launch(&cli, &profiles, Some("work"), &ctx(dir.path())).unwrap();
        assert_eq!(resolved.profile_name.as_deref(), Some("dev"));
        assert_eq!(resolved.program, dev_exe.as_os_str());
        let cli = parse_launch(vec![os("--profile"), os("missing")]);
        assert_eq!(
            resolve_launch(&cli, &profiles, None, &ctx(dir.path())).unwrap_err(),
            LaunchError::UnknownProfile {
                name: "missing".to_owned()
            }
        );
        assert_eq!(
            resolve_launch(
                &empty,
                &LaunchProfiles::default(),
                Some("work"),
                &ctx(dir.path())
            )
            .unwrap_err(),
            LaunchError::UnknownProfile {
                name: "work".to_owned()
            }
        );
    }

    #[test]
    fn cli_target_overrides_the_profile_target() {
        let dir = TestDir::new("target-selection");
        let bin = dir.make_dir("bin");
        dir.make_executable("bin/ssh");
        let mut context = ctx(dir.path());
        context.path_search = Some(bin.into_os_string());
        let profiles = profiles("[profiles.work]\ntarget = \"ssh:profile-host\"\n");
        let resolved =
            resolve_launch(&CliLaunch::default(), &profiles, Some("work"), &context).unwrap();
        assert_eq!(resolved.target, LaunchTarget::ssh("profile-host"));

        let cli = parse_launch(vec![os("--target"), os("ssh:cli-host")]);
        let resolved = resolve_launch(&cli, &profiles, Some("work"), &context).unwrap();
        assert_eq!(resolved.target, LaunchTarget::ssh("cli-host"));
    }

    #[test]
    fn cli_execute_and_directory_override_the_profile() {
        let dir = TestDir::new("cli-override");
        let profile_dir = dir.make_dir("profile-dir");
        let cli_dir = dir.make_dir("cli-dir");
        let text = format!(
            "[profiles.work]\nprogram = \"/bin/sh\"\nargs = [\"-l\"]\ncwd = {:?}\n",
            profile_dir.to_string_lossy()
        );
        let profiles = profiles(&text);
        let echo_exe = dir.make_executable("echo-tool");
        let cli = parse_launch(vec![
            os("-e"),
            echo_exe.clone().into_os_string(),
            os("hello world"),
            os(""),
        ]);
        let resolved = resolve_launch(&cli, &profiles, Some("work"), &ctx(dir.path())).unwrap();
        assert_eq!(resolved.program, echo_exe.as_os_str());
        assert_eq!(resolved.args, vec![os("hello world"), os("")]);
        assert_eq!(resolved.cwd, profile_dir.canonicalize().unwrap());
        let cli = parse_launch(vec![cli_dir.clone().into_os_string()]);
        let resolved = resolve_launch(&cli, &profiles, Some("work"), &ctx(dir.path())).unwrap();
        assert_eq!(resolved.program, os("/bin/sh"));
        assert_eq!(resolved.args, vec![os("-l")]);
        assert_eq!(resolved.cwd, cli_dir.canonicalize().unwrap());
    }

    #[test]
    fn profiles_load_from_loaded_settings() {
        let dir = TestDir::new("loaded-settings");
        let settings = Settings {
            default_profile: Some("work".to_owned()),
            ..Default::default()
        };
        let loaded = crate::settings::LoadedSettings {
            settings,
            table: table("[profiles.work]\nprogram = \"/bin/sh\"\n"),
        };
        let profiles = LaunchProfiles::from_loaded_settings(&loaded).unwrap();
        assert!(profiles.contains("work"));
        let resolved = resolve_launch(
            &CliLaunch::default(),
            &profiles,
            loaded.settings.default_profile.as_deref(),
            &ctx(dir.path()),
        )
        .unwrap();
        assert_eq!(resolved.profile_name.as_deref(), Some("work"));
        assert_eq!(resolved.program, os("/bin/sh"));
    }

    #[test]
    fn usage_covers_the_grammar() {
        for needle in [
            "rterm [DIRECTORY]",
            "-e PROGRAM",
            "--profile",
            "--target",
            "--working-directory",
            "--toggle",
        ] {
            assert!(USAGE.contains(needle), "USAGE lacks {needle}");
        }
    }
}
