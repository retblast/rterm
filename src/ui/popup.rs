use super::{
    Axis, FocusDirection, Workspace,
    controls::{
        Icon, chrome_wash, frost_base, frost_fallback, frost_gradient, frost_light, frost_shadow,
        frost_wash, mix,
    },
    notebook::{GUTTER, HEADER, SHEET_RADIUS, STATUS},
    shortcut_label,
    tree::{
        BranchLayout, ClosePlan, PaneId, TabId, TreeLayout, WindowId, divider_bounds,
        group_close_plan, pane_close_plan,
    },
};
use crate::{
    core::{Direction, SearchDirection, SearchOptions},
    launch::LaunchTarget,
    pane::Pane,
    settings::{
        KeyBindingAction, NotifyPolicy, PaletteChoice, ResetTarget, SettingsUpdate,
        validate_keystroke,
    },
};
use gpui_kit::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Pane(PaneId),
    Group(TabId),
    Window,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Popup {
    Menu,
    Preferences,
    Search,
    Targets,
    TargetInput,
    Overview,
    Prefix(PaneId),
    Confirm(Target),
    Shortcut(KeyBindingAction),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Command {
    New,
    NewWindow,
    Select(PaneId),
    Cycle(bool),
    Close(PaneId),
    CloseGroup(TabId),
    SelectGroup(TabId),
    MoveGroupLeft(TabId),
    MoveGroupRight(TabId),
    SetTitlePrefix(PaneId),
    DetachGroup(TabId),
    TransferGroup(TabId, WindowId),
    Split(Axis),
    SplitToggle,
    Join,
    Peer,
    Focus(FocusDirection),
    TogglePaneZoom,
    Copy,
    Paste,
    CopyOutput,
    SelectOutput,
    ExportScrollback,
    ToggleSearchCase,
    ToggleSearchRegex,
    Prompt(Direction),
    Notify,
    Zoom(i32),
    Show(Popup),
    Cancel,
    Confirm(Target),
    Contrast,
    ReduceMotion,
    Toggle(super::status::Field),
    ReduceTransparency,
    Palette(PaletteChoice),
    Notice(NotifyPolicy),
    EditShortcut(KeyBindingAction),
    ResetShortcuts,
    Panel,
    MenuItem(usize),
    OpenTarget(usize),
    Toolbar,
}

struct Row {
    action: Command,
    label: String,
    shortcut: String,
    icon: Icon,
    separator: bool,
}

impl Row {
    fn new(action: Command, label: impl Into<String>, shortcut: String, icon: Icon) -> Self {
        Self {
            action,
            label: label.into(),
            shortcut,
            icon,
            separator: false,
        }
    }
    fn group(mut self) -> Self {
        self.separator = true;
        self
    }
}

/// Returns the visible name of one key binding action.
fn binding_label(action: KeyBindingAction) -> &'static str {
    match action {
        KeyBindingAction::NewTab => "New terminal shortcut",
        KeyBindingAction::NewWindow => "New window shortcut",
        KeyBindingAction::CloseTab => "Close terminal shortcut",
        KeyBindingAction::Copy => "Copy shortcut",
        KeyBindingAction::Paste => "Paste shortcut",
        KeyBindingAction::Search => "Find shortcut",
        KeyBindingAction::SplitColumns => "Split vertically shortcut",
        KeyBindingAction::SplitRows => "Split horizontally shortcut",
        KeyBindingAction::FocusPeer => "Focus other pane shortcut",
        KeyBindingAction::NextTab => "Next tab shortcut",
        KeyBindingAction::PreviousTab => "Previous tab shortcut",
        KeyBindingAction::ZoomIn => "Larger text shortcut",
        KeyBindingAction::ZoomOut => "Smaller text shortcut",
        KeyBindingAction::ZoomReset => "Default text size shortcut",
        KeyBindingAction::Menu => "Menu shortcut",
        KeyBindingAction::Toolbar => "Toolbar shortcut",
    }
}

/// Blur radius of the frosted panel. The HTML mock uses `blur(18px)` with
/// `saturate(120%)` on the compositor. Only the blur is reproduced here.
const BLUR: f32 = 18.;

/// Corner radius of a popup panel.
const PANEL_RADIUS: f32 = 16.;

/// Bounds of the sheet in window coordinates, matching the workspace layout:
/// the tab strip above and the status footer below set its vertical extent.
fn sheet_bounds(viewport: Size<Pixels>) -> Bounds<Pixels> {
    Bounds::new(
        point(px(GUTTER), px(HEADER)),
        size(
            viewport.width - px(2. * GUTTER),
            viewport.height - px(HEADER + STATUS),
        ),
    )
}

/// Returns the one pixel divider line for one split branch.
///
/// The line uses window coordinates so the popup backdrop can copy every
/// nested divider without depending on the order of visible panes.
fn branch_divider_line(branch: &BranchLayout) -> Bounds<Pixels> {
    let gap = divider_bounds(branch);
    match branch.axis {
        Axis::Columns => Bounds::new(
            point(
                px(GUTTER + gap.x + gap.width / 2. - 0.5),
                px(HEADER + gap.y),
            ),
            size(px(1.), px(gap.height)),
        ),
        Axis::Rows => Bounds::new(
            point(
                px(GUTTER + gap.x),
                px(HEADER + gap.y + gap.height / 2. - 0.5),
            ),
            size(px(gap.width), px(1.)),
        ),
    }
}

/// Blur the app's own pixels behind the panel. The copy comes from the
/// terminal panes that sit under the panel, so the panel never shows sharp
/// glyphs. No desktop, other application, or screen capture is sampled.
fn backdrop_blur(
    window: &mut Window,
    cx: &mut App,
    bounds: Bounds<Pixels>,
    panes: &[Entity<Pane>],
    layout: &TreeLayout,
) {
    // The source reaches past the panel, so the blur has real pixels to
    // average instead of the edge of the surface. Keep it inside the window
    // so the texture edge contains an opaque app pixel.
    let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
    let source = bounds.inset(px(-BLUR)).intersect(&viewport);
    if source.is_empty() {
        return;
    }
    let transform = ProjectiveTransform {
        perspective: px(180.),
        recession: px(0.),
        rotate_x: Radians(0.),
        rotate_y: Radians(0.),
    };
    window.paint_blurred_projective_layer(
        source,
        source.center(),
        transform,
        px(BLUR),
        Some((bounds, px(PANEL_RADIUS))),
        |window| {
            // Read bounds without updating panes. Only panes that intersect
            // the padded panel region are painted into the copy.
            let mut visible: Vec<(Entity<Pane>, Bounds<Pixels>)> = Vec::new();
            for pane in panes {
                if let Some(area) = pane.read(cx).grid_bounds()
                    && !area.intersect(&source).is_empty()
                {
                    visible.push((pane.clone(), area));
                }
            }
            // The chrome sits under the sheet. Paint an opaque copy, so the
            // blur never mixes in empty pixels.
            window.paint_quad(quad(
                viewport,
                Corners::all(px(0.)),
                rgb(0xeaf1f6),
                px(0.),
                transparent_black(),
                BorderStyle::Solid,
            ));
            // The sheet carries the terminal paper behind both panes.
            let sheet = sheet_bounds(window.viewport_size());
            if !sheet.intersect(&source).is_empty() {
                window.paint_quad(quad(
                    sheet,
                    Corners {
                        top_left: px(0.),
                        top_right: px(SHEET_RADIUS),
                        bottom_right: px(SHEET_RADIUS),
                        bottom_left: px(SHEET_RADIUS),
                    },
                    rgb(0x242424),
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
            for (pane, _) in &visible {
                pane.update(cx, |pane, cx| {
                    pane.paint_backdrop(window, cx, source);
                });
            }
            for branch in &layout.branches {
                let line = branch_divider_line(branch);
                if !line.intersect(&source).is_empty() {
                    window.paint_quad(quad(
                        line,
                        Corners::all(px(0.)),
                        rgb(0x666666),
                        px(0.),
                        transparent_black(),
                        BorderStyle::Solid,
                    ));
                }
            }
        },
    );
}

impl Workspace {
    pub(super) fn show(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup == Some(Popup::Search) {
            self.clear_query(cx);
        }
        if popup == Popup::TargetInput {
            self.query.clear();
        }
        if let Popup::Prefix(pane) = popup {
            self.query = self
                .tabs
                .iter()
                .find(|tab| tab.pane_id == pane)
                .map(|tab| tab.title_prefix.clone())
                .unwrap_or_default();
        }
        if popup == Popup::Targets {
            self.refresh_target_inventory(cx);
        }
        self.popup = Some(popup);
        self.settings_error = None;
        self.choice = 0;
        self.scroll = ScrollHandle::new();
        self.popup_focus.focus(window, cx);
        cx.notify();
    }

    fn clear_query(&mut self, cx: &mut Context<Self>) {
        self.query.clear();
        self.search_case = false;
        self.search_regex = false;
        let options = self.search_options();
        self.current().update(cx, |pane, cx| {
            pane.search(String::new(), options, SearchDirection::Previous, cx)
        });
    }

    /// Current search modes chosen in the find popup.
    fn search_options(&self) -> SearchOptions {
        SearchOptions {
            case_sensitive: self.search_case,
            regex: self.search_regex,
        }
    }

    /// Sends the typed query to the focused pane. A new query starts a
    /// scan; the same query walks to the next result.
    fn run_search(&mut self, direction: SearchDirection, cx: &mut Context<Self>) {
        let query = self.query.clone();
        let options = self.search_options();
        self.current()
            .update(cx, |pane, cx| pane.search(query, options, direction, cx));
        cx.notify();
    }

    fn target_candidates(&self) -> Vec<LaunchTarget> {
        let mut targets = vec![LaunchTarget::Local];
        targets.extend(
            self.target_inventory
                .containers
                .iter()
                .map(|container| container.target()),
        );
        targets
    }

    fn open_target(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.target_candidates().get(index).cloned() else {
            return;
        };
        self.open_target_value(target, window, cx);
    }

    fn open_target_value(
        &mut self,
        target: LaunchTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut spec = {
            let pane = self.current().read(cx);
            let live = pane.cwd();
            pane.new_tab_spec(Some(live.as_path()))
        };
        spec.target = target.clone();
        if !target.is_local() {
            // A host path does not identify a directory inside a container
            // or on a remote host.
            spec.cwd = None;
        }
        self.popup = None;
        self.open_tab_spec(spec, true, window, cx);
    }

    fn open_ssh_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let destination = self.query.trim();
        let target = match LaunchTarget::from_name(&format!("ssh:{destination}")) {
            Ok(target) => target,
            Err(error) => {
                self.settings_error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.query.clear();
        self.open_target_value(target, window, cx);
    }

    /// Stores one edited shortcut.
    ///
    /// The settings worker validates the binding against the other
    /// actions. A conflict keeps the capture panel open and shows the
    /// error. A successful write returns to the preferences list.
    fn update_shortcut(
        &mut self,
        action: KeyBindingAction,
        mut keystroke: Keystroke,
        cx: &mut Context<Self>,
    ) {
        keystroke.key_char = None;
        if let Err(error) = validate_keystroke(&keystroke) {
            self.settings_error = Some(error.to_string());
            cx.notify();
            return;
        }
        let Some(handle) = self.settings_handle.clone() else {
            self.settings_error = Some("The settings service is unavailable.".into());
            cx.notify();
            return;
        };
        let update = SettingsUpdate::SetKeyBinding(action, keystroke);
        self.settings_error = None;
        cx.spawn(async move |view, cx| {
            let result = handle.update(update).await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(settings) => {
                        view.apply_settings(settings, cx);
                        if view.popup == Some(Popup::Shortcut(action)) {
                            view.popup = Some(Popup::Preferences);
                            view.choice = 0;
                            view.scroll = super::ScrollHandle::new();
                        }
                    }
                    Err(error) => {
                        if view.popup == Some(Popup::Shortcut(action)) {
                            view.settings_error = Some(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn execute(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        let popup = self.popup;
        if let MenuItem(index) = command {
            if let Some(popup) = popup
                && let Some(row) = self.rows(popup, cx).get(index)
            {
                self.execute(row.action, window, cx);
            }
            return;
        }
        if let Show(kind) = command {
            self.show(kind, window, cx);
            return;
        }
        if let EditShortcut(action) = command {
            self.settings_error = None;
            self.show(Popup::Shortcut(action), window, cx);
            return;
        }
        if let SetTitlePrefix(pane) = command {
            self.show(Popup::Prefix(pane), window, cx);
            return;
        }
        // Both search mode chips keep the find popup open. Every other
        // command closes it and clears the query.
        let keep = match popup {
            Some(Popup::Preferences) => matches!(
                command,
                Toggle(_)
                    | Zoom(_)
                    | Contrast
                    | ReduceMotion
                    | ReduceTransparency
                    | Palette(_)
                    | Notice(_)
                    | ResetShortcuts
            ),
            Some(Popup::Search) => matches!(command, ToggleSearchCase | ToggleSearchRegex),
            _ => false,
        };
        if popup == Some(Popup::Search) && !keep {
            self.clear_query(cx);
        }
        if !keep {
            self.popup = None;
        }
        match command {
            New => self.open_tab(window, cx),
            NewWindow => {
                let spec = {
                    let pane = self.current().read(cx);
                    // The directory comes from the session state. The
                    // check for a usable directory runs on the worker.
                    let live = pane.cwd();
                    pane.new_tab_spec(Some(live.as_path()))
                };
                crate::window::open_with_settings_and_layout(
                    spec,
                    self.settings.clone(),
                    true,
                    self.layout_service.clone(),
                    cx,
                );
            }
            Select(pane) => self.activate_pane(pane),
            Cycle(reverse) => {
                let pane = self.cycle_group(reverse);
                self.activate_pane(pane);
            }
            Peer => {
                if let Some(peer) = self.peer() {
                    self.activate_pane(peer);
                }
            }
            Focus(direction) => self.focus_direction(direction, window),
            Split(axis) => self.split(axis, window, cx),
            SplitToggle => self.split_toggle(window, cx),
            Join => self.join_panes(),
            TogglePaneZoom => self.toggle_pane_zoom(),
            Close(pane) => {
                let Some(tab) = self.tabs.iter().find(|tab| tab.pane_id == pane) else {
                    return;
                };
                let busy = tab.pane.read(cx).busy();
                match pane_close_plan(self.tabs.len(), busy) {
                    ClosePlan::Confirm => {
                        self.show(Popup::Confirm(Target::Pane(pane)), window, cx);
                        return;
                    }
                    ClosePlan::Close | ClosePlan::CloseWindow => {
                        self.close_pane(pane, window, cx);
                        return;
                    }
                }
            }
            Confirm(Target::Pane(pane)) => {
                self.close_pane(pane, window, cx);
                return;
            }
            CloseGroup(_group) if !window.modifiers().alt => return,
            CloseGroup(group) => {
                let busy = self
                    .group_panes(group)
                    .iter()
                    .any(|pane| self.pane_is_busy(*pane, cx));
                match group_close_plan(self.tabs.len(), self.group_panes(group).len(), busy) {
                    ClosePlan::Confirm => {
                        self.show(Popup::Confirm(Target::Group(group)), window, cx);
                        return;
                    }
                    ClosePlan::Close | ClosePlan::CloseWindow => {
                        self.close_group(group, window, cx);
                        return;
                    }
                }
            }
            Confirm(Target::Group(group)) => {
                self.close_group(group, window, cx);
                return;
            }
            SelectGroup(group) => {
                if let Some(group) = self.group_by_id(group) {
                    self.activate_pane(group.focused);
                }
            }
            MoveGroupLeft(group) => self.move_group(group, -1),
            MoveGroupRight(group) => self.move_group(group, 1),
            DetachGroup(group) => {
                if !self.detach_group(group, window, cx) {
                    self.popup = Some(Popup::Overview);
                }
                return;
            }
            TransferGroup(group, destination) => {
                if !self.transfer_group(group, destination, window, cx) {
                    self.popup = Some(Popup::Overview);
                }
                return;
            }
            Confirm(Target::Window) => {
                window.remove_window();
                return;
            }
            Copy => self.current().update(cx, |pane, cx| pane.copy(cx)),
            Paste => self.current().update(cx, |pane, cx| pane.paste(window, cx)),
            CopyOutput => self.current().update(cx, |pane, cx| pane.copy_output(cx)),
            SelectOutput => self.current().update(cx, |pane, cx| pane.select_output(cx)),
            ExportScrollback => self
                .current()
                .update(cx, |pane, cx| pane.export_scrollback(cx)),
            ToggleSearchCase => {
                self.search_case = !self.search_case;
                self.run_search(SearchDirection::Previous, cx);
            }
            ToggleSearchRegex => {
                self.search_regex = !self.search_regex;
                self.run_search(SearchDirection::Previous, cx);
            }
            Prompt(direction) => self
                .current()
                .update(cx, |pane, cx| pane.jump_prompt(direction, cx)),
            Notify => self.notify_now(window, cx),
            Zoom(delta) => self.current().update(cx, |pane, cx| pane.zoom(delta, cx)),
            Toggle(field) => {
                let mut fields = self.status.fields();
                let enabled = self.status.enabled(field);
                let key = super::status::FIELDS
                    .iter()
                    .find(|(candidate, _, _)| *candidate == field)
                    .map(|(_, key, _)| (*key).to_owned());
                if let Some(key) = key {
                    if enabled {
                        fields.retain(|item| item != &key);
                    } else {
                        fields.push(key);
                    }
                    self.update_setting(SettingsUpdate::SetStatusFields(fields), cx);
                }
            }
            Contrast => {
                let value = !self.settings.high_contrast;
                self.update_setting(SettingsUpdate::SetHighContrast(value), cx);
            }
            ReduceTransparency => {
                let value = !self.settings.reduce_transparency;
                self.update_setting(SettingsUpdate::SetReduceTransparency(value), cx);
            }
            ReduceMotion => {
                let value = !self.settings.reduce_motion;
                self.update_setting(SettingsUpdate::SetReduceMotion(value), cx);
            }
            Palette(choice) => self.update_setting(SettingsUpdate::SetPalette(choice), cx),
            Notice(policy) => {
                self.update_setting(SettingsUpdate::SetNotifyPolicy(policy), cx);
            }
            ResetShortcuts => {
                self.update_setting(SettingsUpdate::Reset(ResetTarget::KeyBindings), cx);
            }
            EditShortcut(_) => (),
            Toolbar => {
                self.toolbar.focus(window, cx);
                return;
            }
            Cancel => self.settings_error = None,
            Panel | MenuItem(_) | Show(_) | SetTitlePrefix(_) => (),
            OpenTarget(index) => self.open_target(index, window, cx),
        }
        if self.popup.is_none() {
            self.focus_grid(window, cx);
        }
        cx.notify();
    }

    fn rows(&self, popup: Popup, cx: &Context<Self>) -> Vec<Row> {
        use Command::*;
        let row = Row::new;
        let bindings = &self.settings.keybindings;
        let shortcut = |keystroke: &Keystroke| shortcut_label(keystroke);
        match popup {
            Popup::Menu => {
                let mut rows = vec![
                    row(New, "New terminal", shortcut(&bindings.new_tab), Icon::Plus),
                    row(
                        NewWindow,
                        "New window",
                        shortcut(&bindings.new_window),
                        Icon::Terminal,
                    ),
                    row(
                        Show(Popup::Overview),
                        "Tabs and windows",
                        String::new(),
                        Icon::Columns,
                    ),
                    row(
                        Show(Popup::Targets),
                        "Open target",
                        String::new(),
                        Icon::Terminal,
                    ),
                    row(
                        Close(self.active),
                        "Close terminal",
                        shortcut(&bindings.close_tab),
                        Icon::Close,
                    ),
                    row(
                        Split(Axis::Columns),
                        "Split vertically",
                        shortcut(&bindings.split_columns),
                        Icon::Columns,
                    )
                    .group(),
                    row(
                        Split(Axis::Rows),
                        "Split horizontally",
                        shortcut(&bindings.split_rows),
                        Icon::Rows,
                    ),
                    row(
                        TogglePaneZoom,
                        if self.zoom.is_zoomed() {
                            "Restore split layout"
                        } else {
                            "Zoom pane"
                        },
                        "Ctrl+Shift+Z".to_owned(),
                        Icon::Terminal,
                    ),
                ];
                if self.current_branch_axis().is_some() {
                    rows.push(row(Join, "Join panes", String::new(), Icon::Columns));
                }
                if self.peer().is_some() {
                    rows.push(row(
                        Peer,
                        "Focus other pane",
                        shortcut(&bindings.focus_peer),
                        Icon::Terminal,
                    ));
                }
                rows.extend([
                    row(
                        Cycle(false),
                        "Next tab",
                        shortcut(&bindings.next_tab),
                        Icon::Right,
                    ),
                    row(Copy, "Copy", shortcut(&bindings.copy), Icon::Copy).group(),
                    row(Paste, "Paste", shortcut(&bindings.paste), Icon::Paste),
                    row(CopyOutput, "Copy last output", String::new(), Icon::Copy),
                    row(
                        SelectOutput,
                        "Select last output",
                        String::new(),
                        Icon::Check,
                    ),
                    row(
                        Prompt(Direction::Previous),
                        "Previous prompt",
                        String::new(),
                        Icon::Left,
                    )
                    .group(),
                    row(
                        Prompt(Direction::Next),
                        "Next prompt",
                        String::new(),
                        Icon::Right,
                    ),
                    row(Notify, "Notify command result", String::new(), Icon::Bell),
                    row(
                        Show(Popup::Search),
                        "Find",
                        shortcut(&bindings.search),
                        Icon::Search,
                    ),
                    row(
                        ExportScrollback,
                        "Export scrollback",
                        String::new(),
                        Icon::Copy,
                    ),
                    row(
                        Show(Popup::Preferences),
                        "Preferences",
                        String::new(),
                        Icon::Preferences,
                    )
                    .group(),
                ]);
                rows
            }
            Popup::Preferences => {
                let on = |value: bool| {
                    if value {
                        "On".to_owned()
                    } else {
                        "Off".to_owned()
                    }
                };
                let palette = self.settings.palette;
                let notify_policy = match self.notifications.policy {
                    crate::notify::Policy::Off => NotifyPolicy::Off,
                    crate::notify::Policy::Unfocused => NotifyPolicy::Unfocused,
                    crate::notify::Policy::Always => NotifyPolicy::Always,
                };
                let mut rows = vec![
                    row(
                        Zoom(1),
                        "Larger text",
                        shortcut(&bindings.zoom_in),
                        Icon::Plus,
                    ),
                    row(
                        Zoom(-1),
                        "Smaller text",
                        shortcut(&bindings.zoom_out),
                        Icon::Minus,
                    ),
                    row(
                        Zoom(0),
                        "Reset text size",
                        shortcut(&bindings.zoom_reset),
                        Icon::Terminal,
                    ),
                    row(
                        Palette(PaletteChoice::Dark),
                        "Dark palette",
                        if palette == PaletteChoice::Dark {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Contrast,
                    )
                    .group(),
                    row(
                        Palette(PaletteChoice::Light),
                        "Light palette",
                        if palette == PaletteChoice::Light {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Contrast,
                    ),
                    row(
                        Palette(PaletteChoice::Custom),
                        "Custom palette",
                        if palette == PaletteChoice::Custom {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Contrast,
                    ),
                    row(
                        Contrast,
                        "High contrast",
                        on(self.settings.high_contrast),
                        Icon::Contrast,
                    )
                    .group(),
                    row(
                        ReduceTransparency,
                        "Reduce transparency",
                        on(self.settings.reduce_transparency),
                        Icon::Contrast,
                    ),
                    row(
                        ReduceMotion,
                        "Reduce motion",
                        on(self.settings.reduce_motion),
                        Icon::Motion,
                    ),
                    row(
                        Notice(NotifyPolicy::Off),
                        "Notifications off",
                        if notify_policy == NotifyPolicy::Off {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Bell,
                    )
                    .group(),
                    row(
                        Notice(NotifyPolicy::Unfocused),
                        "Notify when unfocused",
                        if notify_policy == NotifyPolicy::Unfocused {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Bell,
                    ),
                    row(
                        Notice(NotifyPolicy::Always),
                        "Always notify",
                        if notify_policy == NotifyPolicy::Always {
                            "On".to_owned()
                        } else {
                            String::new()
                        },
                        Icon::Bell,
                    )
                    .group(),
                ];
                for (field, _, label) in super::status::FIELDS {
                    let item = row(
                        Toggle(field),
                        label,
                        if self.status.enabled(field) {
                            "On".to_owned()
                        } else {
                            "Off".to_owned()
                        },
                        Icon::Check,
                    );
                    rows.push(if field == super::status::Field::Directory {
                        item.group()
                    } else {
                        item
                    });
                }
                for (index, (action, binding)) in bindings.entries().into_iter().enumerate() {
                    let item = row(
                        EditShortcut(action),
                        binding_label(action),
                        shortcut(binding),
                        Icon::Preferences,
                    );
                    rows.push(if index == 0 { item.group() } else { item });
                }
                rows.push(
                    row(
                        ResetShortcuts,
                        "Reset shortcuts",
                        String::new(),
                        Icon::Preferences,
                    )
                    .group(),
                );
                rows
            }
            Popup::Targets => {
                let mut rows = vec![row(OpenTarget(0), "Local", String::new(), Icon::Terminal)];
                for (index, container) in self.target_inventory.containers.iter().enumerate() {
                    rows.push(Row::new(
                        OpenTarget(index + 1),
                        container.target().label(),
                        String::new(),
                        Icon::Terminal,
                    ));
                }
                rows.push(row(
                    Show(Popup::TargetInput),
                    "SSH destination…",
                    String::new(),
                    Icon::Terminal,
                ));
                rows
            }
            Popup::TargetInput => Vec::new(),
            Popup::Overview => {
                let destinations = super::window_destinations(self.window_id);
                let mut rows = Vec::new();
                for (index, group) in self.groups.iter().enumerate() {
                    let title = self
                        .tabs
                        .iter()
                        .find(|tab| tab.pane_id == group.focused)
                        .map(|tab| {
                            let pane = tab.pane.read(cx);
                            tab.display_title(pane)
                        })
                        .unwrap_or_else(|| "Terminal".into());
                    let mut select = Row::new(
                        SelectGroup(group.id),
                        format!("Tab {} · {title}", index + 1),
                        "Enter".to_owned(),
                        Icon::Terminal,
                    );
                    if index == 0 {
                        select = select.group();
                    }
                    rows.push(select);
                    rows.push(row(
                        MoveGroupLeft(group.id),
                        "Move tab left",
                        "Ctrl+Shift+Left".to_owned(),
                        Icon::Left,
                    ));
                    rows.push(row(
                        MoveGroupRight(group.id),
                        "Move tab right",
                        "Ctrl+Shift+Right".to_owned(),
                        Icon::Right,
                    ));
                    rows.push(row(
                        SetTitlePrefix(group.focused),
                        "Set title prefix",
                        "F2".to_owned(),
                        Icon::Terminal,
                    ));
                    rows.push(row(
                        DetachGroup(group.id),
                        "Detach to a new window",
                        String::new(),
                        Icon::Terminal,
                    ));
                    for destination in &destinations {
                        rows.push(Row::new(
                            TransferGroup(group.id, destination.id),
                            format!("Move to {}", destination.label),
                            String::new(),
                            Icon::Terminal,
                        ));
                    }
                }
                rows
            }
            Popup::Prefix(_) | Popup::Shortcut(_) => Vec::new(),
            Popup::Confirm(target) => vec![
                row(Cancel, "Cancel", "Esc".to_owned(), Icon::Close),
                row(
                    Confirm(target),
                    match target {
                        Target::Pane(_) => "Close terminal",
                        Target::Group(_) => "Close all panes in this group",
                        Target::Window => "Close all terminals",
                    },
                    String::new(),
                    Icon::Check,
                ),
            ],
            Popup::Search => Vec::new(),
        }
    }

    pub(super) fn popup_key(
        &mut self,
        popup: Popup,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = key.key.as_str();
        if let Popup::Shortcut(action) = popup {
            if name == "escape" {
                self.execute(Command::Cancel, window, cx);
            } else {
                self.update_shortcut(action, key.clone(), cx);
            }
            return;
        }
        if matches!(name, "escape" | "f10") {
            self.execute(Command::Cancel, window, cx);
        } else if popup == Popup::Overview {
            if name == "f2" {
                if let Some(group) = self.current_group() {
                    let pane = group.focused;
                    self.show(Popup::Prefix(pane), window, cx);
                }
                return;
            }
            if key.modifiers.control
                && key.modifiers.shift
                && !key.modifiers.alt
                && !key.modifiers.platform
            {
                let offset = match name {
                    "left" => -1,
                    "right" => 1,
                    _ => 0,
                };
                if offset != 0
                    && let Some(group) = self.current_group().map(|group| group.id)
                {
                    self.move_group(group, offset);
                    cx.notify();
                    return;
                }
            }
            let rows = self.rows(popup, cx);
            let count = rows.len();
            if count == 0 {
                return;
            }
            match name {
                "enter" | "space" => {
                    self.execute(rows[self.choice].action, window, cx);
                    return;
                }
                "home" => self.choice = 0,
                "end" => self.choice = count - 1,
                "up" | "down" | "tab" => {
                    let reverse = name == "up" || name == "tab" && key.modifiers.shift;
                    self.choice = (self.choice + if reverse { count - 1 } else { 1 }) % count;
                }
                _ => return,
            }
            self.scroll.scroll_to_item(self.choice);
            cx.notify();
        } else if let Popup::Prefix(pane) = popup {
            match name {
                "enter" => {
                    let prefix = self.query.clone();
                    self.set_title_prefix(pane, prefix);
                    self.query.clear();
                    self.popup = Some(Popup::Overview);
                    self.choice = 0;
                    self.scroll = super::ScrollHandle::new();
                }
                "backspace" => {
                    self.query.pop();
                }
                "v" if key.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.query.extend(
                            text.chars()
                                .filter(|character| !character.is_control())
                                .take(64),
                        );
                    }
                }
                _ if !key.modifiers.control && !key.modifiers.platform => {
                    let Some(text) = &key.key_char else { return };
                    self.query.extend(
                        text.chars()
                            .filter(|character| !character.is_control())
                            .take(64),
                    );
                }
                _ => return,
            }
            self.settings_error = None;
            cx.notify();
        } else if popup == Popup::TargetInput {
            match name {
                "enter" => {
                    self.open_ssh_destination(window, cx);
                    return;
                }
                "backspace" => {
                    self.query.pop();
                }
                "v" if key.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.query.extend(
                            text.chars()
                                .filter(|c| !c.is_control() && !c.is_whitespace())
                                .take(512),
                        );
                    }
                }
                _ if !key.modifiers.control && !key.modifiers.platform => {
                    let Some(text) = &key.key_char else { return };
                    self.query.extend(
                        text.chars()
                            .filter(|c| !c.is_control() && !c.is_whitespace())
                            .take(512),
                    );
                }
                _ => return,
            }
            self.settings_error = None;
            cx.notify();
        } else if popup == Popup::Search {
            match name {
                "enter" | "up" => {
                    let direction = if key.modifiers.shift {
                        SearchDirection::Next
                    } else {
                        SearchDirection::Previous
                    };
                    self.run_search(direction, cx);
                    return;
                }
                "down" => {
                    self.run_search(SearchDirection::Next, cx);
                    return;
                }
                "backspace" => {
                    self.query.pop();
                }
                "v" if key.modifiers.control => {
                    if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                        self.query
                            .extend(text.chars().filter(|c| !c.is_control()).take(1024));
                    }
                }
                "space" => self.query.push(' '),
                _ if !key.modifiers.control && !key.modifiers.platform => {
                    let Some(text) = &key.key_char else { return };
                    self.query.extend(text.chars().filter(|c| !c.is_control()));
                }
                _ => return,
            }
            self.run_search(SearchDirection::Previous, cx);
            cx.notify();
        } else {
            let rows = self.rows(popup, cx);
            let count = rows.len();
            if count == 0 {
                return;
            }
            match name {
                "enter" | "space" => {
                    self.execute(rows[self.choice].action, window, cx);
                    return;
                }
                "home" => self.choice = 0,
                "end" => self.choice = count - 1,
                "up" | "down" | "tab" => {
                    let reverse = name == "up" || name == "tab" && key.modifiers.shift;
                    self.choice = (self.choice + if reverse { count - 1 } else { 1 }) % count;
                }
                _ => return,
            }
            self.scroll.scroll_to_item(self.choice);
            cx.notify();
        }
    }

    pub(super) fn panel(&self, popup: Popup, window: &Window, cx: &Context<Self>) -> Div {
        let accent = cx.global::<super::Theme>().accent;
        let size = window.viewport_size();
        let width = (size.width - px(2. * GUTTER)).min(px(280.));
        // Accessibility modes use a solid panel, so no blur pass is needed.
        let frosted = !self.high_contrast && !self.reduce_transparency;
        let base = div()
            .id("panel")
            .key_context("RtermPopup")
            .absolute()
            .top(px(super::HEADER))
            .right(px(GUTTER))
            .w(width)
            .max_h(size.height - px(super::HEADER + STATUS + 6.))
            .p(px(8.))
            .rounded(px(PANEL_RADIUS))
            .text_color(rgb(0x0b1720))
            .shadow(frost_shadow(self.high_contrast))
            .bg(if frosted {
                transparent_black().into()
            } else {
                frost_fallback(self.high_contrast)
            })
            .track_focus(&self.popup_focus)
            .occlude()
            .role(match popup {
                Popup::Search => Role::SearchInput,
                Popup::TargetInput | Popup::Prefix(_) => Role::TextInput,
                _ => Role::Menu,
            })
            .aria_label(match popup {
                Popup::Search => "Find in terminal",
                Popup::Targets => "Choose a terminal target",
                Popup::TargetInput => "SSH destination",
                Popup::Overview => "Tabs and windows",
                Popup::Prefix(_) => "Set terminal title prefix",
                Popup::Preferences => "Preferences",
                Popup::Confirm(_) => "A program is running",
                Popup::Shortcut(_) => "Edit keyboard shortcut",
                Popup::Menu => "Menu",
            });
        let mut panel = self.pressure_face(base, Command::Panel, cx);
        if frosted {
            // The blurred backdrop sits under the tint layers of the mock:
            // base, accent wash, gradient, then the accent wash again.
            let panes = self.visible_panes();
            let layout = if self.zoom.is_zoomed() {
                TreeLayout::default()
            } else {
                self.tree_layout.clone()
            };
            panel = panel.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| backdrop_blur(window, cx, bounds, &panes, &layout),
                )
                .absolute()
                .inset_0(),
            );
            for layer in [
                frost_base(),
                chrome_wash(accent),
                frost_gradient(),
                frost_wash(accent),
            ] {
                panel = panel.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(PANEL_RADIUS))
                        .bg(layer),
                );
            }
            panel = panel.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| frost_light(window, bounds, PANEL_RADIUS),
                )
                .absolute()
                .inset_0(),
            );
        }
        if let Some(shade) = self.panel_shade(Command::Panel) {
            panel = panel.child(shade);
        }
        if let Some(error) = self
            .settings_error
            .as_ref()
            .or(self.settings_load_error.as_ref())
        {
            panel = panel.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(11.))
                    .text_color(rgb(0x8b1e2d))
                    .child(error.clone()),
            );
        }
        if let Popup::Shortcut(action) = popup {
            let current = shortcut_label(self.settings.keybindings.get(action));
            panel = panel.child(
                div()
                    .px(px(10.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(binding_label(action)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .child(format!("Current: {current}")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .child("Press the new key combination. Escape cancels."),
                    ),
            );
        } else if matches!(popup, Popup::Search | Popup::TargetInput | Popup::Prefix(_)) {
            let placeholder = match popup {
                Popup::Search => "Find in terminal",
                Popup::TargetInput => "SSH host or user@host",
                Popup::Prefix(_) => "Title prefix",
                _ => "",
            };
            panel = panel.child(
                super::controls::field(accent, self.high_contrast)
                    .flex()
                    .h(px(36.))
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(Icon::Search.draw(16., 0x344351))
                    .child(div().min_w_0().truncate().text_ellipsis_start().child(
                        if self.query.is_empty() {
                            placeholder.to_string()
                        } else {
                            self.query.clone()
                        },
                    ))
                    .child(div().w(px(1.)).h(px(15.)).bg(rgb(0x344351))),
            );
            if popup == Popup::Search {
                if let Some(error) = self.current().read(cx).search_error() {
                    panel = panel.child(
                        div()
                            .px(px(10.))
                            .pt(px(5.))
                            .text_size(px(11.))
                            .text_color(rgb(0x8b1e2d))
                            .child(error),
                    );
                }
                let mode = |active: bool, label: &'static str| {
                    div()
                        .px(px(7.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(7.))
                        .text_size(px(11.))
                        .bg(rgb(if active { 0x254864 } else { 0xffffff }))
                        .text_color(rgb(if active { 0xffffff } else { 0x0b1720 }))
                        .child(label)
                };
                panel = panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .pt(px(6.))
                        .child(self.button(
                            Command::ToggleSearchCase,
                            "Match case",
                            mode(self.search_case, "Aa"),
                            cx,
                        ))
                        .child(self.button(
                            Command::ToggleSearchRegex,
                            "Regular expression",
                            mode(self.search_regex, ".*"),
                            cx,
                        ))
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(10.))
                                .text_color(rgb(0x344351))
                                .child("Enter older · Shift+Enter newer"),
                        ),
                );
            }
        } else {
            let confirm = matches!(popup, Popup::Confirm(_));
            if confirm {
                panel = panel.child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("A program is running."),
                );
            }
            if popup == Popup::Targets && !self.target_inventory.issues.is_empty() {
                let unavailable = self
                    .target_inventory
                    .issues
                    .iter()
                    .map(|issue| format!("{}: {}", issue.kind.label(), issue.status.label()))
                    .collect::<Vec<_>>()
                    .join(", ");
                panel = panel.child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .text_size(px(11.))
                        .child(format!("Unavailable tools: {unavailable}")),
                );
            }
            let mut list = div()
                .id("commands")
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .max_h(size.height - px(if confirm { 114. } else { 81. }));
            for (index, row) in self.rows(popup, cx).into_iter().enumerate() {
                let selected = self.choice == index;
                let state = row.shortcut.clone();
                let label = row.label.clone();
                let content = div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(11.))
                    .px(px(10.))
                    .child(div().size(px(16.)).when(
                        !matches!(row.action, Command::Toggle(_)) || state == "On",
                        |d| d.child(row.icon.draw(16., 0x374b5c)),
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .when(width >= px(255.), |d| {
                        d.child(div().text_size(px(12.)).child(state.clone()))
                    });
                let button = self
                    .button(Command::MenuItem(index), label.clone(), content, cx)
                    .role(Role::MenuItem)
                    .w_full()
                    .h(px(34.))
                    .tab_stop(false)
                    .when(!matches!(state.as_str(), "On" | "Off"), |d| {
                        d.aria_keyshortcuts(state.clone())
                    })
                    .when(matches!(state.as_str(), "On" | "Off"), |d| {
                        d.aria_label(format!("{} {}", row.label, state))
                    })
                    .when(selected, |d| {
                        d.aria_active_descendant()
                            .bg(rgb(mix(0xffffff, accent, 15)))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .on_hover(cx.listener(move |view, hover, _, cx| {
                        if *hover && view.choice != index {
                            view.choice = index;
                            cx.notify();
                        }
                    }));
                list = list.child(
                    div()
                        .when(row.separator, |d| {
                            d.child(div().mx(px(9.)).my(px(4.)).h(px(1.)).bg(rgba(0x1d32461b)))
                        })
                        .child(self.project(Command::MenuItem(index), button)),
                );
            }
            panel = panel.child(list);
        }
        div()
            .absolute()
            .inset_0()
            .child(div().absolute().inset_0().occlude().on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _, window, cx| {
                    cx.stop_propagation();
                    view.execute(Command::Cancel, window, cx);
                }),
            ))
            .child(self.project(Command::Panel, panel))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Bounds, GUTTER, HEADER, STATUS, branch_divider_line, point, px, sheet_bounds, size,
    };
    use crate::ui::tree::{Axis, PaneId, Rect, SplitTree, divider_bounds, layout_tree};

    #[test]
    fn sheet_spans_between_gutters_below_the_strip() {
        let sheet = sheet_bounds(size(px(800.), px(600.)));
        assert_eq!(sheet.origin, point(px(GUTTER), px(HEADER)));
        assert_eq!(sheet.size.width, px(800. - 2. * GUTTER));
        assert_eq!(sheet.size.height, px(600. - HEADER - STATUS));
    }

    #[test]
    fn nested_divider_lines_follow_each_branch() {
        let first = PaneId::next();
        let top = PaneId::next();
        let middle = PaneId::next();
        let bottom = PaneId::next();
        let tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::branch(
                Axis::Rows,
                SplitTree::Leaf(top),
                SplitTree::branch(
                    Axis::Columns,
                    SplitTree::Leaf(middle),
                    SplitTree::Leaf(bottom),
                ),
            ),
        );
        let layout = layout_tree(
            &tree,
            Rect {
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            },
        );
        assert_eq!(layout.branches.len(), 3);

        let panel = Bounds::new(point(px(350.), px(250.)), size(px(300.), px(200.)));
        for branch in &layout.branches {
            let gap = divider_bounds(branch);
            let line = branch_divider_line(branch);
            match branch.axis {
                Axis::Columns => {
                    assert_eq!(line.origin.x, px(GUTTER + gap.x + gap.width / 2. - 0.5));
                    assert_eq!(line.size.width, px(1.));
                    assert_eq!(line.size.height, px(gap.height));
                    assert_eq!(line.origin.y, px(HEADER + gap.y));
                }
                Axis::Rows => {
                    assert_eq!(line.origin.y, px(HEADER + gap.y + gap.height / 2. - 0.5));
                    assert_eq!(line.size.height, px(1.));
                    assert_eq!(line.size.width, px(gap.width));
                    assert_eq!(line.origin.x, px(GUTTER + gap.x));
                }
            }
            assert!(!line.intersect(&panel).is_empty());
        }
    }
}
