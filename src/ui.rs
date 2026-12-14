//! Standalone session manager. The terminal pane has no dependency on this shell.
mod controls;
pub mod notebook;
mod popup;
mod projection;
mod status;

use std::{
    sync::{Arc, OnceLock},
    time::Instant,
};

use gpui_kit::{prelude::*, *};

use crate::{
    core::{CommandEventKind, CommandState, CommandStatus, Palette},
    launch::LaunchSpec,
    notify,
    pane::{Pane, PanePreferences},
    settings::{
        KeyBindingAction, KeyBindings, PaletteChoice, Settings, SettingsChange, SettingsHandle,
        SettingsUpdate, keystrokes_match,
    },
    theme::Theme,
};
use controls::{Motion, chrome_base, chrome_wash, error_wash, frost_gradient, frost_wash};
use notebook::{GUTTER, HEADER, NotebookSurface, STATUS};
use popup::{Command, Popup};

struct Tab {
    pane: Entity<Pane>,
    _focus: Subscription,
    _metadata: Subscription,
    last_notice: u64,
    armed: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Axis {
    Columns,
    Rows,
}

#[derive(Clone, Copy)]
struct Split {
    first: usize,
    second: usize,
    axis: Axis,
    ratio: f32,
    second_focused: bool,
}

impl Split {
    fn peer(self, index: usize) -> Option<usize> {
        if self.first == index {
            Some(self.second)
        } else if self.second == index {
            Some(self.first)
        } else {
            None
        }
    }

    fn after_close(mut self, removed: usize) -> Option<Self> {
        if self.peer(removed).is_some() {
            return None;
        }
        self.first -= usize::from(self.first > removed);
        self.second -= usize::from(self.second > removed);
        Some(self)
    }
}

/// Tabs visible in the sheet, in layout order. A split shows both panes;
/// otherwise only the active tab is visible.
fn visible_tabs(splits: &[Split], active: usize) -> Vec<usize> {
    match splits.iter().find(|split| split.peer(active).is_some()) {
        Some(split) => vec![split.first, split.second],
        None => vec![active],
    }
}

pub struct Workspace {
    root: LaunchSpec,
    root_directory_fallback: bool,
    tabs: Vec<Tab>,
    active: usize,
    splits: Vec<Split>,
    dragging: bool,
    reveal: notebook::Reveal,
    popup: Option<Popup>,
    popup_focus: FocusHandle,
    toolbar: FocusHandle,
    choice: usize,
    scroll: ScrollHandle,
    query: String,
    motion: Motion,
    high_contrast: bool,
    reduce_transparency: bool,
    error_tint: bool,
    blurred: bool,
    status: status::Status,
    notifications: notify::Settings,
    settings: Settings,
    font_family: String,
    settings_handle: Option<Arc<SettingsHandle>>,
    settings_error: Option<String>,
    settings_load_error: Option<String>,
    error_wash: f32,
    error_from: f32,
    error_to: f32,
    error_since: Option<Instant>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(handle) = self.settings_handle.as_ref() {
            handle.stop();
        }
    }
}

/// Creates a workspace with the built-in startup preferences.
pub fn workspace(root: LaunchSpec, window: &mut Window, cx: &mut Context<Workspace>) -> Workspace {
    workspace_with_settings(root, false, Settings::default(), None, window, cx)
}

/// Creates a workspace with explicit startup preferences.
pub fn workspace_with_settings(
    root: LaunchSpec,
    root_directory_fallback: bool,
    settings: Settings,
    settings_handle: Option<Arc<SettingsHandle>>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    let font_family = settings.font.grid.clone();
    let mut view = Workspace {
        root,
        root_directory_fallback,
        tabs: Vec::new(),
        active: 0,
        splits: Vec::new(),
        dragging: false,
        reveal: notebook::Reveal::default(),
        popup: None,
        popup_focus: cx.focus_handle(),
        toolbar: cx.focus_handle(),
        choice: 0,
        scroll: ScrollHandle::new(),
        query: String::new(),
        motion: Motion::with_reduced(settings.reduce_motion),
        high_contrast: settings.high_contrast,
        reduce_transparency: settings.reduce_transparency,
        error_tint: settings.error_tint,
        blurred: false,
        status: status::Status::from_fields(&settings.status_fields),
        notifications: notify::Settings::from_preferences(&settings),
        settings,
        font_family,
        settings_handle,
        settings_error: None,
        settings_load_error: None,
        error_wash: 0.,
        error_from: 0.,
        error_to: 0.,
        error_since: None,
    };
    view.open_tab(window, cx);
    // The settings worker owns the file. This task only applies the
    // values that reach the interface.
    if let Some(handle) = view.settings_handle.clone() {
        cx.spawn(async move |this, cx| {
            while let Some(change) = handle.next_change().await {
                match change {
                    SettingsChange::Updated(settings) => {
                        if this
                            .update(cx, |view, cx| view.apply_settings(settings, cx))
                            .is_err()
                        {
                            break;
                        }
                    }
                    // A rejected file keeps the last good values.
                    SettingsChange::Rejected(error) => {
                        if this
                            .update(cx, |view, cx| {
                                view.settings_load_error = Some(error.to_string());
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        })
        .detach();
    }
    let weak = cx.weak_entity();
    window.on_window_should_close(cx, move |window, cx| {
        weak.update(cx, |view, cx| {
            if view.tabs.iter().any(|tab| tab.pane.read(cx).busy()) {
                view.show(Popup::Confirm(popup::Target::Window), window, cx);
                false
            } else {
                true
            }
        })
        .unwrap_or(true)
    });
    view
}

impl Workspace {
    fn current(&self) -> &Entity<Pane> {
        &self.tabs[self.active].pane
    }

    /// Applies new settings to the running window.
    ///
    /// The palette and the scrollback budgets belong to a session. They
    /// apply to the next session. The font size, the chrome options,
    /// the status fields, the notification policy and the key bindings
    /// apply now.
    fn apply_settings(&mut self, settings: Settings, cx: &mut Context<Self>) {
        let font_size = settings.font.size;
        self.settings = settings;
        self.settings_error = None;
        self.settings_load_error = None;
        self.high_contrast = self.settings.high_contrast;
        self.reduce_transparency = self.settings.reduce_transparency;
        self.error_tint = self.settings.error_tint;
        self.motion.reduced = self.settings.reduce_motion;
        self.status = status::Status::from_fields(&self.settings.status_fields);
        self.notifications = notify::Settings::from_preferences(&self.settings);
        for tab in &self.tabs {
            tab.pane
                .update(cx, |pane, cx| pane.set_font_size(font_size, cx));
        }
        cx.notify();
    }

    /// Sends one settings change to the settings worker.
    ///
    /// The worker writes the file and publishes the new values. The
    /// window applies them when the change arrives. A failed write
    /// keeps the last good values.
    fn update_setting(&mut self, update: SettingsUpdate, cx: &mut Context<Self>) {
        let Some(handle) = self.settings_handle.clone() else {
            self.settings_error = Some("The settings service is unavailable.".into());
            cx.notify();
            return;
        };
        cx.spawn(async move |view, cx| {
            let result = handle.update(update).await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(settings) => view.apply_settings(settings, cx),
                    Err(error) => view.settings_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Builds the session options for a new pane.
    ///
    /// A launch profile may name its own palette. The profile wins
    /// over the global palette.
    fn preferences_for(&self, spec: &LaunchSpec, directory_fallback: bool) -> PanePreferences {
        let palette = match spec.palette.unwrap_or(self.settings.palette) {
            PaletteChoice::Dark => &self.settings.dark_palette,
            PaletteChoice::Light => &self.settings.light_palette,
            PaletteChoice::Custom => &self.settings.custom_palette,
        };
        PanePreferences {
            palette: Palette {
                foreground: palette.foreground,
                background: palette.background,
                cursor: palette.cursor,
                ansi: palette.ansi_colors(),
            },
            scrollback_lines: self.settings.history.max_lines.min(usize::MAX as u64) as usize,
            scrollback_bytes: self.settings.history.max_bytes.min(usize::MAX as u64) as usize,
            font_size: self.settings.font.size,
            font_family: self.font_family.clone(),
            directory_fallback,
        }
    }

    fn remember_pane(&mut self) {
        if let Some(pair) = self
            .splits
            .iter_mut()
            .find(|pair| pair.peer(self.active).is_some())
        {
            pair.second_focused = self.active == pair.second;
        }
    }

    fn focus_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_pane();
        self.current().focus_handle(cx).focus(window, cx);
    }

    /// Focus the pane that owns the session. The tab switches when the
    /// pane lives in another tab of this window. A session that no longer
    /// exists is ignored.
    fn focus_session(&mut self, session: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.pane.read(cx).session_id() == Some(session))
        else {
            return;
        };
        self.active = index;
        self.remember_pane();
        window.activate_window();
        self.tabs[index].pane.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// Raise a notice for the latest command in the focused pane. The
    /// action ignores the policy and the threshold.
    fn notify_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.current().clone();
        let Some(frame) = pane.read(cx).frame() else {
            return;
        };
        let command = frame.command;
        let tab = &mut self.tabs[self.active];
        if command.status == CommandStatus::Running {
            tab.armed = Some(command.seq);
            return;
        }
        if tab.last_notice >= command.seq {
            return;
        }
        if !matches!(
            command.status,
            CommandStatus::Success | CommandStatus::Failure | CommandStatus::Interrupted
        ) {
            return;
        }
        tab.last_notice = command.seq;
        let settings = self.notifications.clone();
        raise_notice(&settings, window.window_handle(), command, cx);
    }

    fn open_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal = notebook::Reveal::default();
        let inherited = self.tabs.get(self.active).is_some();
        let spec = self
            .tabs
            .get(self.active)
            .map(|tab| {
                let pane = tab.pane.read(cx);
                // The directory comes from the session state. The
                // check for a usable directory runs on the worker.
                let live = pane.cwd();
                pane.new_tab_spec(Some(live.as_path()))
            })
            .unwrap_or_else(|| self.root.clone());
        let preferences = self.preferences_for(&spec, inherited || self.root_directory_fallback);
        let pane = cx.new(|cx| Pane::new_with_preferences(spec, preferences, window, cx));
        let id = pane.entity_id();
        let focus = cx.on_focus(&pane.focus_handle(cx), window, move |view, _, cx| {
            if let Some(index) = view.tabs.iter().position(|tab| tab.pane.entity_id() == id)
                && view.active != index
            {
                view.active = index;
                view.remember_pane();
                cx.notify();
            }
        });
        let get_metadata = |pane: &Pane| {
            (
                pane.title(),
                pane.status(),
                pane.exited(),
                pane.frame().and_then(|f| f.foreground.clone()),
                pane.frame()
                    .map(|f| (f.command.status, f.command.exit_code, f.command.seq)),
            )
        };
        let mut last = get_metadata(pane.read(cx));
        let handle = window.window_handle();
        // A single redraw can contain several completed commands.
        // Evaluate each once, even if focus changes before the next redraw.
        let mut evaluated = 0u64;
        let metadata = cx.observe(&pane, move |view, pane, cx| {
            let current = get_metadata(pane.read(cx));
            if last != current {
                last = current;
                cx.notify();
            }
            let Some(frame) = pane.read(cx).frame() else {
                return;
            };
            if frame.command.seq <= evaluated {
                return;
            }
            // Read the current policy for each event. A durable change
            // must also affect panes that were already running.
            let settings = view.notifications.clone();
            let Some(tab) = view.tabs.iter_mut().find(|tab| tab.pane.entity_id() == id) else {
                return;
            };
            let session = frame.command.session;
            let events = frame.command_events.clone();
            let focused = pane.read(cx).is_focused();
            for event in events.iter() {
                if event.seq <= evaluated || event.kind != CommandEventKind::Finished {
                    continue;
                }
                evaluated = event.seq;
                let armed = tab.armed == Some(event.seq);
                if armed {
                    tab.armed = None;
                }
                if event.seq <= tab.last_notice
                    || (!armed && !settings.allows(focused, event.duration))
                {
                    continue;
                }
                tab.last_notice = event.seq;
                let command = CommandState {
                    session,
                    seq: event.seq,
                    status: event.status,
                    exit_code: event.exit_code,
                    duration: event.duration,
                    started_at: None,
                };
                raise_notice(&settings, handle, command, cx);
            }
        });
        self.active = self.tabs.len();
        self.tabs.push(Tab {
            pane,
            _focus: focus,
            _metadata: metadata,
            last_notice: 0,
            armed: None,
        });
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        if index == self.active {
            self.active = self
                .peer()
                .unwrap_or_else(|| (index + 1).min(self.tabs.len() - 1));
        }
        self.reveal = notebook::Reveal::default();
        self.tabs.remove(index);
        self.active = (self.active - usize::from(self.active > index)).min(self.tabs.len() - 1);
        self.splits = self
            .splits
            .drain(..)
            .filter_map(|split| split.after_close(index))
            .collect();
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn peer(&self) -> Option<usize> {
        self.splits.iter().find_map(|s| s.peer(self.active))
    }

    fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal = notebook::Reveal::default();
        if let Some(index) = self
            .splits
            .iter()
            .position(|s| s.peer(self.active).is_some())
        {
            if self.splits[index].axis == axis {
                // Joining leaves both sessions open as independent tabs.
                self.splits.remove(index);
            } else {
                self.splits[index].axis = axis;
            }
        } else {
            let first = self.active;
            self.open_tab(window, cx);
            self.splits.push(Split {
                first,
                second: self.active,
                axis,
                ratio: 0.5,
                second_focused: true,
            });
        }
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn resize_split(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = false;
            return;
        }
        if let Some(split) = self
            .splits
            .iter_mut()
            .find(|s| s.peer(self.active).is_some())
        {
            let size = window.viewport_size();
            let ratio = match split.axis {
                Axis::Columns => (event.position.x - px(GUTTER)) / (size.width - px(GUTTER * 2.)),
                Axis::Rows => (event.position.y - px(HEADER)) / (size.height - px(HEADER + STATUS)),
            };
            split.ratio = ratio.clamp(0.2, 0.8);
            cx.notify();
        }
    }

    fn sheet(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut sheet = NotebookSurface::Terminal.sheet();
        let Some(split) = self.splits.iter().find(|s| s.peer(self.active).is_some()) else {
            return sheet.child(self.current().clone());
        };
        let columns = split.axis == Axis::Columns;
        let size = window.viewport_size();
        let space = if columns {
            size.width - px(GUTTER * 2.)
        } else {
            size.height - px(HEADER + STATUS)
        };
        let first = (space - px(8.)) * split.ratio;
        let divider = div()
            .id("divider")
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .role(Role::Splitter)
            .aria_label("Resize panes")
            .when(columns, |d| {
                d.w(px(8.)).h_full().cursor(CursorStyle::ResizeColumn)
            })
            .when(!columns, |d| {
                d.h(px(8.)).w_full().cursor(CursorStyle::ResizeRow)
            })
            .hover(|d| d.bg(rgba(0xffffff22)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    view.dragging = true;
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .bg(rgb(0x666666))
                    .when(columns, |d| d.w(px(1.)).h_full())
                    .when(!columns, |d| d.h(px(1.)).w_full()),
            );
        if !columns {
            sheet = sheet.flex_col();
        }
        sheet
            .child(
                div()
                    .flex_none()
                    .overflow_hidden()
                    .when(columns, |d| d.w(first).h_full())
                    .when(!columns, |d| d.h(first).w_full())
                    .child(self.tabs[split.first].pane.clone()),
            )
            .child(divider)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .child(self.tabs[split.second].pane.clone()),
            )
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let focused = self.current().focus_handle(cx).is_focused(window);
        let alternate = focused && self.current().read(cx).frame().is_some_and(|f| f.alternate);
        if let Some(popup) = self.popup {
            self.popup_key(popup, key, window, cx);
        } else if let Some(command) =
            shortcut(&self.settings.keybindings, key, self.active, alternate)
        {
            self.execute(command, window, cx);
        } else if !focused {
            match key.key.as_str() {
                "tab" if key.modifiers.shift => window.focus_prev(cx),
                "tab" => window.focus_next(cx),
                "escape" => self.focus_grid(window, cx),
                _ => return,
            }
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }
}

static DEFAULT_BINDINGS: OnceLock<KeyBindings> = OnceLock::new();

/// Returns true when one action still uses its built-in binding.
fn binding_is_default(bindings: &KeyBindings, action: KeyBindingAction) -> bool {
    let defaults = DEFAULT_BINDINGS.get_or_init(KeyBindings::default);
    keystrokes_match(bindings.get(action), defaults.get(action))
}

/// Returns the command for one key press.
///
/// The stored key bindings decide the answer. The comparison ignores
/// the typed character, so an input method event still matches. The
/// plain function keys stay available when no alternate screen program
/// owns the keyboard. Compatibility aliases disappear after the user
/// edits the related action.
fn shortcut(
    bindings: &KeyBindings,
    key: &Keystroke,
    active: usize,
    alternate: bool,
) -> Option<Command> {
    use Command::*;
    let action = bindings.action_for(key).or_else(|| {
        // The old zoom shortcut accepted both the plus and equal key.
        // Keep that behaviour for the built-in binding. A custom zoom
        // binding uses the exact stored keystroke.
        if binding_is_default(bindings, KeyBindingAction::ZoomIn)
            && key.modifiers.control
            && !key.modifiers.alt
            && !key.modifiers.platform
            && matches!(key.key.to_ascii_lowercase().as_str(), "+" | "=")
        {
            Some(KeyBindingAction::ZoomIn)
        } else {
            None
        }
    });
    if let Some(action) = action {
        return match action {
            KeyBindingAction::NewTab => Some(New),
            KeyBindingAction::NewWindow => Some(NewWindow),
            KeyBindingAction::CloseTab => Some(Close(active)),
            KeyBindingAction::Copy => Some(Copy),
            KeyBindingAction::Paste => Some(Paste),
            KeyBindingAction::Search => Some(Show(Popup::Search)),
            KeyBindingAction::SplitColumns => Some(Split(Axis::Columns)),
            KeyBindingAction::SplitRows => Some(Split(Axis::Rows)),
            KeyBindingAction::FocusPeer => Some(Peer),
            KeyBindingAction::NextTab => Some(Cycle(false)),
            KeyBindingAction::PreviousTab => Some(Cycle(true)),
            KeyBindingAction::ZoomIn => Some(Zoom(1)),
            KeyBindingAction::ZoomOut => Some(Zoom(-1)),
            KeyBindingAction::ZoomReset => Some(Zoom(0)),
            KeyBindingAction::Menu => Some(Show(Popup::Menu)),
            KeyBindingAction::Toolbar => Some(Toolbar),
        };
    }
    // A key without a stored binding keeps its old meaning. The
    // terminal owns the keys that carry Alt or the platform modifier.
    let m = key.modifiers;
    if m.alt || m.platform {
        return None;
    }
    match (m.control, m.shift, key.key.to_ascii_lowercase().as_str()) {
        (false, false, "f10")
            if !alternate && binding_is_default(bindings, KeyBindingAction::Menu) =>
        {
            Some(Show(Popup::Menu))
        }
        (false, false, "f6")
            if !alternate && binding_is_default(bindings, KeyBindingAction::Toolbar) =>
        {
            Some(Toolbar)
        }
        _ => None,
    }
}

/// Formats a key binding for the menu.
fn shortcut_label(keystroke: &Keystroke) -> String {
    let mut parts: Vec<String> = Vec::new();
    if keystroke.modifiers.control {
        parts.push("Ctrl".to_owned());
    }
    if keystroke.modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if keystroke.modifiers.shift {
        parts.push("Shift".to_owned());
    }
    if keystroke.modifiers.function {
        parts.push("Fn".to_owned());
    }
    if keystroke.modifiers.platform {
        parts.push("Super".to_owned());
    }
    parts.push(keystroke.key.clone());
    parts.join(" ")
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = cx.global::<Theme>().accent;
        let blur = cx.global::<Theme>().blur && !self.high_contrast && !self.reduce_transparency;
        if self.blurred != blur {
            window.set_background_appearance(if blur {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            });
            self.blurred = blur;
        }
        let width = f32::from(window.viewport_size().width);
        let footer = self.footer(width, cx);
        self.motion.tick(window);
        // Error chrome follows the focused pane's own result. It derives
        // from failure only and fades over 160 ms, or at once when motion
        // is reduced. High contrast keeps the text cue and no wash.
        let failed = !self.high_contrast
            && self.error_tint
            && self
                .current()
                .read(cx)
                .frame()
                .is_some_and(|frame| frame.command.status == CommandStatus::Failure);
        let target = if failed { 1. } else { 0. };
        if self.error_to != target {
            self.error_from = self.error_wash;
            self.error_to = target;
            self.error_since = Some(Instant::now());
        }
        if let Some(started) = self.error_since {
            let step = if self.motion.reduced {
                1.
            } else {
                (started.elapsed().as_secs_f32() / 0.16).min(1.)
            };
            self.error_wash = self.error_from + (self.error_to - self.error_from) * step;
            if step < 1. {
                window.request_animation_frame();
            } else {
                self.error_since = None;
            }
        }
        div()
            .id("workspace")
            .aria_label("rterm")
            .role(Role::Window)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .px(px(GUTTER))
            .overflow_hidden()
            .font_family(crate::fonts::configured().ui.clone())
            .text_size(px(13.))
            .text_color(rgb(0x22303b))
            .bg(chrome_base(self.high_contrast, blur))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(!self.high_contrast, |layer| layer.bg(chrome_wash(accent))),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(blur, |layer| layer.bg(frost_gradient())),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(blur, |layer| layer.bg(frost_wash(accent))),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when(self.error_wash > 0.01, |layer| {
                        layer.bg(error_wash(self.error_wash))
                    }),
            )
            .capture_key_down(cx.listener(Self::key))
            .on_modifiers_changed(cx.listener(|view, _, _, cx| {
                if view.reveal.hovered.is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|view, event, window, cx| {
                view.resize_split(event, window, cx);
                view.motion.drag(event, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(self.strip(window, cx))
            .child(self.sheet(window, cx))
            .child(footer)
            .when_some(self.popup, |root, popup| {
                root.child(self.panel(popup, window, cx))
            })
    }
}

/// Raise a completion notice for one session. The notice carries the exit
/// code and the duration only. Command text and output never leave the
/// session. The notice service runs on its own thread because it waits
/// for the user.
fn raise_notice(
    settings: &notify::Settings,
    handle: AnyWindowHandle,
    command: CommandState,
    cx: &mut Context<Workspace>,
) {
    let Some(notice) = notify::Notice::for_command(&command) else {
        return;
    };
    let Some(slot) = notify::Slot::acquire() else {
        return;
    };
    let settings = settings.clone();
    let session = command.session;
    let (sender, receiver) = async_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("rterm-notify".into())
        .spawn(move || {
            let _slot = slot;
            let _ = sender.send_blocking(notify::show(&settings, &notice));
        });
    cx.spawn(async move |this, cx| {
        if let Ok(true) = receiver.recv().await {
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |view, cx| {
                    view.focus_session(session, window, cx);
                });
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{Axis, Command, Keystroke, Split, shortcut, visible_tabs};
    use crate::settings::KeyBindings;

    fn default() -> KeyBindings {
        KeyBindings::default()
    }

    #[test]
    fn shortcuts_leave_interrupt_and_shell_keys_to_the_pty() {
        assert_eq!(
            shortcut(
                &default(),
                &Keystroke::parse("ctrl-shift-n").unwrap(),
                1,
                false
            ),
            Some(Command::NewWindow)
        );
        for key in ["ctrl-c", "ctrl-w", "ctrl-t", "ctrl-v", "ctrl-f", "tab"] {
            assert_eq!(
                shortcut(&default(), &Keystroke::parse(key).unwrap(), 2, false),
                None
            );
        }
        assert_eq!(
            shortcut(
                &default(),
                &Keystroke::parse("ctrl-shift-w").unwrap(),
                2,
                false
            ),
            Some(Command::Close(2))
        );
    }

    #[test]
    fn stored_bindings_replace_the_built_in_shortcuts() {
        let mut bindings = default();
        bindings.set(
            crate::settings::KeyBindingAction::NewTab,
            Keystroke::parse("ctrl-alt-n").unwrap(),
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-alt-n").unwrap(),
                0,
                false
            ),
            Some(Command::New)
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-shift-t").unwrap(),
                0,
                false
            ),
            None
        );
    }

    #[test]
    fn editing_an_action_removes_its_compatibility_aliases() {
        use crate::settings::KeyBindingAction;

        let mut bindings = default();
        for source in ["ctrl-=", "ctrl-shift-=", "ctrl-+", "ctrl-shift-+"] {
            assert_eq!(
                shortcut(&bindings, &Keystroke::parse(source).unwrap(), 0, false),
                Some(Command::Zoom(1)),
                "{source}"
            );
        }
        bindings.set(
            KeyBindingAction::ZoomIn,
            Keystroke::parse("ctrl-alt-i").unwrap(),
        );
        for source in ["ctrl-=", "ctrl-shift-=", "ctrl-+", "ctrl-shift-+"] {
            assert_eq!(
                shortcut(&bindings, &Keystroke::parse(source).unwrap(), 0, false),
                None,
                "{source}"
            );
        }

        bindings.set(
            KeyBindingAction::Menu,
            Keystroke::parse("ctrl-alt-m").unwrap(),
        );
        assert_eq!(
            shortcut(&bindings, &Keystroke::parse("f10").unwrap(), 0, false),
            None
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-shift-f10").unwrap(),
                0,
                false
            ),
            None
        );
    }

    #[test]
    fn input_method_events_still_match_a_binding() {
        let mut event = Keystroke::parse("ctrl-shift-t").unwrap();
        event.key_char = Some("т".into());
        assert_eq!(shortcut(&default(), &event, 0, false), Some(Command::New));
    }

    #[test]
    fn fullscreen_function_keys_reach_the_application() {
        for (key, explicit, command) in [
            ("f6", "ctrl-shift-f6", Command::Toolbar),
            ("f10", "ctrl-shift-f10", Command::Show(super::Popup::Menu)),
        ] {
            let plain = Keystroke::parse(key).unwrap();
            assert_eq!(shortcut(&default(), &plain, 0, false), Some(command));
            assert_eq!(shortcut(&default(), &plain, 0, true), None);
            let explicit = Keystroke::parse(explicit).unwrap();
            assert_eq!(shortcut(&default(), &explicit, 0, true), Some(command));
        }
    }

    #[test]
    fn popup_backdrop_copies_every_visible_pane_in_layout_order() {
        let split = |axis| Split {
            first: 1,
            second: 4,
            axis,
            ratio: 0.5,
            second_focused: false,
        };
        assert_eq!(visible_tabs(&[split(Axis::Columns)], 1), vec![1, 4]);
        assert_eq!(visible_tabs(&[split(Axis::Columns)], 4), vec![1, 4]);
        assert_eq!(visible_tabs(&[split(Axis::Rows)], 1), vec![1, 4]);
        assert_eq!(visible_tabs(&[split(Axis::Rows)], 4), vec![1, 4]);
        assert_eq!(visible_tabs(&[], 2), vec![2]);
        assert_eq!(visible_tabs(&[split(Axis::Columns)], 3), vec![3]);
    }

    #[test]
    fn closing_a_neighbor_preserves_split_order() {
        let split = Split {
            first: 1,
            second: 4,
            axis: Axis::Rows,
            ratio: 0.6,
            second_focused: false,
        };
        assert_eq!(split.after_close(0).unwrap().peer(0), Some(3));
        assert_eq!(split.after_close(2).unwrap().peer(3), Some(1));
        assert!(split.after_close(1).is_none());
        assert!(split.after_close(4).is_none());
    }

    #[test]
    fn the_dark_palette_matches_the_terminal_default() {
        use crate::settings::AnsiPalette;
        let palette = AnsiPalette::DARK;
        let terminal = crate::core::Palette::default();
        assert_eq!(palette.foreground, terminal.foreground);
        assert_eq!(palette.background, terminal.background);
        assert_eq!(palette.cursor, terminal.cursor);
        assert_eq!(palette.ansi_colors(), terminal.ansi);
    }

    #[test]
    fn the_light_palette_has_readable_contrast() {
        use crate::settings::AnsiPalette;
        let palette = AnsiPalette::LIGHT;
        let foreground = luminance(palette.foreground);
        let background = luminance(palette.background);
        assert!(
            (foreground - background).abs() > 0.5,
            "foreground {foreground} background {background}"
        );
    }

    /// The relative luminance of a colour as a value from 0 to 1.
    fn luminance(colour: u32) -> f32 {
        let channel = |shift: u32| {
            let value = ((colour >> shift) & 0xff) as f32 / 255.;
            if value <= 0.03928 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
}
