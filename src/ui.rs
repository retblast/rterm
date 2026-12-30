//! Standalone session manager. The terminal pane has no dependency on this shell.
mod branches;
mod controls;
mod memory;
pub mod notebook;
mod popup;
mod prefs;
mod status;
mod tree;

use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{Arc, OnceLock},
    time::Instant,
};

use gpui::{prelude::*, *};

use crate::{
    core::{CommandEventKind, CommandState, CommandStatus, Palette},
    launch::{LaunchProfiles, LaunchSpec, TargetInventory, start_discovery},
    layout::{
        GroupState, LayoutService, MAX_WINDOW_DIMENSION, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
        PaneState, WindowState, restored_spec,
    },
    notify,
    pane::{Pane, PanePreferences},
    settings::{
        KeyBindingAction, KeyBindings, PaletteChoice, Settings, SettingsChange, SettingsHandle,
        keystrokes_match,
    },
    theme::Theme,
};
use controls::{context_wash, error_wash};
use meniscus_ui::{compositor, panel, toast};
use notebook::{GUTTER, HEADER, STATUS};
use popup::{Command, Popup};
use tree::{
    Axis, FocusDirection, PaneGroup, PaneId, PaneZoom, Rect, SplitId, SplitTree, TabId, TreeLayout,
    WindowId, clamp_ratio, directional_target, divider_bounds, layout_tree,
};

struct Tab {
    pane_id: PaneId,
    pane: Entity<Pane>,
    title_prefix: String,
    _focus: Subscription,
    _metadata: Subscription,
    last_notice: u64,
    armed: Option<u64>,
    sticky_failure: Option<i32>,
}

impl Tab {
    fn display_title(&self, pane: &Pane) -> String {
        if self.title_prefix.is_empty() {
            pane.title()
        } else {
            format!("{} {}", self.title_prefix, pane.title())
        }
    }
}

/// The live state that moves with one pane between windows.
///
/// The pane entity is cloned, not recreated. Its terminal session,
/// selection, snapshot, and command result therefore remain attached to
/// the same process.
#[derive(Clone)]
struct TransferTab {
    pane_id: PaneId,
    pane: Entity<Pane>,
    title_prefix: String,
    last_notice: u64,
    armed: Option<u64>,
    sticky_failure: Option<i32>,
}

/// One complete notebook group and all of its live panes.
#[derive(Clone)]
struct GroupTransfer {
    group: PaneGroup,
    tabs: Vec<TransferTab>,
}

/// A live workspace registered for cross-window transfers.
struct WindowRegistration {
    id: WindowId,
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
}

/// A destination shown in the tab overview.
#[derive(Clone)]
struct WindowInfo {
    id: WindowId,
    label: String,
}

thread_local! {
    static WINDOW_REGISTRY: RefCell<Vec<WindowRegistration>> = const { RefCell::new(Vec::new()) };
    static LAYOUT_KEYS: RefCell<HashMap<u64, u64>> = RefCell::new(HashMap::new());
}

pub(crate) struct WorkspaceOptions {
    pub(crate) root: LaunchSpec,
    pub(crate) root_directory_fallback: bool,
    pub(crate) settings: Settings,
    pub(crate) settings_handle: Option<Arc<SettingsHandle>>,
    pub(crate) layout_service: Option<Arc<LayoutService>>,
    pub(crate) layout_key: Option<u64>,
}

pub struct Workspace {
    window_id: WindowId,
    root: LaunchSpec,
    root_directory_fallback: bool,
    tabs: Vec<Tab>,
    groups: Vec<PaneGroup>,
    active: PaneId,
    dragging: Option<SplitId>,
    tree_layout: TreeLayout,
    zoom: PaneZoom,
    grouped_reveal: meniscus_ui::theme::tab::GroupedTabReveal,
    popup: Option<Popup>,
    popup_focus: FocusHandle,
    root_focus: FocusHandle,
    panel_motion: popup::PanelMotion,
    footer_motion: popup::PanelMotion,
    memory_panel: Option<memory::MemoryPanel>,
    branch_panel: Option<branches::BranchPanel>,
    toast: Option<toast::ToastData>,
    toast_at: Option<Instant>,
    toolbar: FocusHandle,
    choice: usize,
    scroll: meniscus_ui::controls::PageScroll,
    branch_scroll: meniscus_ui::controls::PageScroll,
    query: String,
    /// Live Meniscus text input for Search/TargetInput/Prefix popups.
    input: Option<Entity<meniscus_ui::text_input::InputState>>,
    _input_sub: Option<Subscription>,
    /// Search modes chosen in the find popup.
    search_case: bool,
    search_regex: bool,
    high_contrast: bool,
    reduce_transparency: bool,
    error_tint: bool,
    status: status::Status,
    notifications: notify::Settings,
    settings: Settings,
    font_family: String,
    settings_handle: Option<Arc<SettingsHandle>>,
    settings_error: Option<String>,
    settings_load_error: Option<String>,
    layout_service: Option<Arc<LayoutService>>,
    layout_key: Option<u64>,
    layout_dirty: bool,
    _window_bounds: Subscription,
    target_inventory: TargetInventory,
    target_discovery_pending: bool,
    error_wash: f32,
    error_from: f32,
    error_to: f32,
    error_since: Option<Instant>,
    /// The axis the split button uses on the next click. Flips between
    /// the two axes on every click.
    split_pending: Axis,
    /// True while the pointer hovers the split button. Holding Alt on
    /// hover arms the opposite axis, the same way the tab reveal works.
    split_hovered: bool,
    /// Increments every time the visible split direction changes, so the
    /// icon animation replays.
    split_icon_nonce: u64,
    /// The angle the split icon showed before the last change.
    split_icon_from: f32,
    split_icon_to: f32,
    split_icon_started: Option<Instant>,
    /// Panes whose session ended. Drained at the top of the next frame,
    /// where the window is available.
    exited_panes: Vec<PaneId>,
    /// Opt-in UI snapshot socket, started only when
    /// `GPUI_UI_SNAPSHOT_SOCKET` names a non-empty path. Dropping the
    /// handle stops the server and removes the socket file.
    _snapshot_ipc: Option<gpui::UiSnapshotIpcHandle>,
}

impl Drop for Workspace {
    fn drop(&mut self) {
        if let Some(handle) = self.settings_handle.as_ref() {
            handle.stop();
        }
        unregister_workspace(self.window_id);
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
    workspace_with_settings_and_start(
        WorkspaceOptions {
            root,
            root_directory_fallback,
            settings,
            settings_handle,
            layout_service: None,
            layout_key: None,
        },
        true,
        window,
        cx,
    )
}

/// Creates a workspace that shares the application layout writer.
pub(crate) fn workspace_with_settings_and_layout(
    options: WorkspaceOptions,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    workspace_with_settings_and_start(options, true, window, cx)
}

/// Creates an empty workspace that shares the application layout writer.
pub(crate) fn empty_workspace_with_settings_and_layout(
    options: WorkspaceOptions,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    workspace_with_settings_and_start(options, false, window, cx)
}

/// Creates a workspace from saved layout state.
///
/// Every saved pane starts a fresh local session. The saved command,
/// environment, process, output, and remote target are not available here.
pub(crate) fn restored_workspace_with_settings(
    state: &WindowState,
    profiles: &LaunchProfiles,
    options: WorkspaceOptions,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    let restored = state
        .groups
        .iter()
        .map(|group| {
            let pane_ids = (0..group.panes.len())
                .map(|_| PaneId::next())
                .collect::<Vec<_>>();
            SplitTree::from_layout_nodes(&group.nodes, &pane_ids)
                .map(|tree| (group, pane_ids, tree))
        })
        .collect::<Option<Vec<_>>>();

    let mut view = workspace_with_settings_and_start(options, false, window, cx);
    let Some(restored) = restored else {
        view.open_tab(window, cx);
        return view;
    };
    for (group, pane_ids, tree) in restored {
        for (pane_state, pane_id) in group.panes.iter().zip(pane_ids.iter().copied()) {
            let spec = restored_spec(pane_state, profiles);
            view.create_tab_with_id(pane_id, spec, true, true, window, cx);
        }
        let focused = pane_ids
            .get(group.focused)
            .copied()
            .or_else(|| pane_ids.first().copied());
        let Some(focused) = focused else {
            continue;
        };
        view.groups.push(PaneGroup {
            id: TabId::next(),
            tree,
            focused,
        });
    }
    if view.groups.is_empty() {
        view.open_tab(window, cx);
        return view;
    }
    let active = view
        .groups
        .get(state.active_group)
        .or_else(|| view.groups.first())
        .map(|group| group.focused);
    if let Some(active) = active {
        view.active = active;
        view.remember_pane();
        view.focus_grid(window, cx);
    }
    view.layout_dirty = true;
    view
}

fn workspace_with_settings_and_start(
    options: WorkspaceOptions,
    start_tab: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Workspace {
    let WorkspaceOptions {
        root,
        root_directory_fallback,
        settings,
        settings_handle,
        layout_service,
        layout_key,
    } = options;
    let font_family = settings.font.grid.clone();
    let layout_dirty = layout_service.is_some();
    let window_bounds = cx.observe_window_bounds(window, |view, _, cx| {
        view.layout_dirty = true;
        cx.notify();
    });
    let snapshot_ipc = match std::env::var("GPUI_UI_SNAPSHOT_SOCKET") {
        Ok(path) if !path.is_empty() => {
            window.set_ui_snapshot_enabled(true);
            match window.start_ui_snapshot_socket(path, cx) {
                Ok(handle) => {
                    log::info!("UI snapshot socket started");
                    Some(handle)
                }
                Err(error) => {
                    log::warn!("failed to start UI snapshot socket: {error}");
                    None
                }
            }
        }
        _ => None,
    };
    let mut view = Workspace {
        window_id: WindowId::next(),
        root,
        root_directory_fallback,
        tabs: Vec::new(),
        groups: Vec::new(),
        // The first open tab replaces this provisional identity.
        active: PaneId::next(),
        dragging: None,
        tree_layout: TreeLayout::default(),
        zoom: PaneZoom::default(),
        grouped_reveal: meniscus_ui::theme::tab::GroupedTabReveal::default(),
        popup: None,
        popup_focus: cx.focus_handle(),
        root_focus: cx.focus_handle(),
        panel_motion: popup::PanelMotion::default(),
        footer_motion: popup::PanelMotion::default(),
        memory_panel: None,
        branch_panel: None,
        toast: None,
        toast_at: None,
        toolbar: cx.focus_handle(),
        choice: 0,
        scroll: meniscus_ui::controls::PageScroll::default(),
        branch_scroll: meniscus_ui::controls::PageScroll::default(),
        query: String::new(),
        input: None,
        _input_sub: None,
        search_case: false,
        search_regex: false,
        high_contrast: settings.high_contrast,
        reduce_transparency: settings.reduce_transparency,
        error_tint: settings.error_tint,
        status: status::Status::from_fields(&settings.status_fields),
        notifications: notify::Settings::from_preferences(&settings),
        settings,
        font_family,
        settings_handle,
        settings_error: None,
        settings_load_error: None,
        layout_service,
        layout_key,
        layout_dirty,
        _window_bounds: window_bounds,
        target_inventory: TargetInventory::default(),
        target_discovery_pending: false,
        error_wash: 0.,
        error_from: 0.,
        error_to: 0.,
        error_since: None,
        split_pending: Axis::Columns,
        split_hovered: false,
        split_icon_nonce: 0,
        split_icon_from: 0.,
        split_icon_to: 0.,
        split_icon_started: None,
        exited_panes: Vec::new(),
        _snapshot_ipc: snapshot_ipc,
    };
    if start_tab {
        view.open_tab(window, cx);
    }
    // Container discovery runs on its own worker. The UI receives one
    // immutable snapshot and never waits for a target client.
    view.refresh_target_inventory(cx);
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
            view.persist_layout(window, cx);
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

/// Builds the session options for a pane outside of a workspace.
///
/// The quick terminal uses the same rules as a pane of the workspace. A
/// launch profile may name its own palette. The profile wins over the
/// global palette.
pub fn pane_preferences(
    settings: &Settings,
    font_family: &str,
    spec: &LaunchSpec,
    directory_fallback: bool,
    launch_fallback: bool,
) -> PanePreferences {
    let palette = match spec.palette.unwrap_or(settings.palette) {
        PaletteChoice::Dark => &settings.dark_palette,
        PaletteChoice::Light => &settings.light_palette,
        PaletteChoice::Custom => &settings.custom_palette,
    };
    PanePreferences {
        palette: Palette {
            foreground: palette.foreground,
            background: palette.background,
            cursor: palette.cursor,
            ansi: palette.ansi_colors(),
        },
        scrollback_lines: settings.history.max_lines.min(usize::MAX as u64) as usize,
        scrollback_bytes: settings.history.max_bytes.min(usize::MAX as u64) as usize,
        font_size: settings.font.size,
        font_family: font_family.to_owned(),
        directory_fallback,
        launch_fallback,
    }
}

/// Registers one live workspace for cross-window group transfers.
pub(crate) fn register_workspace(
    workspace: &Entity<Workspace>,
    window: AnyWindowHandle,
    cx: &mut App,
) {
    let id = workspace.read(cx).window_key();
    let layout_key = workspace.read(cx).layout_key();
    let window_id = window.window_id().as_u64();
    let workspace = workspace.downgrade();
    WINDOW_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.retain(|entry| entry.id != id && entry.workspace.upgrade().is_some());
        registry.push(WindowRegistration {
            id,
            workspace,
            window,
        });
    });
    if let Some(layout_key) = layout_key {
        LAYOUT_KEYS.with(|keys| {
            keys.borrow_mut().insert(window_id, layout_key);
        });
    }
}

/// Removes and returns the layout key for one closed native window.
pub fn take_layout_key(window_id: u64) -> Option<u64> {
    LAYOUT_KEYS.with(|keys| keys.borrow_mut().remove(&window_id))
}

fn unregister_workspace(id: WindowId) {
    let _ = WINDOW_REGISTRY.try_with(|registry| {
        registry.borrow_mut().retain(|entry| entry.id != id);
    });
}

/// Returns the other live windows in a stable display order.
fn window_destinations(current: WindowId) -> Vec<WindowInfo> {
    WINDOW_REGISTRY.with(|registry| {
        let mut registry = registry.borrow_mut();
        registry.retain(|entry| entry.workspace.upgrade().is_some());
        registry
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.id != current)
            .map(|(index, entry)| WindowInfo {
                id: entry.id,
                label: format!("Window {}", index + 1),
            })
            .collect()
    })
}

/// Finds one live destination workspace.
fn window_destination(id: WindowId) -> Option<(WeakEntity<Workspace>, AnyWindowHandle)> {
    WINDOW_REGISTRY.with(|registry| {
        registry
            .borrow()
            .iter()
            .find(|entry| entry.id == id && entry.workspace.upgrade().is_some())
            .map(|entry| (entry.workspace.clone(), entry.window))
    })
}

impl Workspace {
    /// Returns the stable identity of this window.
    pub fn window_id(&self) -> u64 {
        self.window_id.value()
    }

    fn window_key(&self) -> WindowId {
        self.window_id
    }

    /// Returns the key used by the shared layout writer.
    pub(crate) fn layout_key(&self) -> Option<u64> {
        self.layout_key
    }

    fn capture_layout(&self, window: &Window, cx: &Context<Self>) -> Option<WindowState> {
        if self.groups.is_empty() {
            return None;
        }
        let size = window.viewport_size();
        let width = u32::from(size.width.round()).clamp(MIN_WINDOW_WIDTH, MAX_WINDOW_DIMENSION);
        let height = u32::from(size.height.round()).clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_DIMENSION);
        let mut groups = Vec::with_capacity(self.groups.len());
        for group in &self.groups {
            let leaves = group.tree.leaves();
            let mut panes = Vec::with_capacity(leaves.len());
            for pane_id in &leaves {
                let tab = self.tabs.iter().find(|tab| tab.pane_id == *pane_id)?;
                let pane = tab.pane.read(cx);
                let profile = pane.profile_name().map(str::to_owned);
                let cwd = if pane.target_is_local() {
                    let cwd = pane.cwd();
                    cwd.is_absolute().then_some(cwd)
                } else {
                    None
                };
                panes.push(PaneState { profile, cwd });
            }
            let focused = leaves
                .iter()
                .position(|pane| *pane == group.focused)
                .unwrap_or(0);
            groups.push(GroupState {
                focused,
                panes,
                nodes: group.tree.layout_nodes(),
            });
        }
        let active_group = self
            .groups
            .iter()
            .position(|group| group.contains(self.active))
            .unwrap_or(0);
        Some(WindowState {
            width,
            height,
            active_group,
            groups,
        })
    }

    fn persist_layout(&mut self, window: &Window, cx: &Context<Self>) {
        if !self.layout_dirty {
            return;
        }
        let Some(state) = self.capture_layout(window, cx) else {
            return;
        };
        if let (Some(service), Some(key)) = (self.layout_service.as_ref(), self.layout_key) {
            service.update(key, state);
            self.layout_dirty = false;
        }
    }

    fn tab(&self, pane: PaneId) -> &Tab {
        self.tabs
            .iter()
            .find(|tab| tab.pane_id == pane)
            .expect("live pane tab")
    }

    fn current_tab(&self) -> &Tab {
        self.tab(self.active)
    }

    fn current(&self) -> &Entity<Pane> {
        &self.current_tab().pane
    }

    fn group_index(&self, pane: PaneId) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.tree.contains(pane))
    }

    fn current_group(&self) -> Option<&PaneGroup> {
        self.group_index(self.active)
            .and_then(|index| self.groups.get(index))
    }

    fn peer(&self) -> Option<PaneId> {
        self.current_group()?
            .tree
            .peer_leaf(self.active)
            .filter(|peer| *peer != self.active)
    }

    fn pane_ordinal(&self, pane: PaneId) -> usize {
        self.current_group()
            .and_then(|group| {
                group
                    .tree
                    .leaves()
                    .iter()
                    .position(|candidate| *candidate == pane)
            })
            .map(|index| index + 1)
            .unwrap_or_else(|| {
                self.tabs
                    .iter()
                    .position(|tab| tab.pane_id == pane)
                    .map(|index| index + 1)
                    .unwrap_or(1)
            })
    }

    fn cycle_group(&self, reverse: bool) -> PaneId {
        notebook::cycle(&notebook::groups(self), self.active, reverse)
    }

    fn activate_pane(&mut self, pane: PaneId) {
        if !self.tabs.iter().any(|tab| tab.pane_id == pane) {
            return;
        }
        if self.zoom.is_zoomed() && self.zoom.pane() != Some(pane) {
            self.zoom.clear();
        }
        if pane != self.active {
            self.memory_panel = None;
            self.branch_panel = None;
        }
        self.active = pane;
        self.remember_pane();
        self.layout_dirty = true;
    }

    fn current_branch_id(&self) -> Option<SplitId> {
        self.current_group()?.tree.nearest_branch(self.active)
    }

    fn current_branch_axis(&self) -> Option<Axis> {
        let branch = self.current_branch_id()?;
        self.current_group()?.tree.branch_axis(branch)
    }

    /// The axis the split button uses right now.
    ///
    /// A plain click uses the pending axis. Alt held while the pointer
    /// hovers the button arms the other axis, so the button shows and
    /// splits the flipped orientation without changing the pending axis.
    fn split_effective_axis(&self, alt: bool) -> Axis {
        match alt && self.split_hovered {
            true => self.split_pending.flipped(),
            false => self.split_pending,
        }
    }

    /// Track the visible split axis for the icon animation.
    ///
    /// The icon rotates from the previous axis to the new one. The nonce
    /// remounts the icon so the animation replays on every change.
    fn note_split_axis(&mut self, axis: Axis) {
        let target = match axis {
            Axis::Columns => 0.,
            Axis::Rows => std::f32::consts::FRAC_PI_2,
        };
        if target == self.split_icon_to {
            return;
        }
        self.split_icon_from = self.split_icon_to;
        self.split_icon_to = target;
        self.split_icon_started = (!self.settings.reduce_motion).then(Instant::now);
        if self.settings.reduce_motion {
            self.split_icon_from = target;
        }
        self.split_icon_nonce += 1;
    }

    /// Clicking the split button toggles the split axis.
    ///
    /// Alt held while the pointer hovers the button splits the armed
    /// axis instead and the pending axis stays put. Otherwise the
    /// pending axis flips, so repeated clicks alternate between right
    /// and down.
    fn split_toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let alt = window.modifiers().alt;
        let axis = self.split_effective_axis(alt);
        if !(alt && self.split_hovered) {
            self.split_pending = self.split_pending.flipped();
        }
        self.split(axis, window, cx);
    }

    fn group_panes(&self, group: TabId) -> Vec<PaneId> {
        self.groups
            .iter()
            .find(|candidate| candidate.id == group)
            .map(|candidate| candidate.tree.leaves())
            .unwrap_or_default()
    }

    fn pane_is_busy(&self, pane: PaneId, cx: &Context<Self>) -> bool {
        self.tabs
            .iter()
            .find(|tab| tab.pane_id == pane)
            .is_some_and(|tab| tab.pane.read(cx).busy())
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
        self.status = status::Status::from_fields(&self.settings.status_fields);
        self.notifications = notify::Settings::from_preferences(&self.settings);
        for tab in &self.tabs {
            tab.pane.update(cx, |pane, cx| {
                pane.set_reduce_motion(self.settings.reduce_motion);
                pane.set_font_size(font_size, cx);
            });
        }
        cx.notify();
    }

    /// Refreshes the optional container inventory off the UI thread.
    ///
    /// The last valid inventory stays visible while the worker runs.
    /// Only one discovery worker can run at a time.
    fn refresh_target_inventory(&mut self, cx: &mut Context<Self>) {
        if self.target_discovery_pending {
            return;
        }
        self.target_discovery_pending = true;
        let Ok(receiver) = start_discovery() else {
            self.target_discovery_pending = false;
            return;
        };
        cx.spawn(async move |this, cx| {
            let inventory = receiver.recv().await.ok();
            let _ = this.update(cx, |view, cx| {
                view.target_discovery_pending = false;
                if let Some(inventory) = inventory {
                    view.target_inventory = inventory;
                }
                if view.popup == Some(Popup::Targets) {
                    let count = view.target_inventory.containers.len() + 2;
                    view.choice = view.choice.min(count.saturating_sub(1));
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
    fn preferences_for(
        &self,
        spec: &LaunchSpec,
        directory_fallback: bool,
        launch_fallback: bool,
    ) -> PanePreferences {
        pane_preferences(
            &self.settings,
            &self.font_family,
            spec,
            directory_fallback,
            launch_fallback,
        )
    }

    fn remember_pane(&mut self) {
        if let Some(index) = self.group_index(self.active)
            && let Some(group) = self.groups.get_mut(index)
        {
            group.focus(self.active);
        }
    }

    fn focus_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_pane();
        self.current().focus_handle(cx).focus(window, cx);
    }

    /// Applies a font zoom step to the focused pane. Used by the
    /// preferences window, which lives in its own window.
    pub(crate) fn zoom_pane(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.current().update(cx, |pane, cx| pane.zoom(delta, cx));
    }

    /// Focus the pane that owns the session. The tab switches when the
    /// pane lives in another tab of this window. A session that no longer
    /// exists is ignored.
    fn focus_session(&mut self, session: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane) = self
            .tabs
            .iter()
            .find(|tab| tab.pane.read(cx).session_id() == Some(session))
            .map(|tab| tab.pane_id)
        else {
            return;
        };
        self.activate_pane(pane);
        window.activate_window();
        self.tab(pane).pane.focus_handle(cx).focus(window, cx);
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
        let active = self.active;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.pane_id == active) else {
            return;
        };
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

    fn inherited_spec(&self, cx: &Context<Self>) -> LaunchSpec {
        let pane = self.current().read(cx);
        // The directory comes from the session state. The check for a
        // usable directory runs on the worker.
        let live = pane.cwd();
        pane.new_tab_spec(Some(live.as_path()))
    }

    fn open_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let inherited = !self.tabs.is_empty();
        let spec = if inherited {
            self.inherited_spec(cx)
        } else {
            self.root.clone()
        };
        self.open_tab_spec(spec, inherited, window, cx);
    }

    fn subscribe_tab(
        pane_id: PaneId,
        pane: &Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Subscription, Subscription) {
        let focus = cx.on_focus(&pane.focus_handle(cx), window, move |view, _, cx| {
            if view.active != pane_id && view.tabs.iter().any(|tab| tab.pane_id == pane_id) {
                view.activate_pane(pane_id);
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
                    .map(|f| (f.theme_background, f.theme_foreground)),
                pane.frame()
                    .map(|f| (f.command.status, f.command.exit_code, f.command.seq)),
                pane.cwd(),
                pane.search_error(),
            )
        };
        let mut last = get_metadata(pane.read(cx));
        let handle = window.window_handle();
        // A single redraw can contain several completed commands.
        // Evaluate each once, even if focus changes before the next redraw.
        let mut evaluated = 0u64;
        let metadata = cx.observe(pane, move |view, pane, cx| {
            let current = get_metadata(pane.read(cx));
            if last != current {
                last = current;
                if pane.read(cx).target_is_local() {
                    view.layout_dirty = true;
                }
                if pane.read(cx).session_ended() && !view.exited_panes.contains(&pane_id) {
                    view.exited_panes.push(pane_id);
                }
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
            let Some(tab) = view.tabs.iter_mut().find(|tab| tab.pane_id == pane_id) else {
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
                let previous = tab.sticky_failure;
                match event.status {
                    CommandStatus::Failure => {
                        tab.sticky_failure = Some(event.exit_code.unwrap_or(1));
                    }
                    CommandStatus::Success => {
                        tab.sticky_failure = None;
                    }
                    _ => {}
                }
                if tab.sticky_failure != previous {
                    cx.notify();
                }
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
        (focus, metadata)
    }

    fn create_tab(
        &mut self,
        spec: LaunchSpec,
        inherited: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PaneId {
        let pane_id = PaneId::next();
        self.create_tab_with_id(
            pane_id,
            spec,
            inherited || self.root_directory_fallback,
            false,
            window,
            cx,
        );
        pane_id
    }

    fn create_tab_with_id(
        &mut self,
        pane_id: PaneId,
        spec: LaunchSpec,
        directory_fallback: bool,
        launch_fallback: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preferences = self.preferences_for(&spec, directory_fallback, launch_fallback);
        let reduce_motion = self.settings.reduce_motion;
        let pane = cx.new(|cx| {
            let mut pane = Pane::new_with_preferences(spec, preferences, window, cx);
            pane.set_reduce_motion(reduce_motion);
            pane
        });
        // The textures of the images live in the windows of the app.
        // They are released when the pane goes away.
        cx.observe_release(&pane, |_, pane, cx| {
            pane.release_images(cx);
        })
        .detach();
        let (focus, metadata) = Self::subscribe_tab(pane_id, &pane, window, cx);
        self.tabs.push(Tab {
            pane_id,
            pane,
            title_prefix: String::new(),
            _focus: focus,
            _metadata: metadata,
            last_notice: 0,
            armed: None,
            sticky_failure: None,
        });
    }

    fn open_tab_spec(
        &mut self,
        spec: LaunchSpec,
        inherited: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        let pane = self.create_tab(spec, inherited, window, cx);
        self.groups.push(PaneGroup::new(TabId::next(), pane));
        self.activate_pane(pane);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn close_pane(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group_index) = self.group_index(pane) else {
            return;
        };
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        let was_active = self.active == pane;
        let removal = self.groups[group_index].remove(pane);
        if removal == tree::LeafRemoval::Missing {
            return;
        }
        self.tabs.retain(|tab| tab.pane_id != pane);
        if removal == tree::LeafRemoval::Removed {
            self.groups.remove(group_index);
        }
        if self.zoom.pane() == Some(pane) {
            self.zoom.clear();
        }
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        self.layout_dirty = true;
        if was_active {
            let candidate = self
                .groups
                .get(group_index)
                .or_else(|| {
                    group_index
                        .checked_sub(1)
                        .and_then(|index| self.groups.get(index))
                })
                .and_then(|group| {
                    let leaves = group.tree.leaves();
                    if leaves.contains(&group.focused) {
                        Some(group.focused)
                    } else {
                        leaves.first().copied()
                    }
                });
            if let Some(candidate) = candidate {
                self.activate_pane(candidate);
            }
        }
        restore_focus_after_render(window, &self.root_focus);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn close_group(&mut self, group: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self
            .groups
            .iter()
            .position(|candidate| candidate.id == group)
        else {
            return;
        };
        let panes = self.groups[index].leaves();
        if self.tabs.len() == panes.len() {
            window.remove_window();
            return;
        }
        let was_active = panes.contains(&self.active);
        self.groups.remove(index);
        self.tabs.retain(|tab| !panes.contains(&tab.pane_id));
        if self
            .zoom
            .pane()
            .is_some_and(|zoomed| panes.contains(&zoomed))
        {
            self.zoom.clear();
        }
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        self.layout_dirty = true;
        if was_active {
            let candidate = self
                .groups
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|index| self.groups.get(index))
                })
                .and_then(|group| {
                    let leaves = group.tree.leaves();
                    if leaves.contains(&group.focused) {
                        Some(group.focused)
                    } else {
                        leaves.first().copied()
                    }
                });
            if let Some(candidate) = candidate {
                self.activate_pane(candidate);
            }
        }
        restore_focus_after_render(window, &self.root_focus);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn split(&mut self, axis: Axis, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group_index) = self.group_index(self.active) else {
            return;
        };
        let limit = max_panes();
        if limit > 0 && self.groups[group_index].leaves().len() >= limit {
            self.show_toast("Pane limit reached", "Press Ctrl+Shift+T for a new tab", cx);
            return;
        }
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        self.zoom.clear();
        let first = self.active;
        let spec = self.inherited_spec(cx);
        let second = self.create_tab(spec, true, window, cx);
        if !self.groups[group_index].split_at(first, axis, second) {
            self.tabs.retain(|tab| tab.pane_id != second);
            return;
        }
        self.activate_pane(second);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn join_panes(&mut self) {
        let Some(group_index) = self.group_index(self.active) else {
            return;
        };
        let Some(branch) = self.current_branch_id() else {
            return;
        };
        let Some((detached, detached_focused)) = self.groups[group_index].detach_branch(branch)
        else {
            return;
        };
        self.groups.insert(
            group_index + 1,
            PaneGroup {
                id: TabId::next(),
                tree: detached,
                focused: detached_focused,
            },
        );
        self.zoom.clear();
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        let active = self.active;
        self.activate_pane(active);
    }

    fn group_by_id(&self, group: TabId) -> Option<&PaneGroup> {
        self.groups.iter().find(|candidate| candidate.id == group)
    }

    fn group_transfer(&self, group: TabId) -> Option<GroupTransfer> {
        let group = self.group_by_id(group)?.clone();
        let mut tabs = Vec::new();
        for pane_id in group.leaves() {
            let tab = self.tabs.iter().find(|tab| tab.pane_id == pane_id)?;
            tabs.push(TransferTab {
                pane_id: tab.pane_id,
                pane: tab.pane.clone(),
                title_prefix: tab.title_prefix.clone(),
                last_notice: tab.last_notice,
                armed: tab.armed,
                sticky_failure: tab.sticky_failure,
            });
        }
        Some(GroupTransfer { group, tabs })
    }

    fn receive_group(
        &mut self,
        transfer: GroupTransfer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.group_by_id(transfer.group.id).is_some()
            || transfer.tabs.iter().any(|tab| {
                self.tabs
                    .iter()
                    .any(|current| current.pane_id == tab.pane_id)
            })
        {
            return false;
        }
        // The terminal entity stays alive. Only its window-specific focus
        // listeners move to the destination.
        for tab in &transfer.tabs {
            tab.pane
                .update(cx, |pane, cx| pane.rebind_window(window, cx));
        }
        let mut tabs = Vec::with_capacity(transfer.tabs.len());
        for transfer_tab in transfer.tabs {
            let (focus, metadata) =
                Self::subscribe_tab(transfer_tab.pane_id, &transfer_tab.pane, window, cx);
            tabs.push(Tab {
                pane_id: transfer_tab.pane_id,
                pane: transfer_tab.pane,
                title_prefix: transfer_tab.title_prefix,
                _focus: focus,
                _metadata: metadata,
                last_notice: transfer_tab.last_notice,
                armed: transfer_tab.armed,
                sticky_failure: transfer_tab.sticky_failure,
            });
        }
        let focused = transfer.group.focused;
        self.tabs.extend(tabs);
        self.groups.push(transfer.group);
        if focused != self.active {
            self.memory_panel = None;
            self.branch_panel = None;
        }
        self.active = focused;
        self.remember_pane();
        self.layout_dirty = true;
        self.focus_grid(window, cx);
        cx.notify();
        true
    }

    fn remove_transferred_group(
        &mut self,
        group: TabId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self
            .groups
            .iter()
            .position(|candidate| candidate.id == group)
        else {
            return;
        };
        let panes = self.groups[index].leaves();
        self.groups.remove(index);
        self.tabs.retain(|tab| !panes.contains(&tab.pane_id));
        self.layout_dirty = true;
        if self
            .zoom
            .pane()
            .is_some_and(|zoomed| panes.contains(&zoomed))
        {
            self.zoom.clear();
        }
        self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
        if panes.contains(&self.active) {
            let candidate = self
                .groups
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|index| self.groups.get(index))
                })
                .and_then(|group| {
                    let leaves = group.tree.leaves();
                    if leaves.contains(&group.focused) {
                        Some(group.focused)
                    } else {
                        leaves.first().copied()
                    }
                });
            if let Some(candidate) = candidate {
                self.activate_pane(candidate);
            }
        }
        if self.groups.is_empty() {
            window.remove_window();
            return;
        }
        restore_focus_after_render(window, &self.root_focus);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn deliver_group(
        &mut self,
        group: TabId,
        destination: WeakEntity<Workspace>,
        destination_window: AnyWindowHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(transfer) = self.group_transfer(group) else {
            self.settings_error = Some("The selected tab is no longer available.".into());
            cx.notify();
            return false;
        };
        let received = cx
            .update_window(destination_window, |_, destination_window, app| {
                destination.update(app, |destination, cx| {
                    destination.receive_group(transfer.clone(), destination_window, cx)
                })
            })
            .ok()
            .and_then(|result| result.ok())
            .unwrap_or(false);
        if !received {
            self.settings_error = Some("The destination window is no longer available.".into());
            cx.notify();
            return false;
        }
        self.remove_transferred_group(group, window, cx);
        // Activate the destination after the source update. Closing the
        // source can otherwise move compositor focus back to the old
        // workspace.
        let _ = cx.update_window(destination_window, |_, window, _| {
            window.activate_window();
        });
        true
    }

    fn transfer_group(
        &mut self,
        group: TabId,
        destination: WindowId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if destination == self.window_id {
            self.settings_error = Some("Choose a different destination window.".into());
            cx.notify();
            return false;
        }
        let Some((destination, destination_window)) = window_destination(destination) else {
            self.settings_error = Some("The destination window is no longer available.".into());
            cx.notify();
            return false;
        };
        self.deliver_group(group, destination, destination_window, window, cx)
    }

    fn detach_group(&mut self, group: TabId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((destination_window, destination)) =
            crate::window::open_empty_with_settings_and_layout(
                self.root.clone(),
                self.settings.clone(),
                self.root_directory_fallback,
                self.layout_service.clone(),
                None,
                cx,
            )
        else {
            self.settings_error = Some("Could not open a new terminal window.".into());
            cx.notify();
            return false;
        };
        let delivered = self.deliver_group(
            group,
            destination.downgrade(),
            destination_window,
            window,
            cx,
        );
        if !delivered {
            // Do not leave an empty window behind when the live group could
            // not be delivered.
            let _ = cx.update_window(destination_window, |_, window, _| {
                window.remove_window();
            });
        }
        delivered
    }

    fn move_group(&mut self, group: TabId, offset: isize) {
        if tree::move_group(&mut self.groups, group, offset) {
            self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
            self.layout_dirty = true;
        }
    }

    fn reorder_group(&mut self, dragged: TabId, target: TabId) {
        if tree::reorder_group(&mut self.groups, dragged, target) {
            self.grouped_reveal = meniscus_ui::theme::tab::GroupedTabReveal::default();
            self.layout_dirty = true;
        }
    }

    fn set_title_prefix(&mut self, pane: PaneId, prefix: String) {
        let prefix = prefix.trim().chars().take(64).collect::<String>();
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.pane_id == pane) {
            tab.title_prefix = prefix;
        }
    }

    fn toggle_pane_zoom(&mut self) {
        if self.zoom.is_zoomed() {
            let zoomed = self.zoom.pane();
            let restore = self
                .zoom
                .leave()
                .filter(|pane| self.tabs.iter().any(|tab| tab.pane_id == *pane));
            self.activate_pane(restore.or(zoomed).unwrap_or(self.active));
        } else {
            let current = self.active;
            self.zoom.enter(current, current);
            self.activate_pane(current);
        }
    }

    fn focus_direction(&mut self, direction: FocusDirection, window: &Window) {
        if self.zoom.is_zoomed() {
            return;
        }
        self.refresh_tree_layout(window);
        if let Some(target) = directional_target(&self.tree_layout, self.active, direction) {
            self.activate_pane(target);
        }
    }

    fn refresh_tree_layout(&mut self, window: &Window) {
        let size = window.viewport_size();
        let bounds = Rect {
            x: 0.,
            y: 0.,
            width: (f32::from(size.width) - GUTTER * 2.).max(0.),
            height: (f32::from(size.height) - HEADER - STATUS).max(0.),
        };
        self.tree_layout = self
            .current_group()
            .map(|group| layout_tree(&group.tree, bounds))
            .unwrap_or_default();
    }

    fn resize_split(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.dragging else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragging = None;
            return;
        }
        let Some(branch) = self.tree_layout.branch(id) else {
            self.dragging = None;
            return;
        };
        let extent = match branch.axis {
            Axis::Columns => branch.bounds.width,
            Axis::Rows => branch.bounds.height,
        };
        let available = extent - tree::SPLIT_GAP;
        if available <= 0. {
            return;
        }
        let pointer = match branch.axis {
            Axis::Columns => f32::from(event.position.x) - GUTTER - branch.bounds.x,
            Axis::Rows => f32::from(event.position.y) - HEADER - branch.bounds.y,
        };
        let ratio = clamp_ratio(branch.axis, extent, pointer / available);
        if let Some(group_index) = self.group_index(self.active)
            && self.groups[group_index].tree.set_branch_ratio(id, ratio)
        {
            self.layout_dirty = true;
            cx.notify();
        }
    }

    /// Ends a divider drag wherever the pointer releases.
    fn release(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.dragging = None;
    }

    fn divider(&self, branch: tree::BranchLayout, cx: &mut Context<Self>) -> Stateful<Div> {
        let gap = divider_bounds(&branch);
        let columns = branch.axis == Axis::Columns;
        div()
            .id(("split-divider", branch.id.value()))
            .absolute()
            .left(px(gap.x))
            .top(px(gap.y))
            .w(px(gap.width))
            .h(px(gap.height))
            .role(Role::Splitter)
            .aria_label("Resize split panes")
            .when(columns, |d| d.cursor(CursorStyle::ResizeColumn))
            .when(!columns, |d| d.cursor(CursorStyle::ResizeRow))
            .hover(|d| d.bg(rgba(0xffffff22)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _, window, cx| {
                    view.dragging = Some(branch.id);
                    window.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .absolute()
                    .bg(rgb(0x666666))
                    .when(columns, |d| {
                        d.left(px(tree::SPLIT_GAP / 2. - 0.5))
                            .top_0()
                            .w(px(1.))
                            .h_full()
                    })
                    .when(!columns, |d| {
                        d.left_0()
                            .top(px(tree::SPLIT_GAP / 2. - 0.5))
                            .w_full()
                            .h(px(1.))
                    }),
            )
    }

    fn sheet(
        &self,
        style: &meniscus_ui::theme::tab::TabStyle,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // Only presses on a tab may tilt the folder. Grid selection and
        // divider drags keep their window coordinates for the whole gesture.
        // The folder element paints the unified sheet fill across ear + sheet,
        // so no redundant opaque background is set here.
        let sheet = meniscus_ui::controls::block_panel_press(
            div()
                .id("terminal-sheet")
                .relative()
                .size_full()
                .flex_1()
                .min_h_0()
                .rounded(px(style.panel_radius))
                .overflow_hidden(),
        );
        if let Some(zoomed) = self.zoom.pane()
            && let Some(tab) = self.tabs.iter().find(|tab| tab.pane_id == zoomed)
        {
            return sheet.child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(tab.pane.clone()),
            );
        }
        let mut layer = div().relative().size_full();
        for (pane, bounds) in &self.tree_layout.panes {
            let Some(tab) = self.tabs.iter().find(|tab| tab.pane_id == *pane) else {
                continue;
            };
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(bounds.x))
                    .top(px(bounds.y))
                    .w(px(bounds.width))
                    .h(px(bounds.height))
                    .overflow_hidden()
                    .child(tab.pane.clone()),
            );
        }
        for branch in &self.tree_layout.branches {
            layer = layer.child(self.divider(*branch, cx));
        }
        sheet.child(layer)
    }

    fn retract_footer_panels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.footer_motion
            .animate_to(0., self.settings.reduce_motion);
        self.focus_grid(window, cx);
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if key.key.as_str() == "escape"
            && (self.memory_panel.is_some() || self.branch_panel.is_some())
            && self.footer_motion.target() > 0.
        {
            window.prevent_default();
            cx.stop_propagation();
            self.retract_footer_panels(window, cx);
            return;
        }
        let closing = self.popup.is_some()
            && self
                .panel_motion
                .closing(Instant::now(), self.settings.reduce_motion);
        if closing {
            // A stale panel is on its way out. It stops taking input at once:
            // finalize it: the panel stops taking input, the stale motion track resets,
            // and focus returns to the grid before the keystroke dispatches.
            // Let the keystroke dispatch as if no panel were open.
            self.popup = None;
            self.panel_motion = popup::PanelMotion::default();
            self.focus_grid(window, cx);
        }
        let focused = self
            .tabs
            .iter()
            .find(|tab| tab.pane_id == self.active)
            .is_some_and(|tab| tab.pane.focus_handle(cx).is_focused(window));
        let alternate = focused
            && self
                .tabs
                .iter()
                .find(|tab| tab.pane_id == self.active)
                .is_some_and(|tab| {
                    tab.pane
                        .read(cx)
                        .frame()
                        .is_some_and(|frame| frame.alternate)
                });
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

/// Restore the workspace root focus after a layout change removes the focused
/// child. GPUI dispatches modifier changes along the focused path, so an
/// unreported focus drop would stop Alt-hover reveal updates.
fn restore_focus_after_render(window: &Window, focus: &FocusHandle) {
    let focus = focus.clone();
    window.on_next_frame(move |window, _| {
        let focus = focus.clone();
        window.on_next_frame(move |window, cx| {
            if window
                .focused(cx)
                .is_some_and(|focused| !focused.is_rendered(window))
            {
                window.focus(&focus, cx);
            }
        });
    });
}

static DEFAULT_BINDINGS: OnceLock<KeyBindings> = OnceLock::new();

/// Returns true when one action still uses its built-in binding.
fn binding_is_default(bindings: &KeyBindings, action: KeyBindingAction) -> bool {
    let defaults = DEFAULT_BINDINGS.get_or_init(KeyBindings::default);
    keystrokes_match(bindings.get(action), defaults.get(action))
}

fn split_icon_settled(
    started: Option<Instant>,
    now: Instant,
    duration: std::time::Duration,
) -> bool {
    match started {
        Some(at) => now.duration_since(at) >= duration,
        None => false,
    }
}

fn footer_scrim_active(has_footer_panel: bool, target: f32) -> bool {
    has_footer_panel && target > 0.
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
    active: PaneId,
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
    if m.control && m.shift && !m.alt && !m.platform {
        match key.key.to_ascii_lowercase().as_str() {
            "left" => return Some(Focus(FocusDirection::Left)),
            "right" => return Some(Focus(FocusDirection::Right)),
            "up" => return Some(Focus(FocusDirection::Up)),
            "down" => return Some(Focus(FocusDirection::Down)),
            "z" => return Some(TogglePaneZoom),
            _ => {}
        }
    }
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

/// Returns the failure state owned by the active pane.
fn active_failure(active: PaneId, panes: impl Iterator<Item = (PaneId, bool)>) -> bool {
    panes
        .into_iter()
        .find_map(|(pane, failed)| (pane == active).then_some(failed))
        .unwrap_or(false)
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
        // Sessions whose shell exited close their panes. The window
        // follows the panes, so the last exit removes the window.
        if !self.exited_panes.is_empty() {
            let panes = std::mem::take(&mut self.exited_panes);
            for pane_id in panes {
                self.close_pane(pane_id, window, cx);
            }
        }
        let tokens = self.meniscus_tokens(cx);
        if let Some(input) = &self.input {
            input.update(cx, |state, cx| state.set_tokens(&tokens, cx));
        }
        compositor::configure_window(window, &tokens, true);
        self.persist_layout(window, cx);
        self.refresh_tree_layout(window);
        // The panel owns its own frame schedule while it animates: the
        // emerge/retract runs on the popup motion, and the frame that lands
        // on the final value tears the popup down when it is leaving.
        let panel_now = Instant::now();
        let panel_progress = self
            .panel_motion
            .progress(panel_now, self.settings.reduce_motion);
        if panel_progress != self.panel_motion.target() {
            window.request_animation_frame();
        } else if panel_progress == 0.0 && self.panel_motion.target() == 0.0 && self.popup.is_some()
        {
            self.popup = None;
            self.focus_grid(window, cx);
        }
        let footer_now = Instant::now();
        let footer_progress = self
            .footer_motion
            .progress(footer_now, self.settings.reduce_motion);
        if footer_progress != self.footer_motion.target() {
            window.request_animation_frame();
        } else if footer_progress == 0.0 && self.footer_motion.target() == 0.0 {
            self.memory_panel = None;
            self.branch_panel = None;
        } else if self.memory_panel.is_none()
            && self.branch_panel.is_none()
            && self.footer_motion.target() != 0.0
        {
            self.footer_motion
                .animate_to(0., self.settings.reduce_motion);
        }
        let width = f32::from(window.viewport_size().width);
        let footer = self.footer(width, cx);
        // Error chrome follows the focused pane's own result. It derives
        // from failure only and fades over 160 ms, or at once when motion
        // is reduced. High contrast keeps the text cue and no wash.
        let context = if self.high_contrast || self.tabs.is_empty() {
            None
        } else {
            self.current().read(cx).context_tint()
        };
        let active = self.active;
        let failed = !self.high_contrast
            && self.error_tint
            && active_failure(
                active,
                self.tabs
                    .iter()
                    .map(|tab| (tab.pane_id, tab.sticky_failure.is_some())),
            );
        let target = if failed { 1. } else { 0. };
        if self.error_to != target {
            self.error_from = self.error_wash;
            self.error_to = target;
            self.error_since = Some(Instant::now());
        }
        if let Some(started) = self.error_since {
            let step = if self.settings.reduce_motion {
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
        // The compositor layer prepaints its child at the layer origin.
        // Keep that origin at (0, 0) and position each card inside it.
        let has_overlay = self.toast.is_some()
            || self.memory_panel.is_some()
            || self.branch_panel.is_some()
            || self.popup.is_some();
        let overlays = div()
            .id("workspace-overlays")
            .absolute()
            .inset_0()
            .when_some(self.toast.as_ref(), |layer, data| {
                layer.child(self.toast_card(data, cx))
            })
            .when(
                footer_scrim_active(
                    self.memory_panel.is_some() || self.branch_panel.is_some(),
                    self.footer_motion.target(),
                ),
                |layer| {
                    layer.child(
                        div()
                            .id("footer-panel-scrim")
                            .absolute()
                            .inset_0()
                            .occlude()
                            .on_any_mouse_down(cx.listener(|view, _, window, cx| {
                                cx.stop_propagation();
                                view.retract_footer_panels(window, cx);
                            })),
                    )
                },
            )
            .children(self.memory_panel_element(footer_progress, cx))
            .children(self.branch_panel_element(footer_progress, cx))
            .when_some(self.popup, |layer, popup| {
                layer.child(self.panel(popup, panel_progress, window, cx))
            });
        let content = div()
            .id("workspace-content")
            .aria_label("rterm")
            .role(Role::Window)
            .track_focus(&self.root_focus)
            .relative()
            // Keep pane coordinates relative to the viewport when the
            // opaque window shell adds its one-pixel border.
            .w(window.viewport_size().width)
            .h(window.viewport_size().height)
            .when(tokens.uses_solid_fallbacks(), |body| body.m(px(-1.)))
            .flex()
            .flex_col()
            .px(px(GUTTER))
            .overflow_hidden()
            .font_family(crate::fonts::configured().ui.clone())
            .text_size(px(13.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .when_some(context, |layer, colour| layer.bg(context_wash(colour))),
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
                if view.grouped_reveal.hovered_group().is_some() || view.split_hovered {
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|view, event, window, cx| {
                view.resize_split(event, window, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child(self.notebook(window, &tokens, cx))
            .child(footer);
        // Keep one stable root so toggling has_overlay never reparents
        // content or resets element animation state. The overlay layer
        // sits outside the -1px solid-fallback margin wrapper above so
        // its origin stays at (0, 0).
        let root = div()
            .id("workspace-root")
            .relative()
            .size_full()
            .child(content)
            .when(has_overlay, |root| {
                root.child(compositor::overlay_layer(window, overlays))
            })
            .into_any_element();
        panel::window_shell("workspace", root, &tokens).into_any_element()
    }
}

impl Workspace {
    fn toast_card(&self, data: &toast::ToastData, cx: &Context<Self>) -> Div {
        let tokens = self.overlay_tokens(cx);
        let workspace = cx.weak_entity();
        let dismiss = move |_: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |view, cx| {
                view.toast = None;
                view.toast_at = None;
                cx.notify();
            });
        };
        let card = toast::toast_card(data, &tokens, cx, dismiss.clone(), |_, _, _| {}, dismiss);
        div()
            .absolute()
            .left(px(GUTTER))
            .right(px(GUTTER))
            .bottom(px(STATUS + tokens.spacing.scale[2]))
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(toast::TOAST_WIDTH))
                    .max_w_full()
                    .occlude()
                    .child(panel::frost_panel(
                        "toast",
                        1.,
                        div().h(px(toast::toast_height(data, &tokens))).child(card),
                        &tokens,
                    )),
            )
    }

    /// Show a short message above the footer. A later toast replaces an
    /// earlier one, and only the newest timer clears the message.
    pub(super) fn show_toast(&mut self, summary: &str, body: &str, cx: &mut Context<Self>) {
        let at = Instant::now();
        self.toast = Some(toast::ToastData {
            app: "rterm".into(),
            summary: summary.into(),
            body: body.into(),
            ..Default::default()
        });
        self.toast_at = Some(at);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(2))
                .await;
            this.update(cx, |view, cx| {
                if view.toast_at == Some(at) {
                    view.toast = None;
                    view.toast_at = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

/// Maximum panes in one group. RTERM_MAX_PANES=0 removes the limit.
fn max_panes() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("RTERM_MAX_PANES")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(4)
    })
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
    use super::{
        Command, FocusDirection, Keystroke, active_failure, footer_scrim_active, shortcut,
        split_icon_settled, tree::PaneId,
    };
    use crate::settings::KeyBindings;
    use std::time::{Duration, Instant};

    fn default() -> KeyBindings {
        KeyBindings::default()
    }

    #[test]
    fn test_split_icon_settled_after_duration() {
        let now = Instant::now();
        let duration = Duration::from_millis(160);
        assert!(!split_icon_settled(None, now, duration));
        assert!(!split_icon_settled(Some(now), now, duration));
        assert!(!split_icon_settled(
            Some(now - duration),
            now - Duration::from_millis(1),
            duration
        ));
        assert!(split_icon_settled(Some(now - duration), now, duration));
        assert!(split_icon_settled(
            Some(now - duration - Duration::from_millis(1)),
            now,
            duration
        ));
    }

    #[test]
    fn test_footer_scrim_helper_visibility() {
        assert!(!footer_scrim_active(false, 1.));
        assert!(!footer_scrim_active(true, 0.));
        assert!(footer_scrim_active(true, 0.5));
        assert!(footer_scrim_active(true, 1.));
    }

    #[test]
    fn shortcuts_leave_interrupt_and_shell_keys_to_the_pty() {
        let active = PaneId::next();
        assert_eq!(
            shortcut(
                &default(),
                &Keystroke::parse("ctrl-shift-n").unwrap(),
                active,
                false
            ),
            Some(Command::NewWindow)
        );
        for key in ["ctrl-c", "ctrl-w", "ctrl-t", "ctrl-v", "ctrl-f", "tab"] {
            assert_eq!(
                shortcut(&default(), &Keystroke::parse(key).unwrap(), active, false),
                None
            );
        }
        assert_eq!(
            shortcut(
                &default(),
                &Keystroke::parse("ctrl-shift-w").unwrap(),
                active,
                false
            ),
            Some(Command::Close(active))
        );
    }

    #[test]
    fn stored_bindings_replace_the_built_in_shortcuts() {
        let mut bindings = default();
        let active = PaneId::next();
        bindings.set(
            crate::settings::KeyBindingAction::NewTab,
            Keystroke::parse("ctrl-alt-n").unwrap(),
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-alt-n").unwrap(),
                active,
                false
            ),
            Some(Command::New)
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-shift-t").unwrap(),
                active,
                false
            ),
            None
        );
    }

    #[test]
    fn editing_an_action_removes_its_compatibility_aliases() {
        use crate::settings::KeyBindingAction;

        let active = PaneId::next();
        let mut bindings = default();
        for source in ["ctrl-=", "ctrl-shift-=", "ctrl-+", "ctrl-shift-+"] {
            assert_eq!(
                shortcut(&bindings, &Keystroke::parse(source).unwrap(), active, false),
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
                shortcut(&bindings, &Keystroke::parse(source).unwrap(), active, false),
                None,
                "{source}"
            );
        }

        bindings.set(
            KeyBindingAction::Menu,
            Keystroke::parse("ctrl-alt-m").unwrap(),
        );
        assert_eq!(
            shortcut(&bindings, &Keystroke::parse("f10").unwrap(), active, false),
            None
        );
        assert_eq!(
            shortcut(
                &bindings,
                &Keystroke::parse("ctrl-shift-f10").unwrap(),
                active,
                false
            ),
            None
        );
    }

    #[test]
    fn input_method_events_still_match_a_binding() {
        let active = PaneId::next();
        let mut event = Keystroke::parse("ctrl-shift-t").unwrap();
        event.key_char = Some("т".into());
        assert_eq!(
            shortcut(&default(), &event, active, false),
            Some(Command::New)
        );
    }

    #[test]
    fn fullscreen_function_keys_reach_the_application() {
        let active = PaneId::next();
        for (key, explicit, command) in [
            ("f6", "ctrl-shift-f6", Command::Toolbar),
            ("f10", "ctrl-shift-f10", Command::Show(super::Popup::Menu)),
        ] {
            let plain = Keystroke::parse(key).unwrap();
            assert_eq!(shortcut(&default(), &plain, active, false), Some(command));
            assert_eq!(shortcut(&default(), &plain, active, true), None);
            let explicit = Keystroke::parse(explicit).unwrap();
            assert_eq!(shortcut(&default(), &explicit, active, true), Some(command));
        }
    }

    #[test]
    fn error_tint_belongs_to_the_active_pane() {
        let first = PaneId::next();
        let second = PaneId::next();
        let panes = [(first, false), (second, true)];
        assert!(!active_failure(first, panes.into_iter()));
        assert!(active_failure(second, panes.into_iter()));

        let switched = [(second, true), (first, false)];
        assert!(!active_failure(first, switched.into_iter()));
        assert!(active_failure(second, switched.into_iter()));
    }

    #[test]
    fn directional_shortcuts_and_pane_zoom_are_available() {
        let active = PaneId::next();
        for (key, direction) in [
            ("ctrl-shift-left", FocusDirection::Left),
            ("ctrl-shift-right", FocusDirection::Right),
            ("ctrl-shift-up", FocusDirection::Up),
            ("ctrl-shift-down", FocusDirection::Down),
        ] {
            assert_eq!(
                shortcut(&default(), &Keystroke::parse(key).unwrap(), active, false),
                Some(Command::Focus(direction)),
                "{key}"
            );
        }
        assert_eq!(
            shortcut(
                &default(),
                &Keystroke::parse("ctrl-shift-z").unwrap(),
                active,
                false
            ),
            Some(Command::TogglePaneZoom)
        );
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
