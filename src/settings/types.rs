//! Typed settings values, validation, and keystroke helpers.
//!
//! This module has no file I/O. The store module reads and writes TOML.
//! The runtime module watches files and applies updates.

use gpui_kit::Keystroke;
use std::{
    collections::BTreeMap,
    error::Error,
    fmt::{self, Display},
    path::PathBuf,
};

/// The only config schema version this module writes.
pub const SETTINGS_VERSION: i64 = 1;

/// The default scrollback line budget. This matches the current VT setup.
pub const DEFAULT_HISTORY_MAX_LINES: u64 = 10_000;

/// The default scrollback byte budget. This is 32 MiB.
pub const DEFAULT_HISTORY_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The largest accepted scrollback line budget.
pub const MAX_HISTORY_MAX_LINES: u64 = 1_000_000;

/// The largest accepted scrollback byte budget. This is 4 GiB.
pub const MAX_HISTORY_MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// The default notification threshold, in seconds.
pub const DEFAULT_NOTIFY_THRESHOLD_SECONDS: u64 = 10;

/// The largest accepted notification threshold, in seconds.
pub const MAX_NOTIFY_THRESHOLD_SECONDS: u64 = 86_400;

/// The smallest accepted font size.
pub const FONT_SIZE_MIN: f32 = 6.0;

/// The largest accepted font size.
pub const FONT_SIZE_MAX: f32 = 72.0;

/// The default status fields, in display order.
pub const DEFAULT_STATUS_FIELDS: [&str; 5] = ["directory", "grid", "process", "memory", "exit"];

/// Every status field name this version understands.
pub const KNOWN_STATUS_FIELDS: [&str; 6] =
    ["directory", "grid", "process", "memory", "pid", "exit"];

/// An error from loading, validating, or writing settings.
///
/// All variants hold owned data. Callers can clone and store errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsError {
    /// A file operation failed.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The operating system error message.
        message: String,
    },
    /// The config file exists and has no owner write bit.
    ///
    /// Writers respect this mode. They do not make the file writable.
    PermissionDenied {
        /// The read-only config path.
        path: PathBuf,
    },
    /// The file is not valid TOML, or a known key has the wrong type.
    Parse {
        /// The config path.
        path: PathBuf,
        /// A description of the parse problem.
        message: String,
    },
    /// The file declares a schema version other than [`SETTINGS_VERSION`].
    UnsupportedVersion {
        /// The config path.
        path: PathBuf,
        /// The version value in the file.
        found: i64,
    },
    /// A value failed validation.
    Invalid {
        /// The setting name, for example `font.size`.
        field: String,
        /// Why the value is invalid.
        message: String,
    },
    /// Two actions use the same keystroke.
    Conflict {
        /// The first conflicting action.
        first: KeyBindingAction,
        /// The second conflicting action.
        second: KeyBindingAction,
        /// The canonical keystroke text.
        keystroke: String,
    },
    /// `default_profile` names a profile that is not in `[profiles]`.
    UnknownProfile {
        /// The missing profile name.
        name: String,
    },
    /// No config path can be resolved from the environment.
    NoConfigPath,
    /// A runtime channel closed before a reply arrived.
    ChannelClosed,
}

impl SettingsError {
    pub(crate) fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            field: field.into(),
            message: message.into(),
        }
    }

    pub(crate) fn io(path: &std::path::Path, error: &std::io::Error) -> Self {
        Self::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}

impl Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => write!(f, "cannot access {}: {message}", path.display()),
            Self::PermissionDenied { path } => {
                write!(f, "config file is read-only: {}", path.display())
            }
            Self::Parse { path, message } => {
                write!(f, "cannot parse {}: {message}", path.display())
            }
            Self::UnsupportedVersion { path, found } => write!(
                f,
                "unsupported settings version {found} in {} (expected {SETTINGS_VERSION})",
                path.display()
            ),
            Self::Invalid { field, message } => write!(f, "invalid {field}: {message}"),
            Self::Conflict {
                first,
                second,
                keystroke,
            } => write!(
                f,
                "keystroke {keystroke} is bound to both {} and {}",
                first.name(),
                second.name()
            ),
            Self::UnknownProfile { name } => {
                write!(f, "default profile {name:?} is not defined in [profiles]")
            }
            Self::NoConfigPath => write!(f, "cannot resolve an XDG config path"),
            Self::ChannelClosed => write!(f, "settings runtime closed"),
        }
    }
}

impl Error for SettingsError {}

/// Font choices.
///
/// `ui` and `grid` are Fontconfig aliases or family names.
/// They are not resolved here. Resolution stays with the font module.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSettings {
    /// The alias for interface text.
    pub ui: String,
    /// The alias for terminal text.
    pub grid: String,
    /// The terminal font size, in points.
    pub size: f32,
    /// Turn on the ligature features of the terminal font.
    ///
    /// A terminal grid keeps one character in one cell. A ligature
    /// merges characters into one glyph, so the glyph reaches into the
    /// next cell. The grid stays correct, but the text looks wider.
    pub ligatures: bool,
    /// OpenType feature tags for the terminal font.
    ///
    /// A tag is four ASCII letters or digits. The value is the feature
    /// value, where zero turns the feature off. These values win over
    /// the ligature setting.
    pub features: BTreeMap<String, u32>,
    /// Extra families for characters that the terminal font lacks.
    ///
    /// The names are Fontconfig aliases or family names. They are
    /// tried in order, after the terminal font.
    pub fallbacks: Vec<String>,
}

impl Default for FontSettings {
    fn default() -> Self {
        Self {
            ui: "system-ui".to_owned(),
            grid: "monospace".to_owned(),
            size: 15.0,
            ligatures: false,
            features: BTreeMap::new(),
            fallbacks: Vec::new(),
        }
    }
}

/// Scrollback budgets.
///
/// These are upper bounds for new sessions. This module does not
/// truncate existing terminal history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryLimits {
    /// The maximum number of scrollback lines. Zero means no history.
    pub max_lines: u64,
    /// The maximum number of scrollback bytes. Zero means no history.
    pub max_bytes: u64,
}

impl Default for HistoryLimits {
    fn default() -> Self {
        Self {
            max_lines: DEFAULT_HISTORY_MAX_LINES,
            max_bytes: DEFAULT_HISTORY_MAX_BYTES,
        }
    }
}

/// When command completion may send a notification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum NotifyPolicy {
    /// Never notify. This is the default.
    #[default]
    Off,
    /// Notify only when the window is not focused.
    Unfocused,
    /// Notify on every completion.
    Always,
}

impl NotifyPolicy {
    /// Returns the TOML string for this policy.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Unfocused => "unfocused",
            Self::Always => "always",
        }
    }

    /// Parses the TOML string for this policy.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "off" => Some(Self::Off),
            "unfocused" => Some(Self::Unfocused),
            "always" => Some(Self::Always),
            _ => None,
        }
    }
}

/// Which ANSI palette to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PaletteChoice {
    /// The built-in dark palette. This is the default.
    #[default]
    Dark,
    /// The built-in light palette.
    Light,
    /// The user palette in [`Settings::custom_palette`].
    Custom,
}

impl PaletteChoice {
    /// Returns the TOML string for this choice.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::Custom => "custom",
        }
    }

    /// Parses the TOML string for this choice.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }
}

/// One ANSI colour palette.
///
/// Each colour is a 24-bit RGB value, from `0x000000` to `0xFFFFFF`.
/// The palette affects terminal colours only. It does not affect chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AnsiPalette {
    /// Normal text colour.
    pub foreground: u32,
    /// Normal background colour.
    pub background: u32,
    /// Cursor colour.
    pub cursor: u32,
    /// ANSI colour 0.
    pub black: u32,
    /// ANSI colour 1.
    pub red: u32,
    /// ANSI colour 2.
    pub green: u32,
    /// ANSI colour 3.
    pub yellow: u32,
    /// ANSI colour 4.
    pub blue: u32,
    /// ANSI colour 5.
    pub magenta: u32,
    /// ANSI colour 6.
    pub cyan: u32,
    /// ANSI colour 7.
    pub white: u32,
    /// ANSI colour 8.
    pub bright_black: u32,
    /// ANSI colour 9.
    pub bright_red: u32,
    /// ANSI colour 10.
    pub bright_green: u32,
    /// ANSI colour 11.
    pub bright_yellow: u32,
    /// ANSI colour 12.
    pub bright_blue: u32,
    /// ANSI colour 13.
    pub bright_magenta: u32,
    /// ANSI colour 14.
    pub bright_cyan: u32,
    /// ANSI colour 15.
    pub bright_white: u32,
}

impl AnsiPalette {
    /// The colour names, in field order.
    pub const COLOR_NAMES: [&str; 19] = [
        "foreground",
        "background",
        "cursor",
        "black",
        "red",
        "green",
        "yellow",
        "blue",
        "magenta",
        "cyan",
        "white",
        "bright_black",
        "bright_red",
        "bright_green",
        "bright_yellow",
        "bright_blue",
        "bright_magenta",
        "bright_cyan",
        "bright_white",
    ];

    /// The built-in dark palette.
    pub const DARK: Self = Self {
        foreground: 0xE4E4E0,
        background: 0x242424,
        cursor: 0xE4E4E0,
        black: 0x3B4048,
        red: 0xE06C75,
        green: 0x98C379,
        yellow: 0xE5C07B,
        blue: 0x61AFEF,
        magenta: 0xC678DD,
        cyan: 0x56B6C2,
        white: 0xABB2BF,
        bright_black: 0x5C6370,
        bright_red: 0xE06C75,
        bright_green: 0x98C379,
        bright_yellow: 0xE5C07B,
        bright_blue: 0x61AFEF,
        bright_magenta: 0xC678DD,
        bright_cyan: 0x56B6C2,
        bright_white: 0xDFE3EA,
    };

    /// The built-in light palette.
    pub const LIGHT: Self = Self {
        foreground: 0x242424,
        background: 0xF7F7F5,
        cursor: 0x242424,
        black: 0x3B3B3B,
        red: 0xB04A4A,
        green: 0x4E7A3A,
        yellow: 0x9A7B24,
        blue: 0x3A6EA5,
        magenta: 0x8E4A9E,
        cyan: 0x2E7D85,
        white: 0xD8D8D2,
        bright_black: 0x7A7A72,
        bright_red: 0xC45A5A,
        bright_green: 0x5E8A4A,
        bright_yellow: 0xB08D2E,
        bright_blue: 0x4A7EB5,
        bright_magenta: 0x9E5AAE,
        bright_cyan: 0x358D95,
        bright_white: 0xFFFFFF,
    };

    /// Returns the 16 ANSI colours in palette order.
    ///
    /// The order matches the terminal colour table: black, red,
    /// green, yellow, blue, magenta, cyan, white, then the bright
    /// variants.
    pub fn ansi_colors(&self) -> [u32; 16] {
        [
            self.black,
            self.red,
            self.green,
            self.yellow,
            self.blue,
            self.magenta,
            self.cyan,
            self.white,
            self.bright_black,
            self.bright_red,
            self.bright_green,
            self.bright_yellow,
            self.bright_blue,
            self.bright_magenta,
            self.bright_cyan,
            self.bright_white,
        ]
    }

    /// Returns every colour with its TOML name, in field order.
    pub fn entries(&self) -> [(&'static str, u32); 19] {
        [
            ("foreground", self.foreground),
            ("background", self.background),
            ("cursor", self.cursor),
            ("black", self.black),
            ("red", self.red),
            ("green", self.green),
            ("yellow", self.yellow),
            ("blue", self.blue),
            ("magenta", self.magenta),
            ("cyan", self.cyan),
            ("white", self.white),
            ("bright_black", self.bright_black),
            ("bright_red", self.bright_red),
            ("bright_green", self.bright_green),
            ("bright_yellow", self.bright_yellow),
            ("bright_blue", self.bright_blue),
            ("bright_magenta", self.bright_magenta),
            ("bright_cyan", self.bright_cyan),
            ("bright_white", self.bright_white),
        ]
    }

    /// Returns the colour with this TOML name, if the name is known.
    pub fn get(&self, name: &str) -> Option<u32> {
        self.entries()
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
    }

    /// Sets the colour with this TOML name.
    ///
    /// Returns `false` when the name is not a colour name.
    pub fn set(&mut self, name: &str, value: u32) -> bool {
        match name {
            "foreground" => self.foreground = value,
            "background" => self.background = value,
            "cursor" => self.cursor = value,
            "black" => self.black = value,
            "red" => self.red = value,
            "green" => self.green = value,
            "yellow" => self.yellow = value,
            "blue" => self.blue = value,
            "magenta" => self.magenta = value,
            "cyan" => self.cyan = value,
            "white" => self.white = value,
            "bright_black" => self.bright_black = value,
            "bright_red" => self.bright_red = value,
            "bright_green" => self.bright_green = value,
            "bright_yellow" => self.bright_yellow = value,
            "bright_blue" => self.bright_blue = value,
            "bright_magenta" => self.bright_magenta = value,
            "bright_cyan" => self.bright_cyan = value,
            "bright_white" => self.bright_white = value,
            _ => return false,
        }
        true
    }

    fn validate(&self, field: &str) -> Result<(), SettingsError> {
        for (name, value) in self.entries() {
            if value > 0xFF_FFFF {
                return Err(SettingsError::invalid(
                    format!("{field}.{name}"),
                    format!("colour {value:#x} is outside 0x000000..=0xffffff"),
                ));
            }
        }
        Ok(())
    }
}

impl Default for AnsiPalette {
    fn default() -> Self {
        Self::DARK
    }
}

/// An action that can have an editable key binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyBindingAction {
    /// Open a new tab.
    NewTab,
    /// Open a new window.
    NewWindow,
    /// Close the active tab.
    CloseTab,
    /// Copy the selection.
    Copy,
    /// Paste from the clipboard.
    Paste,
    /// Open search.
    Search,
    /// Split into side-by-side panes.
    SplitColumns,
    /// Split into stacked panes.
    SplitRows,
    /// Move focus to the other split pane.
    FocusPeer,
    /// Move to the next tab.
    NextTab,
    /// Move to the previous tab.
    PreviousTab,
    /// Increase the font size.
    ZoomIn,
    /// Decrease the font size.
    ZoomOut,
    /// Reset the font size.
    ZoomReset,
    /// Open the menu.
    Menu,
    /// Focus the toolbar.
    Toolbar,
}

impl KeyBindingAction {
    /// Every action, in definition order.
    pub const ALL: [Self; 16] = [
        Self::NewTab,
        Self::NewWindow,
        Self::CloseTab,
        Self::Copy,
        Self::Paste,
        Self::Search,
        Self::SplitColumns,
        Self::SplitRows,
        Self::FocusPeer,
        Self::NextTab,
        Self::PreviousTab,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomReset,
        Self::Menu,
        Self::Toolbar,
    ];

    /// Returns the TOML key name for this action.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NewTab => "new_tab",
            Self::NewWindow => "new_window",
            Self::CloseTab => "close_tab",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::Search => "search",
            Self::SplitColumns => "split_columns",
            Self::SplitRows => "split_rows",
            Self::FocusPeer => "focus_peer",
            Self::NextTab => "next_tab",
            Self::PreviousTab => "previous_tab",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomReset => "zoom_reset",
            Self::Menu => "menu",
            Self::Toolbar => "toolbar",
        }
    }

    /// Parses a TOML key name into an action.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.name() == name)
    }
}

/// The key binding for every action.
///
/// Matching ignores `key_char`. Bindings therefore compare equal
/// when modifiers and key match, even if one side carries an IME
/// character. Use [`KeyBindings::action_for`] to match an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyBindings {
    /// Binding for [`KeyBindingAction::NewTab`].
    pub new_tab: Keystroke,
    /// Binding for [`KeyBindingAction::NewWindow`].
    pub new_window: Keystroke,
    /// Binding for [`KeyBindingAction::CloseTab`].
    pub close_tab: Keystroke,
    /// Binding for [`KeyBindingAction::Copy`].
    pub copy: Keystroke,
    /// Binding for [`KeyBindingAction::Paste`].
    pub paste: Keystroke,
    /// Binding for [`KeyBindingAction::Search`].
    pub search: Keystroke,
    /// Binding for [`KeyBindingAction::SplitColumns`].
    pub split_columns: Keystroke,
    /// Binding for [`KeyBindingAction::SplitRows`].
    pub split_rows: Keystroke,
    /// Binding for [`KeyBindingAction::FocusPeer`].
    pub focus_peer: Keystroke,
    /// Binding for [`KeyBindingAction::NextTab`].
    pub next_tab: Keystroke,
    /// Binding for [`KeyBindingAction::PreviousTab`].
    pub previous_tab: Keystroke,
    /// Binding for [`KeyBindingAction::ZoomIn`].
    pub zoom_in: Keystroke,
    /// Binding for [`KeyBindingAction::ZoomOut`].
    pub zoom_out: Keystroke,
    /// Binding for [`KeyBindingAction::ZoomReset`].
    pub zoom_reset: Keystroke,
    /// Binding for [`KeyBindingAction::Menu`].
    pub menu: Keystroke,
    /// Binding for [`KeyBindingAction::Toolbar`].
    pub toolbar: Keystroke,
}

impl KeyBindings {
    /// Returns the binding for one action.
    pub fn get(&self, action: KeyBindingAction) -> &Keystroke {
        match action {
            KeyBindingAction::NewTab => &self.new_tab,
            KeyBindingAction::NewWindow => &self.new_window,
            KeyBindingAction::CloseTab => &self.close_tab,
            KeyBindingAction::Copy => &self.copy,
            KeyBindingAction::Paste => &self.paste,
            KeyBindingAction::Search => &self.search,
            KeyBindingAction::SplitColumns => &self.split_columns,
            KeyBindingAction::SplitRows => &self.split_rows,
            KeyBindingAction::FocusPeer => &self.focus_peer,
            KeyBindingAction::NextTab => &self.next_tab,
            KeyBindingAction::PreviousTab => &self.previous_tab,
            KeyBindingAction::ZoomIn => &self.zoom_in,
            KeyBindingAction::ZoomOut => &self.zoom_out,
            KeyBindingAction::ZoomReset => &self.zoom_reset,
            KeyBindingAction::Menu => &self.menu,
            KeyBindingAction::Toolbar => &self.toolbar,
        }
    }

    /// Replaces the binding for one action.
    pub fn set(&mut self, action: KeyBindingAction, keystroke: Keystroke) {
        match action {
            KeyBindingAction::NewTab => self.new_tab = keystroke,
            KeyBindingAction::NewWindow => self.new_window = keystroke,
            KeyBindingAction::CloseTab => self.close_tab = keystroke,
            KeyBindingAction::Copy => self.copy = keystroke,
            KeyBindingAction::Paste => self.paste = keystroke,
            KeyBindingAction::Search => self.search = keystroke,
            KeyBindingAction::SplitColumns => self.split_columns = keystroke,
            KeyBindingAction::SplitRows => self.split_rows = keystroke,
            KeyBindingAction::FocusPeer => self.focus_peer = keystroke,
            KeyBindingAction::NextTab => self.next_tab = keystroke,
            KeyBindingAction::PreviousTab => self.previous_tab = keystroke,
            KeyBindingAction::ZoomIn => self.zoom_in = keystroke,
            KeyBindingAction::ZoomOut => self.zoom_out = keystroke,
            KeyBindingAction::ZoomReset => self.zoom_reset = keystroke,
            KeyBindingAction::Menu => self.menu = keystroke,
            KeyBindingAction::Toolbar => self.toolbar = keystroke,
        }
    }

    /// Returns every action with its binding, in definition order.
    pub fn entries(&self) -> [(KeyBindingAction, &Keystroke); 16] {
        KeyBindingAction::ALL.map(|action| (action, self.get(action)))
    }

    /// Returns the action bound to a keystroke, if any.
    ///
    /// The comparison uses modifiers and key only. It ignores
    /// `key_char`, so an IME event can still match.
    pub fn action_for(&self, keystroke: &Keystroke) -> Option<KeyBindingAction> {
        self.entries()
            .into_iter()
            .find(|(_, bound)| keystrokes_match(bound, keystroke))
            .map(|(action, _)| action)
    }

    fn validate(&self) -> Result<(), SettingsError> {
        for (action, keystroke) in self.entries() {
            validate_keystroke_for(keystroke).map_err(|mut error| {
                if let SettingsError::Invalid { field, .. } = &mut error {
                    *field = format!("keybindings.{}", action.name());
                }
                error
            })?;
        }
        let entries = self.entries();
        for index in 0..entries.len() {
            for other in &entries[index + 1..] {
                if keystrokes_match(entries[index].1, other.1) {
                    return Err(SettingsError::Conflict {
                        first: entries[index].0,
                        second: other.0,
                        keystroke: keystroke_to_string(entries[index].1),
                    });
                }
            }
        }
        Ok(())
    }
}

impl Default for KeyBindings {
    fn default() -> Self {
        // These literals match the shortcuts in force before settings existed.
        // The menu and toolbar defaults use the explicit Ctrl+Shift forms.
        // Plain F6 and F10 stay usable by the caller when no alternate
        // screen program owns the keyboard.
        let parse = |source: &'static str| {
            parse_keystroke(source).expect("built-in key binding must parse")
        };
        Self {
            new_tab: parse("ctrl-shift-t"),
            new_window: parse("ctrl-shift-n"),
            close_tab: parse("ctrl-shift-w"),
            copy: parse("ctrl-shift-c"),
            paste: parse("ctrl-shift-v"),
            search: parse("ctrl-shift-f"),
            split_columns: parse("ctrl-shift-d"),
            split_rows: parse("ctrl-shift-e"),
            focus_peer: parse("ctrl-shift-j"),
            next_tab: parse("ctrl-tab"),
            previous_tab: parse("ctrl-shift-tab"),
            zoom_in: parse("ctrl-+"),
            zoom_out: parse("ctrl--"),
            zoom_reset: parse("ctrl-0"),
            menu: parse("ctrl-shift-f10"),
            toolbar: parse("ctrl-shift-f6"),
        }
    }
}

/// All typed settings for one rterm instance.
///
/// The default value matches the behaviour before this module existed:
/// `system-ui` and `monospace` fonts at size 15, no high contrast,
/// the directory/grid/process/memory/exit status fields, error tint on,
/// notifications off, 10,000 lines and 32 MiB of history, the dark
/// palette, and the current keyboard shortcuts.
///
/// `Settings` is a plain value. It does no I/O. Callers decide which
/// fields apply live and which apply on the next session.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Font aliases and size.
    pub font: FontSettings,
    /// Use the high-contrast chrome.
    pub high_contrast: bool,
    /// Reduce interface motion.
    pub reduce_motion: bool,
    /// Reduce window transparency.
    pub reduce_transparency: bool,
    /// Status field names, in display order. An empty list hides all fields.
    pub status_fields: Vec<String>,
    /// Show the error tint for a failed command.
    pub error_tint: bool,
    /// When completion notifications may appear.
    pub notify_policy: NotifyPolicy,
    /// Minimum command duration for a notification, in seconds.
    pub notify_threshold_seconds: u64,
    /// Scrollback budgets for new sessions.
    pub history: HistoryLimits,
    /// Editable key bindings.
    pub keybindings: KeyBindings,
    /// Which ANSI palette is active.
    pub palette: PaletteChoice,
    /// The dark palette. Defaults to [`AnsiPalette::DARK`].
    pub dark_palette: AnsiPalette,
    /// The light palette. Defaults to [`AnsiPalette::LIGHT`].
    pub light_palette: AnsiPalette,
    /// The user palette, used when `palette` is [`PaletteChoice::Custom`].
    pub custom_palette: AnsiPalette,
    /// Name of the default launch profile, if set.
    ///
    /// The name must exist in `[profiles]` in the same file.
    /// Profile contents belong to the launch-profile work. This
    /// module preserves them and checks only the name.
    pub default_profile: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            font: FontSettings::default(),
            high_contrast: false,
            reduce_motion: false,
            reduce_transparency: false,
            status_fields: DEFAULT_STATUS_FIELDS
                .iter()
                .map(|f| (*f).to_owned())
                .collect(),
            error_tint: true,
            notify_policy: NotifyPolicy::default(),
            notify_threshold_seconds: DEFAULT_NOTIFY_THRESHOLD_SECONDS,
            history: HistoryLimits::default(),
            keybindings: KeyBindings::default(),
            palette: PaletteChoice::default(),
            dark_palette: AnsiPalette::DARK,
            light_palette: AnsiPalette::LIGHT,
            custom_palette: AnsiPalette::DARK,
            default_profile: None,
        }
    }
}

impl Settings {
    /// Returns the palette selected by [`Settings::palette`].
    pub fn effective_palette(&self) -> &AnsiPalette {
        match self.palette {
            PaletteChoice::Dark => &self.dark_palette,
            PaletteChoice::Light => &self.light_palette,
            PaletteChoice::Custom => &self.custom_palette,
        }
    }

    /// Returns the action bound to a keystroke, if any.
    pub fn action_for_keystroke(&self, keystroke: &Keystroke) -> Option<KeyBindingAction> {
        self.keybindings.action_for(keystroke)
    }

    /// Checks every value against the schema rules.
    ///
    /// This does not check that `default_profile` exists. Existence
    /// needs the `[profiles]` table, so the store checks it on load.
    pub fn validate(&self) -> Result<(), SettingsError> {
        validate_font_alias(&self.font.ui, "font.ui")?;
        validate_font_alias(&self.font.grid, "font.grid")?;
        for tag in self.font.features.keys() {
            validate_feature_tag(tag)?;
        }
        for (index, alias) in self.font.fallbacks.iter().enumerate() {
            validate_font_alias(alias, &format!("font.fallbacks[{index}]"))?;
        }
        if !self.font.size.is_finite() || !(FONT_SIZE_MIN..=FONT_SIZE_MAX).contains(&self.font.size)
        {
            return Err(SettingsError::invalid(
                "font.size",
                format!(
                    "size {} is outside {FONT_SIZE_MIN}..={FONT_SIZE_MAX}",
                    self.font.size
                ),
            ));
        }
        for (index, field) in self.status_fields.iter().enumerate() {
            if !KNOWN_STATUS_FIELDS.contains(&field.as_str()) {
                return Err(SettingsError::invalid(
                    "status_fields",
                    format!("unknown status field {field:?} at index {index}"),
                ));
            }
            if self.status_fields[..index].contains(field) {
                return Err(SettingsError::invalid(
                    "status_fields",
                    format!("duplicate status field {field:?}"),
                ));
            }
        }
        if self.notify_threshold_seconds > MAX_NOTIFY_THRESHOLD_SECONDS {
            return Err(SettingsError::invalid(
                "notify_threshold_seconds",
                format!(
                    "{} exceeds {MAX_NOTIFY_THRESHOLD_SECONDS}",
                    self.notify_threshold_seconds
                ),
            ));
        }
        if self.history.max_lines > MAX_HISTORY_MAX_LINES {
            return Err(SettingsError::invalid(
                "history.max_lines",
                format!("{} exceeds {MAX_HISTORY_MAX_LINES}", self.history.max_lines),
            ));
        }
        if self.history.max_bytes > MAX_HISTORY_MAX_BYTES {
            return Err(SettingsError::invalid(
                "history.max_bytes",
                format!("{} exceeds {MAX_HISTORY_MAX_BYTES}", self.history.max_bytes),
            ));
        }
        self.dark_palette.validate("palettes.dark")?;
        self.light_palette.validate("palettes.light")?;
        self.custom_palette.validate("palettes.custom")?;
        if let Some(name) = &self.default_profile {
            validate_profile_name(name)?;
        }
        self.keybindings.validate()
    }

    /// Applies the `RTERM_UI_FONT`, `RTERM_FONT`, and `RTERM_STATUS`
    /// environment overrides to a copy of these settings.
    ///
    /// Environment values never make the result invalid. An empty or
    /// invalid font value keeps the current alias. Status parsing
    /// keeps only known fields and drops duplicates. This keeps the
    /// old best-effort behaviour for `RTERM_STATUS`.
    pub fn with_env_overrides(&self, env: &dyn Fn(&str) -> Option<String>) -> Settings {
        let mut settings = self.clone();
        settings.apply_env_overrides(env);
        settings
    }

    /// Applies the environment overrides in place. See
    /// [`Settings::with_env_overrides`] for the rules.
    pub fn apply_env_overrides(&mut self, env: &dyn Fn(&str) -> Option<String>) {
        if let Some(value) = env("RTERM_UI_FONT")
            && let Some(alias) = clean_env_alias(&value)
        {
            self.font.ui = alias;
        }
        if let Some(value) = env("RTERM_FONT")
            && let Some(alias) = clean_env_alias(&value)
        {
            self.font.grid = alias;
        }
        if let Some(value) = env("RTERM_STATUS")
            && !value.trim().is_empty()
        {
            let mut fields: Vec<String> = Vec::new();
            for token in value.split(',') {
                let token = token.trim();
                if KNOWN_STATUS_FIELDS.contains(&token) && !fields.iter().any(|f| f == token) {
                    fields.push(token.to_owned());
                }
            }
            if !fields.is_empty() {
                self.status_fields = fields;
            }
        }
    }
}

fn clean_env_alias(value: &str) -> Option<String> {
    let alias = value.trim();
    if alias.is_empty() || alias.len() > 128 || alias.chars().any(|c| c.is_control()) {
        None
    } else {
        Some(alias.to_owned())
    }
}

fn validate_font_alias(alias: &str, field: &str) -> Result<(), SettingsError> {
    if alias.is_empty() {
        return Err(SettingsError::invalid(field, "alias is empty"));
    }
    if alias != alias.trim() {
        return Err(SettingsError::invalid(
            field,
            "alias has leading or trailing whitespace",
        ));
    }
    if alias.len() > 128 {
        return Err(SettingsError::invalid(
            field,
            "alias is longer than 128 bytes",
        ));
    }
    if alias.chars().any(|c| c.is_control()) {
        return Err(SettingsError::invalid(
            field,
            "alias contains control characters",
        ));
    }
    Ok(())
}

/// Checks one OpenType feature tag.
///
/// A tag is four ASCII letters or digits. The tag space of OpenType
/// has room for digits, so the check keeps them.
fn validate_feature_tag(tag: &str) -> Result<(), SettingsError> {
    if tag.len() != 4 || !tag.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(SettingsError::invalid(
            "font.features",
            format!("feature tag {tag:?} must be four ASCII letters or digits"),
        ));
    }
    Ok(())
}

fn validate_profile_name(name: &str) -> Result<(), SettingsError> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !name.starts_with('.');
    if valid {
        Ok(())
    } else {
        Err(SettingsError::invalid(
            "default_profile",
            format!(
                "profile name {name:?} must be 1..=64 chars of [A-Za-z0-9_.-] and not start with '.'"
            ),
        ))
    }
}

/// One setting to reset to its default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResetTarget {
    /// Reset every known setting. Unknown keys and profiles stay.
    All,
    /// Reset `font.ui`.
    FontUi,
    /// Reset `font.grid`.
    FontGrid,
    /// Reset `font.size`.
    FontSize,
    /// Reset `font.ligatures`.
    FontLigatures,
    /// Reset `font.features`.
    FontFeatures,
    /// Reset `font.fallbacks`.
    FontFallbacks,
    /// Reset `high_contrast`.
    HighContrast,
    /// Reset `reduce_motion`.
    ReduceMotion,
    /// Reset `reduce_transparency`.
    ReduceTransparency,
    /// Reset `status_fields`.
    StatusFields,
    /// Reset `error_tint`.
    ErrorTint,
    /// Reset `notify_policy`.
    NotifyPolicy,
    /// Reset `notify_threshold_seconds`.
    NotifyThreshold,
    /// Reset `history.max_lines`.
    HistoryMaxLines,
    /// Reset `history.max_bytes`.
    HistoryMaxBytes,
    /// Reset every key binding.
    KeyBindings,
    /// Reset one key binding.
    KeyBinding(KeyBindingAction),
    /// Reset the palette choice.
    Palette,
    /// Reset the dark palette.
    DarkPalette,
    /// Reset the light palette.
    LightPalette,
    /// Reset the custom palette.
    CustomPalette,
    /// Clear `default_profile`.
    DefaultProfile,
}

/// One per-setting change.
///
/// Writers apply one update at a time. They re-read the latest file
/// under a lock before they write. See the store module.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsUpdate {
    /// Set the interface font alias.
    SetFontUi(String),
    /// Set the terminal font alias.
    SetFontGrid(String),
    /// Set the font size.
    SetFontSize(f32),
    /// Set the ligature setting of the terminal font.
    SetFontLigatures(bool),
    /// Replace the OpenType features of the terminal font.
    SetFontFeatures(BTreeMap<String, u32>),
    /// Replace the fallback families of the terminal font.
    SetFontFallbacks(Vec<String>),
    /// Set `high_contrast`.
    SetHighContrast(bool),
    /// Set `reduce_motion`.
    SetReduceMotion(bool),
    /// Set `reduce_transparency`.
    SetReduceTransparency(bool),
    /// Set `status_fields`.
    SetStatusFields(Vec<String>),
    /// Set `error_tint`.
    SetErrorTint(bool),
    /// Set `notify_policy`.
    SetNotifyPolicy(NotifyPolicy),
    /// Set `notify_threshold_seconds`.
    SetNotifyThresholdSeconds(u64),
    /// Set `history.max_lines`.
    SetHistoryMaxLines(u64),
    /// Set `history.max_bytes`.
    SetHistoryMaxBytes(u64),
    /// Replace one key binding.
    SetKeyBinding(KeyBindingAction, Keystroke),
    /// Set the active palette.
    SetPalette(PaletteChoice),
    /// Replace the dark palette.
    SetDarkPalette(AnsiPalette),
    /// Replace the light palette.
    SetLightPalette(AnsiPalette),
    /// Replace the custom palette.
    SetCustomPalette(AnsiPalette),
    /// Set or clear the default profile.
    SetDefaultProfile(Option<String>),
    /// Remove one setting so the default applies again.
    Reset(ResetTarget),
}

/// Parses keystroke text into a GPUI [`Keystroke`].
///
/// The syntax matches GPUI bindings: modifiers (`ctrl`, `alt`,
/// `shift`, `fn`, `cmd`, `super`, `win`, or `secondary`) and one
/// key, separated by `-`. Names are case-insensitive. One uppercase
/// letter adds `shift`, as in GPUI. `secondary` means `ctrl` on
/// Linux. The `->key_char` suffix is not accepted. Stored bindings
/// never carry a `key_char`.
///
/// This accepts owned text. It does not need the `&'static str`
/// that `Keystroke::parse` requires.
pub fn parse_keystroke(source: &str) -> Result<Keystroke, SettingsError> {
    let invalid =
        |message: String| SettingsError::invalid("keystroke", format!("{source:?}: {message}"));
    let source = source.trim();
    if source.is_empty() {
        return Err(invalid("keystroke is empty".to_owned()));
    }
    if source.contains("->") {
        return Err(invalid(
            "the ->key_char syntax is not stored in settings".to_owned(),
        ));
    }
    let mut keystroke = Keystroke::default();
    let mut key: Option<String> = None;
    let mut components = source.split('-').peekable();
    while let Some(component) = components.next() {
        let component = component.trim();
        let lower = component.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "secondary" => keystroke.modifiers.control = true,
            "alt" => keystroke.modifiers.alt = true,
            "shift" => keystroke.modifiers.shift = true,
            "fn" => keystroke.modifiers.function = true,
            "cmd" | "super" | "win" => keystroke.modifiers.platform = true,
            _ => {
                if components.peek().is_some() {
                    if components.peek() == Some(&"") && source.ends_with('-') {
                        key = Some("-".to_owned());
                        components.next();
                        break;
                    }
                    return Err(invalid(format!(
                        "unexpected key component {component:?} before the key"
                    )));
                }
                if component.is_empty() {
                    return Err(invalid("missing key".to_owned()));
                }
                if component.len() == 1
                    && component
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_uppercase())
                {
                    keystroke.modifiers.shift = true;
                }
                key = Some(lower);
            }
        }
    }
    let Some(key) = key else {
        return Err(invalid("missing key".to_owned()));
    };
    keystroke.key = key;
    keystroke.key_char = None;
    validate_keystroke(&keystroke).map_err(|error| match error {
        SettingsError::Invalid { message, .. } => {
            SettingsError::invalid("keystroke", format!("{source:?}: {message}"))
        }
        other => other,
    })?;
    Ok(keystroke)
}

/// Returns the canonical text for a keystroke.
///
/// Modifiers print in `ctrl-alt-shift-fn-super` order. The key
/// prints last. A `-` key prints as a trailing `-`, so `ctrl--`
/// is the text for Ctrl+Minus. `key_char` is not printed.
pub fn keystroke_to_string(keystroke: &Keystroke) -> String {
    let mut parts: Vec<String> = Vec::new();
    if keystroke.modifiers.control {
        parts.push("ctrl".to_owned());
    }
    if keystroke.modifiers.alt {
        parts.push("alt".to_owned());
    }
    if keystroke.modifiers.shift {
        parts.push("shift".to_owned());
    }
    if keystroke.modifiers.function {
        parts.push("fn".to_owned());
    }
    if keystroke.modifiers.platform {
        parts.push("super".to_owned());
    }
    parts.push(keystroke.key.clone());
    parts.join("-")
}

/// Compares two keystrokes by modifiers and key only.
///
/// This ignores `key_char`. Use it for conflicts and event matching.
pub fn keystrokes_match(first: &Keystroke, second: &Keystroke) -> bool {
    first.modifiers == second.modifiers && first.key == second.key
}

/// Checks one binding against the reserved-key rules.
///
/// Rejected bindings:
///
/// - an empty key, a modifier used as a key, or a `key_char`
/// - plain `ctrl-c`, which must reach the foreground command
/// - an unmodified printable key, which must reach the PTY as typing
/// - an unmodified editing or navigation key, such as Tab or arrows
/// - a shift-only printable key, which types a character
///
/// Plain function keys, such as `f10`, are accepted. Modified
/// keys, such as `ctrl-tab` and `shift-tab`, are accepted.
pub fn validate_keystroke(keystroke: &Keystroke) -> Result<(), SettingsError> {
    validate_keystroke_for(keystroke)
}

fn validate_keystroke_for(keystroke: &Keystroke) -> Result<(), SettingsError> {
    let invalid = |message: &str| SettingsError::invalid("keystroke", message.to_owned());
    let key = keystroke.key.trim();
    if key.is_empty() {
        return Err(invalid("binding key is empty"));
    }
    if keystroke.key_char.is_some() {
        return Err(invalid("bindings do not store key_char"));
    }
    if keystroke.is_modifier_key() {
        return Err(invalid("a modifier cannot be a binding key"));
    }
    if key.chars().any(|c| c.is_control()) {
        return Err(invalid("binding key contains control characters"));
    }
    let modifiers = keystroke.modifiers;
    let only = |control: bool, alt: bool, shift: bool, platform: bool, function: bool| {
        modifiers.control == control
            && modifiers.alt == alt
            && modifiers.shift == shift
            && modifiers.platform == platform
            && modifiers.function == function
    };
    if only(true, false, false, false, false) && key == "c" {
        return Err(invalid("ctrl-c is reserved for the foreground command"));
    }
    let function_key = parse_function_key(key).is_some();
    if !modifiers.modified() {
        if key.chars().count() == 1 {
            return Err(invalid(
                "an unmodified printable key types into the terminal",
            ));
        }
        if !function_key {
            return Err(invalid(
                "an unmodified editing or navigation key belongs to the terminal",
            ));
        }
        return Ok(());
    }
    if only(false, false, true, false, false) && !function_key && key != "tab" {
        return Err(invalid("a shift-only key types a character"));
    }
    Ok(())
}

fn parse_function_key(key: &str) -> Option<u32> {
    let number: u32 = key.strip_prefix('f')?.parse().ok()?;
    (1..=35).contains(&number).then_some(number)
}
