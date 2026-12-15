//! File storage for settings.
//!
//! The file is `$XDG_CONFIG_HOME/rterm/config.toml`, with the usual
//! `$HOME/.config` fallback. `RTERM_CONFIG` overrides the full path.
//! A relative `XDG_CONFIG_HOME` is ignored, per the XDG spec.
//!
//! Precedence, highest first: environment overrides, file values,
//! built-in defaults. Launch profiles are not merged here. Profile
//! values stay in the file for the launch-profile work to read.
//!
//! Writes preserve unknown keys and unknown subkeys as values.
//! The `toml` crate keeps values. It does not keep comments or the
//! author's formatting. A save may reorder keys.
//!
//! Writes are atomic. The writer takes an advisory lock, re-reads
//! the latest file, writes a temp file in the same directory,
//! syncs it, sets the old file mode (or `0600` for a new file),
//! renames it over the target, and syncs the directory. A file
//! with no owner write bit is rejected and left unchanged.

use super::types::{
    AnsiPalette, KeyBindingAction, NotifyPolicy, PaletteChoice, ResetTarget, SETTINGS_VERSION,
    Settings, SettingsError, SettingsUpdate, parse_keystroke,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A loaded config file: typed settings plus the raw table.
///
/// The raw table holds unknown keys and profiles. Writers start
/// from this table so a save does not drop keys this version
/// does not understand.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedSettings {
    /// Settings from the file, without environment overrides.
    pub settings: Settings,
    /// The whole TOML document as a table.
    pub table: toml::Table,
}

impl LoadedSettings {
    /// Defaults for a missing or unreadable config file.
    ///
    /// The table holds only `version = 1`. Callers use this when
    /// the terminal must still start after a config error.
    pub fn defaults() -> Self {
        let mut table = toml::Table::new();
        table.insert("version".to_owned(), toml::Value::Integer(SETTINGS_VERSION));
        Self {
            settings: Settings::default(),
            table,
        }
    }
}

/// Resolves the default config path from the environment.
///
/// Order: `RTERM_CONFIG`, then `$XDG_CONFIG_HOME/rterm/config.toml`
/// for an absolute `XDG_CONFIG_HOME`, then
/// `$HOME/.config/rterm/config.toml`. Returns `None` when no
/// value resolves. Empty values count as unset.
pub fn default_config_path() -> Option<PathBuf> {
    if let Some(path) = non_empty_env("RTERM_CONFIG") {
        return Some(PathBuf::from(path));
    }
    if let Some(xdg) = non_empty_env("XDG_CONFIG_HOME") {
        let xdg = PathBuf::from(xdg);
        if xdg.is_absolute() {
            return Some(xdg.join("rterm").join("config.toml"));
        }
    }
    if let Some(home) = non_empty_env("HOME") {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("rterm")
                .join("config.toml"),
        );
    }
    None
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Reads the process environment. This never fails.
pub fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

/// File access for one config path.
///
/// Tests and embedders pass an explicit path. App code can use
/// [`SettingsStore::default_store`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    /// Creates a store for an explicit config path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Creates a store at [`default_config_path`], if it resolves.
    pub fn default_store() -> Option<Self> {
        default_config_path().map(Self::new)
    }

    /// Returns the config path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads settings with process environment overrides.
    ///
    /// A missing file loads as defaults with overrides applied.
    /// An invalid file returns an error. It never falls back to
    /// partial values.
    pub fn load(&self) -> Result<Settings, SettingsError> {
        self.load_with_env(&process_env)
    }

    /// Loads settings with the given environment lookup.
    ///
    /// The lookup receives `RTERM_UI_FONT`, `RTERM_FONT`, and
    /// `RTERM_STATUS`. Tests pass a fixed map through this hook.
    pub fn load_with_env(
        &self,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Settings, SettingsError> {
        Ok(self.load_file()?.settings.with_env_overrides(env))
    }

    /// Loads the raw file without environment overrides.
    ///
    /// A missing file gives defaults and a table with only
    /// `version = 1`. The returned table keeps unknown keys.
    pub fn load_file(&self) -> Result<LoadedSettings, SettingsError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => loaded_from_text(&text, &self.path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(LoadedSettings::defaults()),
            Err(error) => Err(SettingsError::io(&self.path, &error)),
        }
    }

    /// Validates and writes all known settings, keeping unknown keys.
    ///
    /// The writer re-reads the latest file under a lock first.
    /// An invalid existing file stops the save. Nothing is written.
    /// Returns the effective settings, with process environment
    /// overrides applied.
    pub fn save(&self, settings: &Settings) -> Result<Settings, SettingsError> {
        settings.validate()?;
        self.apply_with_env(&process_env, |table| rewrite_known(table, settings))
    }

    /// Applies one per-setting change.
    ///
    /// The writer re-reads the latest file under a lock, changes
    /// one key, validates the result, and writes it back. Invalid
    /// updates and invalid existing files change nothing.
    /// Returns the effective settings, with process overrides.
    pub fn apply_update(&self, update: &SettingsUpdate) -> Result<Settings, SettingsError> {
        self.apply_with_env(&process_env, |table| apply_update(table, update))
    }

    /// Applies a batch of updates under one lock and one write.
    pub fn apply_updates(&self, updates: &[SettingsUpdate]) -> Result<Settings, SettingsError> {
        self.apply_with_env(&process_env, |table| {
            for update in updates {
                apply_update(table, update)?;
            }
            Ok(())
        })
    }

    /// Removes every known setting. Unknown keys and profiles stay.
    pub fn reset(&self) -> Result<Settings, SettingsError> {
        self.apply_update(&SettingsUpdate::Reset(ResetTarget::All))
    }

    pub(crate) fn apply_update_with_env(
        &self,
        update: &SettingsUpdate,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Settings, SettingsError> {
        self.apply_with_env(env, |table| apply_update(table, update))
    }

    fn apply_with_env(
        &self,
        env: &dyn Fn(&str) -> Option<String>,
        change: impl FnOnce(&mut toml::Table) -> Result<(), SettingsError>,
    ) -> Result<Settings, SettingsError> {
        // A missing parent is created only on the write path.
        // Loads never create directories.
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| SettingsError::io(parent, &e))?;
        }
        let _lock = FileLock::acquire(&self.path)?;
        let mut loaded = self.load_file()?;
        change(&mut loaded.table)?;
        loaded
            .table
            .insert("version".to_owned(), toml::Value::Integer(SETTINGS_VERSION));
        let candidate = settings_from_table(&loaded.table, &self.path)?;
        check_default_profile(&loaded.table, &candidate)?;
        let text = serialize_table(&loaded.table, &self.path)?;
        write_atomic(&self.path, text.as_bytes())?;
        Ok(candidate.with_env_overrides(env))
    }
}

/// Holds an advisory lock on `<config>.lock`.
///
/// The lock lives in the same directory as the config. It uses
/// `flock(2)` on its own file description, so threads and
/// processes using different stores still exclude each other.
struct FileLock {
    file: File,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, SettingsError> {
        let lock_path = lock_path_for(path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|e| SettingsError::io(&lock_path, &e))?;
        // `flock` can return EINTR. Retry until it succeeds.
        loop {
            let result =
                unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&file), libc::LOCK_EX) };
            if result == 0 {
                return Ok(Self { file });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(SettingsError::io(&lock_path, &error));
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(
                std::os::unix::io::AsRawFd::as_raw_fd(&self.file),
                libc::LOCK_UN,
            );
        }
    }
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".lock");
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

/// Writes bytes with a temp file, a sync, and a rename.
///
/// An existing file keeps its mode. A mode with no owner write
/// bit is rejected before any temp file is created. A new file
/// gets mode `0600`. The rename replaces a symlink itself.
/// It does not follow the symlink to its target.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), SettingsError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let existing_mode = match fs::metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(SettingsError::io(
                    path,
                    &io::Error::new(io::ErrorKind::InvalidInput, "config path is a directory"),
                ));
            }
            let mode = metadata.permissions().mode() & 0o7777;
            if mode & 0o200 == 0 {
                return Err(SettingsError::PermissionDenied {
                    path: path.to_path_buf(),
                });
            }
            Some(mode)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(SettingsError::io(path, &error)),
    };

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config.toml".to_owned());
    let mut temp_path = PathBuf::new();
    let mut temp_file = None;
    for _ in 0..100 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        temp_path = parent.join(format!(".{file_name}.tmp-{}-{counter}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp_path)
        {
            Ok(file) => {
                temp_file = Some(file);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(SettingsError::io(&temp_path, &error)),
        }
    }
    let Some(mut temp_file) = temp_file else {
        return Err(SettingsError::io(
            path,
            &io::Error::new(io::ErrorKind::AlreadyExists, "cannot create a temp file"),
        ));
    };
    let finish = |result: io::Result<()>| -> Result<(), SettingsError> {
        match result {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                Err(SettingsError::io(&temp_path, &error))
            }
        }
    };
    finish(temp_file.write_all(bytes))?;
    if let Some(mode) = existing_mode {
        finish(temp_file.set_permissions(fs::Permissions::from_mode(mode)))?;
    }
    finish(temp_file.sync_all())?;
    drop(temp_file);
    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(SettingsError::io(path, &error));
    }
    // Make the rename itself durable. A failure here is not
    // reported. The file content is already correct on this host.
    if let Ok(directory) = File::open(&parent) {
        let _ = directory.sync_all();
    }
    Ok(())
}

fn serialize_table(table: &toml::Table, path: &Path) -> Result<String, SettingsError> {
    let text = toml::to_string(table).map_err(|e| SettingsError::Parse {
        path: path.to_path_buf(),
        message: format!("cannot serialize settings: {e}"),
    })?;
    Ok(if text.ends_with('\n') {
        text
    } else {
        format!("{text}\n")
    })
}

fn loaded_from_text(text: &str, path: &Path) -> Result<LoadedSettings, SettingsError> {
    let table: toml::Table = text
        .parse::<toml::Table>()
        .map_err(|e| SettingsError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
    let settings = settings_from_table(&table, path)?;
    check_default_profile(&table, &settings)?;
    Ok(LoadedSettings { settings, table })
}

fn check_default_profile(table: &toml::Table, settings: &Settings) -> Result<(), SettingsError> {
    let Some(name) = &settings.default_profile else {
        return Ok(());
    };
    let exists = table
        .get("profiles")
        .and_then(toml::Value::as_table)
        .is_some_and(|profiles| profiles.contains_key(name));
    if exists {
        Ok(())
    } else {
        Err(SettingsError::UnknownProfile { name: name.clone() })
    }
}

fn parse_error(path: &Path, field: &str, message: String) -> SettingsError {
    SettingsError::Parse {
        path: path.to_path_buf(),
        message: format!("{field}: {message}"),
    }
}

fn type_error(path: &Path, field: &str, expected: &str, value: &toml::Value) -> SettingsError {
    let found = match value {
        toml::Value::String(_) => "string",
        toml::Value::Integer(_) => "integer",
        toml::Value::Float(_) => "float",
        toml::Value::Boolean(_) => "boolean",
        toml::Value::Datetime(_) => "datetime",
        toml::Value::Array(_) => "array",
        toml::Value::Table(_) => "table",
    };
    parse_error(path, field, format!("expected {expected}, found {found}"))
}

fn opt_string(
    table: &toml::Table,
    key: &str,
    field: &str,
    path: &Path,
) -> Result<Option<String>, SettingsError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.clone())),
        Some(value) => Err(type_error(path, field, "string", value)),
    }
}

fn opt_bool(
    table: &toml::Table,
    key: &str,
    field: &str,
    path: &Path,
) -> Result<Option<bool>, SettingsError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(value)) => Ok(Some(*value)),
        Some(value) => Err(type_error(path, field, "boolean", value)),
    }
}

fn opt_u64(
    table: &toml::Table,
    key: &str,
    field: &str,
    path: &Path,
    maximum: u64,
) -> Result<Option<u64>, SettingsError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(value)) => {
            if *value < 0 || (*value as u64) > maximum {
                Err(parse_error(
                    path,
                    field,
                    format!("value {value} is outside 0..={maximum}"),
                ))
            } else {
                Ok(Some(*value as u64))
            }
        }
        Some(value) => Err(type_error(path, field, "integer", value)),
    }
}

fn opt_table<'a>(
    table: &'a toml::Table,
    key: &str,
    field: &str,
    path: &Path,
) -> Result<Option<&'a toml::Table>, SettingsError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Table(inner)) => Ok(Some(inner)),
        Some(value) => Err(type_error(path, field, "table", value)),
    }
}

fn parse_rgb(text: &str, field: &str, path: &Path) -> Result<u32, SettingsError> {
    let digits = text
        .strip_prefix('#')
        .filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
    match digits.and_then(|d| u32::from_str_radix(d, 16).ok()) {
        Some(value) => Ok(value),
        None => Err(parse_error(
            path,
            field,
            format!("colour {text:?} must look like \"#rrggbb\""),
        )),
    }
}

fn format_rgb(value: u32) -> String {
    format!("#{value:06x}")
}

fn palette_from_table(
    base: AnsiPalette,
    table: &toml::Table,
    field: &str,
    path: &Path,
) -> Result<AnsiPalette, SettingsError> {
    let mut palette = base;
    for name in AnsiPalette::COLOR_NAMES {
        if let Some(value) = table.get(name) {
            match value {
                toml::Value::String(text) => {
                    let colour = parse_rgb(text, &format!("{field}.{name}"), path)?;
                    palette.set(name, colour);
                }
                other => {
                    return Err(type_error(
                        path,
                        &format!("{field}.{name}"),
                        "string",
                        other,
                    ));
                }
            }
        }
    }
    Ok(palette)
}

/// Builds typed settings from a table. Missing keys use defaults.
///
/// A missing `version` counts as version 1. Any other version is
/// rejected. Unknown keys are ignored here. They stay in the table.
fn settings_from_table(table: &toml::Table, path: &Path) -> Result<Settings, SettingsError> {
    if let Some(version) = table.get("version") {
        match version {
            toml::Value::Integer(found) if *found == SETTINGS_VERSION => {}
            toml::Value::Integer(found) => {
                return Err(SettingsError::UnsupportedVersion {
                    path: path.to_path_buf(),
                    found: *found,
                });
            }
            other => return Err(type_error(path, "version", "integer 1", other)),
        }
    }

    let mut settings = Settings::default();

    if let Some(font) = opt_table(table, "font", "font", path)? {
        if let Some(ui) = opt_string(font, "ui", "font.ui", path)? {
            settings.font.ui = ui.trim().to_owned();
        }
        if let Some(grid) = opt_string(font, "grid", "font.grid", path)? {
            settings.font.grid = grid.trim().to_owned();
        }
        if let Some(size) = font.get("size") {
            settings.font.size = match size {
                toml::Value::Integer(value) => *value as f32,
                toml::Value::Float(value) => *value as f32,
                other => return Err(type_error(path, "font.size", "number", other)),
            };
        }
        if let Some(value) = opt_bool(font, "ligatures", "font.ligatures", path)? {
            settings.font.ligatures = value;
        }
        if let Some(fallbacks) = font.get("fallbacks") {
            settings.font.fallbacks = match fallbacks {
                toml::Value::Array(items) => {
                    let mut parsed = Vec::with_capacity(items.len());
                    for (index, item) in items.iter().enumerate() {
                        match item {
                            toml::Value::String(text) => parsed.push(text.trim().to_owned()),
                            other => {
                                return Err(type_error(
                                    path,
                                    &format!("font.fallbacks[{index}]"),
                                    "string",
                                    other,
                                ));
                            }
                        }
                    }
                    parsed
                }
                other => {
                    return Err(type_error(
                        path,
                        "font.fallbacks",
                        "array of strings",
                        other,
                    ));
                }
            };
        }
        if let Some(features) = opt_table(font, "features", "font.features", path)? {
            for (tag, value) in features {
                let number = match value {
                    toml::Value::Integer(value) => u32::try_from(*value).ok(),
                    toml::Value::Boolean(value) => Some(u32::from(*value)),
                    _ => None,
                };
                let Some(number) = number else {
                    return Err(type_error(
                        path,
                        &format!("font.features.{tag}"),
                        "integer or boolean",
                        value,
                    ));
                };
                settings.font.features.insert(tag.clone(), number);
            }
        }
    }
    if let Some(value) = opt_bool(table, "high_contrast", "high_contrast", path)? {
        settings.high_contrast = value;
    }
    if let Some(value) = opt_bool(table, "reduce_motion", "reduce_motion", path)? {
        settings.reduce_motion = value;
    }
    if let Some(value) = opt_bool(table, "reduce_transparency", "reduce_transparency", path)? {
        settings.reduce_transparency = value;
    }
    if let Some(value) = opt_bool(table, "error_tint", "error_tint", path)? {
        settings.error_tint = value;
    }
    if let Some(fields) = table.get("status_fields") {
        match fields {
            toml::Value::Array(items) => {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        toml::Value::String(text) => parsed.push(text.clone()),
                        other => {
                            return Err(type_error(
                                path,
                                "status_fields",
                                "array of strings",
                                other,
                            ));
                        }
                    }
                }
                settings.status_fields = parsed;
            }
            other => return Err(type_error(path, "status_fields", "array of strings", other)),
        }
    }
    if let Some(policy) = opt_string(table, "notify_policy", "notify_policy", path)? {
        settings.notify_policy = NotifyPolicy::from_name(&policy).ok_or_else(|| {
            parse_error(
                path,
                "notify_policy",
                format!("unknown policy {policy:?}; use \"off\", \"unfocused\", or \"always\""),
            )
        })?;
    }
    if let Some(value) = opt_u64(
        table,
        "notify_threshold_seconds",
        "notify_threshold_seconds",
        path,
        super::types::MAX_NOTIFY_THRESHOLD_SECONDS,
    )? {
        settings.notify_threshold_seconds = value;
    }
    if let Some(history) = opt_table(table, "history", "history", path)? {
        if let Some(value) = opt_u64(
            history,
            "max_lines",
            "history.max_lines",
            path,
            super::types::MAX_HISTORY_MAX_LINES,
        )? {
            settings.history.max_lines = value;
        }
        if let Some(value) = opt_u64(
            history,
            "max_bytes",
            "history.max_bytes",
            path,
            super::types::MAX_HISTORY_MAX_BYTES,
        )? {
            settings.history.max_bytes = value;
        }
    }
    if let Some(bindings) = opt_table(table, "keybindings", "keybindings", path)? {
        for action in KeyBindingAction::ALL {
            if let Some(text) = opt_string(
                bindings,
                action.name(),
                &format!("keybindings.{}", action.name()),
                path,
            )? {
                let keystroke = parse_keystroke(&text).map_err(|error| match error {
                    SettingsError::Invalid { message, .. } => {
                        parse_error(path, &format!("keybindings.{}", action.name()), message)
                    }
                    other => other,
                })?;
                settings.keybindings.set(action, keystroke);
            }
        }
    }
    if let Some(choice) = opt_string(table, "palette", "palette", path)? {
        settings.palette = PaletteChoice::from_name(&choice).ok_or_else(|| {
            parse_error(
                path,
                "palette",
                format!("unknown palette {choice:?}; use \"dark\", \"light\", or \"custom\""),
            )
        })?;
    }
    if let Some(palettes) = opt_table(table, "palettes", "palettes", path)? {
        if let Some(dark) = opt_table(palettes, "dark", "palettes.dark", path)? {
            settings.dark_palette =
                palette_from_table(AnsiPalette::DARK, dark, "palettes.dark", path)?;
        }
        if let Some(light) = opt_table(palettes, "light", "palettes.light", path)? {
            settings.light_palette =
                palette_from_table(AnsiPalette::LIGHT, light, "palettes.light", path)?;
        }
        if let Some(custom) = opt_table(palettes, "custom", "palettes.custom", path)? {
            settings.custom_palette =
                palette_from_table(AnsiPalette::DARK, custom, "palettes.custom", path)?;
        }
    }
    if let Some(name) = opt_string(table, "default_profile", "default_profile", path)? {
        settings.default_profile = Some(name.trim().to_owned());
    }

    settings.validate().map_err(|error| match error {
        SettingsError::Invalid { field, message } => parse_error(path, &field, message),
        SettingsError::Conflict { .. } => error,
        other => other,
    })?;
    Ok(settings)
}

fn section_mut<'a>(
    table: &'a mut toml::Table,
    name: &str,
) -> Result<&'a mut toml::Table, SettingsError> {
    if !table.contains_key(name) {
        table.insert(name.to_owned(), toml::Value::Table(toml::Table::new()));
    }
    match table.get_mut(name) {
        Some(toml::Value::Table(inner)) => Ok(inner),
        _ => Err(SettingsError::invalid(name, "expected a table")),
    }
}

fn set_top(table: &mut toml::Table, key: &str, value: toml::Value) {
    table.insert(key.to_owned(), value);
}

fn set_in(
    table: &mut toml::Table,
    section: &str,
    key: &str,
    value: toml::Value,
) -> Result<(), SettingsError> {
    section_mut(table, section)?.insert(key.to_owned(), value);
    Ok(())
}

fn palette_table_mut<'a>(
    table: &'a mut toml::Table,
    name: &str,
) -> Result<&'a mut toml::Table, SettingsError> {
    let palettes = section_mut(table, "palettes")?;
    if !palettes.contains_key(name) {
        palettes.insert(name.to_owned(), toml::Value::Table(toml::Table::new()));
    }
    match palettes.get_mut(name) {
        Some(toml::Value::Table(inner)) => Ok(inner),
        _ => Err(SettingsError::invalid(
            format!("palettes.{name}"),
            "expected a table",
        )),
    }
}

fn write_palette(
    table: &mut toml::Table,
    name: &str,
    palette: &AnsiPalette,
) -> Result<(), SettingsError> {
    let target = palette_table_mut(table, name)?;
    for (colour, value) in palette.entries() {
        target.insert(colour.to_owned(), toml::Value::String(format_rgb(value)));
    }
    Ok(())
}

fn remove_from(table: &mut toml::Table, section: &str, key: &str) {
    if let Some(toml::Value::Table(inner)) = table.get_mut(section) {
        inner.remove(key);
    }
}

/// Removes the known colours from one palette table.
///
/// Unknown palette keys stay in the file. An empty table is removed only
/// when it has no unknown keys left.
fn reset_palette(table: &mut toml::Table, name: &str) {
    let Some(toml::Value::Table(palettes)) = table.get_mut("palettes") else {
        return;
    };
    let remove_table = if let Some(toml::Value::Table(palette)) = palettes.get_mut(name) {
        for colour in AnsiPalette::COLOR_NAMES {
            palette.remove(colour);
        }
        palette.is_empty()
    } else {
        false
    };
    if remove_table {
        palettes.remove(name);
    }
}

fn apply_reset(table: &mut toml::Table, target: ResetTarget) {
    match target {
        ResetTarget::All => {
            for key in [
                "high_contrast",
                "reduce_motion",
                "reduce_transparency",
                "status_fields",
                "error_tint",
                "notify_policy",
                "notify_threshold_seconds",
                "palette",
                "default_profile",
            ] {
                table.remove(key);
            }
            for key in ["ui", "grid", "size", "ligatures", "features", "fallbacks"] {
                remove_from(table, "font", key);
            }
            for key in ["max_lines", "max_bytes"] {
                remove_from(table, "history", key);
            }
            for action in KeyBindingAction::ALL {
                remove_from(table, "keybindings", action.name());
            }
            for name in ["dark", "light", "custom"] {
                reset_palette(table, name);
            }
        }
        ResetTarget::FontUi => remove_from(table, "font", "ui"),
        ResetTarget::FontGrid => remove_from(table, "font", "grid"),
        ResetTarget::FontSize => remove_from(table, "font", "size"),
        ResetTarget::FontLigatures => remove_from(table, "font", "ligatures"),
        ResetTarget::FontFeatures => remove_from(table, "font", "features"),
        ResetTarget::FontFallbacks => remove_from(table, "font", "fallbacks"),
        ResetTarget::HighContrast => {
            table.remove("high_contrast");
        }
        ResetTarget::ReduceMotion => {
            table.remove("reduce_motion");
        }
        ResetTarget::ReduceTransparency => {
            table.remove("reduce_transparency");
        }
        ResetTarget::StatusFields => {
            table.remove("status_fields");
        }
        ResetTarget::ErrorTint => {
            table.remove("error_tint");
        }
        ResetTarget::NotifyPolicy => {
            table.remove("notify_policy");
        }
        ResetTarget::NotifyThreshold => {
            table.remove("notify_threshold_seconds");
        }
        ResetTarget::HistoryMaxLines => remove_from(table, "history", "max_lines"),
        ResetTarget::HistoryMaxBytes => remove_from(table, "history", "max_bytes"),
        ResetTarget::KeyBindings => {
            for action in KeyBindingAction::ALL {
                remove_from(table, "keybindings", action.name());
            }
        }
        ResetTarget::KeyBinding(action) => remove_from(table, "keybindings", action.name()),
        ResetTarget::Palette => {
            table.remove("palette");
        }
        ResetTarget::DarkPalette => reset_palette(table, "dark"),
        ResetTarget::LightPalette => reset_palette(table, "light"),
        ResetTarget::CustomPalette => reset_palette(table, "custom"),
        ResetTarget::DefaultProfile => {
            table.remove("default_profile");
        }
    }
}

/// Changes one table for one update. The caller validates after.
fn apply_update(table: &mut toml::Table, update: &SettingsUpdate) -> Result<(), SettingsError> {
    match update {
        SettingsUpdate::SetFontUi(value) => set_in(
            table,
            "font",
            "ui",
            toml::Value::String(value.trim().to_owned()),
        ),
        SettingsUpdate::SetFontGrid(value) => set_in(
            table,
            "font",
            "grid",
            toml::Value::String(value.trim().to_owned()),
        ),
        SettingsUpdate::SetFontSize(value) => {
            set_in(table, "font", "size", toml::Value::Float(f64::from(*value)))
        }
        SettingsUpdate::SetFontLigatures(value) => {
            set_in(table, "font", "ligatures", toml::Value::Boolean(*value))
        }
        SettingsUpdate::SetFontFeatures(features) => {
            let mut values = toml::Table::new();
            for (tag, value) in features {
                values.insert(tag.clone(), toml::Value::Integer(i64::from(*value)));
            }
            set_in(table, "font", "features", toml::Value::Table(values));
            Ok(())
        }
        SettingsUpdate::SetFontFallbacks(fallbacks) => {
            set_in(
                table,
                "font",
                "fallbacks",
                toml::Value::Array(
                    fallbacks
                        .iter()
                        .map(|alias| toml::Value::String(alias.clone()))
                        .collect(),
                ),
            );
            Ok(())
        }
        SettingsUpdate::SetHighContrast(value) => {
            set_top(table, "high_contrast", toml::Value::Boolean(*value));
            Ok(())
        }
        SettingsUpdate::SetReduceMotion(value) => {
            set_top(table, "reduce_motion", toml::Value::Boolean(*value));
            Ok(())
        }
        SettingsUpdate::SetReduceTransparency(value) => {
            set_top(table, "reduce_transparency", toml::Value::Boolean(*value));
            Ok(())
        }
        SettingsUpdate::SetStatusFields(fields) => {
            set_top(
                table,
                "status_fields",
                toml::Value::Array(
                    fields
                        .iter()
                        .map(|f| toml::Value::String(f.clone()))
                        .collect(),
                ),
            );
            Ok(())
        }
        SettingsUpdate::SetErrorTint(value) => {
            set_top(table, "error_tint", toml::Value::Boolean(*value));
            Ok(())
        }
        SettingsUpdate::SetNotifyPolicy(policy) => {
            set_top(
                table,
                "notify_policy",
                toml::Value::String(policy.as_str().to_owned()),
            );
            Ok(())
        }
        SettingsUpdate::SetNotifyThresholdSeconds(value) => {
            set_top(
                table,
                "notify_threshold_seconds",
                toml::Value::Integer(i64::try_from(*value).unwrap_or(i64::MAX)),
            );
            Ok(())
        }
        SettingsUpdate::SetHistoryMaxLines(value) => set_in(
            table,
            "history",
            "max_lines",
            toml::Value::Integer(i64::try_from(*value).unwrap_or(i64::MAX)),
        ),
        SettingsUpdate::SetHistoryMaxBytes(value) => set_in(
            table,
            "history",
            "max_bytes",
            toml::Value::Integer(i64::try_from(*value).unwrap_or(i64::MAX)),
        ),
        SettingsUpdate::SetKeyBinding(action, keystroke) => set_in(
            table,
            "keybindings",
            action.name(),
            toml::Value::String(super::types::keystroke_to_string(keystroke)),
        ),
        SettingsUpdate::SetPalette(choice) => {
            set_top(
                table,
                "palette",
                toml::Value::String(choice.as_str().to_owned()),
            );
            Ok(())
        }
        SettingsUpdate::SetDarkPalette(palette) => write_palette(table, "dark", palette),
        SettingsUpdate::SetLightPalette(palette) => write_palette(table, "light", palette),
        SettingsUpdate::SetCustomPalette(palette) => write_palette(table, "custom", palette),
        SettingsUpdate::SetDefaultProfile(Some(name)) => {
            set_top(
                table,
                "default_profile",
                toml::Value::String(name.trim().to_owned()),
            );
            Ok(())
        }
        SettingsUpdate::SetDefaultProfile(None) => {
            table.remove("default_profile");
            Ok(())
        }
        SettingsUpdate::Reset(target) => {
            apply_reset(table, *target);
            Ok(())
        }
    }
}

/// Replaces every known key with the values from `settings`.
fn rewrite_known(table: &mut toml::Table, settings: &Settings) -> Result<(), SettingsError> {
    apply_reset(table, ResetTarget::All);
    apply_update(table, &SettingsUpdate::SetFontUi(settings.font.ui.clone()))?;
    apply_update(
        table,
        &SettingsUpdate::SetFontGrid(settings.font.grid.clone()),
    )?;
    apply_update(table, &SettingsUpdate::SetFontSize(settings.font.size))?;
    apply_update(
        table,
        &SettingsUpdate::SetFontLigatures(settings.font.ligatures),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetFontFeatures(settings.font.features.clone()),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetFontFallbacks(settings.font.fallbacks.clone()),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetHighContrast(settings.high_contrast),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetReduceMotion(settings.reduce_motion),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetReduceTransparency(settings.reduce_transparency),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetStatusFields(settings.status_fields.clone()),
    )?;
    apply_update(table, &SettingsUpdate::SetErrorTint(settings.error_tint))?;
    apply_update(
        table,
        &SettingsUpdate::SetNotifyPolicy(settings.notify_policy),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetNotifyThresholdSeconds(settings.notify_threshold_seconds),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetHistoryMaxLines(settings.history.max_lines),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetHistoryMaxBytes(settings.history.max_bytes),
    )?;
    for action in KeyBindingAction::ALL {
        apply_update(
            table,
            &SettingsUpdate::SetKeyBinding(action, settings.keybindings.get(action).clone()),
        )?;
    }
    apply_update(table, &SettingsUpdate::SetPalette(settings.palette))?;
    apply_update(
        table,
        &SettingsUpdate::SetDarkPalette(settings.dark_palette),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetLightPalette(settings.light_palette),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetCustomPalette(settings.custom_palette),
    )?;
    apply_update(
        table,
        &SettingsUpdate::SetDefaultProfile(settings.default_profile.clone()),
    )?;
    Ok(())
}
