//! Typed, validated user preferences for rterm.
//!
//! Settings live in `config.toml` under the XDG config directory
//! (`rterm/config.toml`), schema version 1. The file may be
//! missing. Missing keys use the defaults in [`Settings`].
//!
//! ```toml
//! version = 1
//! high_contrast = false
//! reduce_motion = false
//! reduce_transparency = false
//! error_tint = true
//! notify_policy = "off"
//! notify_threshold_seconds = 10
//! status_fields = ["directory", "grid", "process", "memory"]
//! palette = "dark"
//!
//! [font]
//! ui = "system-ui"
//! grid = "monospace"
//! size = 15.0
//!
//! [history]
//! max_lines = 10000
//! max_bytes = 33554432
//!
//! [keybindings]
//! new_tab = "ctrl-shift-t"
//! close_tab = "ctrl-shift-w"
//!
//! [palettes.custom]
//! foreground = "#e4e4e0"
//! background = "#242424"
//! ```
//!
//! Precedence, highest first: environment overrides (`RTERM_FONT`,
//! `RTERM_UI_FONT`, `RTERM_STATUS`), file values, defaults. A host
//! may add CLI and per-profile layers later. This module does not
//! merge profiles. It keeps `[profiles]` intact and checks that
//! `default_profile` names a defined profile.
//!
//! Unknown keys stay in the file on every save. Comments and key
//! order do not survive a save. The `toml` crate keeps values only.
//!
//! Two entry points exist:
//!
//! - [`SettingsStore`] for direct file loads and writes. Writes
//!   re-read the latest file under an advisory lock and save
//!   atomically. Invalid files are never overwritten.
//! - [`SettingsHandle`] for a background worker. It watches the
//!   parent directory, debounces reloads, keeps the last good
//!   settings after bad input, and applies updates from messages.
//!
//! This module decides no live-versus-next-session policy. Font
//! size and history limits are stored here. Callers choose when
//! to apply them. Existing terminal history is never truncated
//! by this module.

mod runtime;
mod store;
#[cfg(test)]
mod tests;
mod types;

pub use runtime::{SettingsChange, SettingsHandle};
pub use store::{LoadedSettings, SettingsStore, default_config_path, process_env};
pub use types::{
    AnsiPalette, DEFAULT_HISTORY_MAX_BYTES, DEFAULT_HISTORY_MAX_LINES,
    DEFAULT_NOTIFY_THRESHOLD_SECONDS, DEFAULT_STATUS_FIELDS, FONT_SIZE_MAX, FONT_SIZE_MIN,
    FontSettings, HistoryLimits, KNOWN_STATUS_FIELDS, KeyBindingAction, KeyBindings,
    MAX_HISTORY_MAX_BYTES, MAX_HISTORY_MAX_LINES, MAX_NOTIFY_THRESHOLD_SECONDS, NotifyPolicy,
    PaletteChoice, ResetTarget, SETTINGS_VERSION, Settings, SettingsError, SettingsUpdate,
    keystroke_to_string, keystrokes_match, parse_keystroke, validate_keystroke,
};
