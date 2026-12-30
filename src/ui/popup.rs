use std::time::Instant;

use super::{
    Axis, FocusDirection, Workspace,
    controls::Icon,
    notebook::{GUTTER, STATUS},
    shortcut_label,
    tree::{ClosePlan, PaneId, TabId, WindowId, group_close_plan, pane_close_plan},
};
use crate::{
    core::{Direction, SearchDirection, SearchOptions},
    launch::LaunchTarget,
};
use gpui::{prelude::*, *};
use meniscus_core::theme::Tokens;
use meniscus_ui::panel;

fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let cx = 3. * x1;
    let bx = 3. * (x2 - x1) - cx;
    let ax = 1. - cx - bx;
    let cy = 3. * y1;
    let by = 3. * (y2 - y1) - cy;
    let ay = 1. - cy - by;
    let mut t = x;
    for _ in 0..5 {
        let x_of_t = ((ax * t + bx) * t + cx) * t;
        let d = (3. * ax * t + 2. * bx) * t + cx;
        if d.abs() < 1e-6 {
            break;
        }
        t -= (x_of_t - x) / d;
    }
    ((ay * t + by) * t + cy) * t
}

/// Open/retract progress of the popup panel. `0` is closed, `1` is settled.
/// A retract that starts mid-emerge reverses from the current progress.
#[derive(Default)]
pub(super) struct PanelMotion {
    started: Option<Instant>,
    from: f32,
    target: f32,
}

impl PanelMotion {
    pub(super) fn progress(&self, now: Instant, reduced: bool) -> f32 {
        if reduced {
            return self.target;
        }
        let Some(start) = self.started else {
            return self.target;
        };
        let distance = (self.target - self.from).abs();
        if distance == 0. {
            return self.target;
        }
        let popover = meniscus_core::theme::Motion::default().popover;
        let base = if self.target > self.from {
            popover.open
        } else {
            popover.close
        };
        let duration = base
            .mul_f32(distance)
            .max(std::time::Duration::from_millis(1));
        let u = (now.duration_since(start).as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
        // The retract eases with cubic-bezier(0.65, 0, 0.35, 1); the emerge
        // uses the shared card fade on a linear clock.
        let u = if self.target < self.from {
            cubic_bezier(0.65, 0., 0.35, 1., u)
        } else {
            u
        };
        self.from + (self.target - self.from) * u
    }

    /// True while a retract is in flight and the panel still covers the
    /// screen. A settled closed panel is not "closing"; input is live
    /// again once the animation lands.
    pub(super) fn closing(&self, now: Instant, reduced: bool) -> bool {
        self.started.is_some() && self.target == 0.0 && self.progress(now, reduced) > 0.0
    }

    /// The progress value this motion settles on.
    pub(super) fn target(&self) -> f32 {
        self.target
    }

    pub(super) fn animate_to(&mut self, target: f32, reduced: bool) {
        let now = Instant::now();
        let current = self.progress(now, reduced);
        if reduced || current == target {
            self.started = None;
            self.from = target;
            self.target = target;
            return;
        }
        self.from = current;
        self.target = target;
        self.started = Some(now);
    }

    fn emerge(&mut self, reduced: bool) {
        self.animate_to(1., reduced);
    }

    fn retract(&mut self, reduced: bool) {
        self.animate_to(0., reduced);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Pane(PaneId),
    Group(TabId),
    Window,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Popup {
    Menu,
    Search,
    Targets,
    TargetInput,
    Overview,
    Prefix(PaneId),
    Confirm(Target),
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
    Preferences,
    Back,
    MenuItem(usize),
    OpenTarget(usize),
    Toolbar,
}

// Visual hints separate modifiers with spaces. ARIA uses spaces between
// alternate shortcuts and plus signs inside a single chord.
fn aria_shortcut(hint: &str) -> String {
    match hint {
        "Esc" => "Escape".into(),
        "Ctrl+Shift+Left" => "Control+Shift+ArrowLeft".into(),
        "Ctrl+Shift+Right" => "Control+Shift+ArrowRight".into(),
        _ => hint
            .replace(' ', "+")
            .replace("Ctrl+", "Control+")
            .replace("Super+", "Meta+"),
    }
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
        let fresh = self.popup.is_none()
            || self
                .panel_motion
                .closing(Instant::now(), self.settings.reduce_motion);
        if self.memory_panel.is_some() || self.branch_panel.is_some() {
            self.footer_motion
                .animate_to(0., self.settings.reduce_motion);
        }
        self.popup = Some(popup);
        if fresh {
            self.panel_motion.emerge(self.settings.reduce_motion);
        }
        self.settings_error = None;
        self.choice = 0;
        self.scroll = meniscus_ui::controls::PageScroll::default();
        if matches!(popup, Popup::Search | Popup::TargetInput | Popup::Prefix(_)) {
            self.open_input(popup, window, cx);
        } else {
            self.input = None;
            self._input_sub = None;
            self.popup_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Ask the panel to retract. The panel stays mounted until the
    /// retract finishes; `render` finalizes it then.
    pub(super) fn retract_panel(&mut self) {
        if self.popup.is_some()
            && !self
                .panel_motion
                .closing(Instant::now(), self.settings.reduce_motion)
        {
            self.panel_motion.retract(self.settings.reduce_motion);
        }
    }

    /// The panel a page belongs to, if any. Sub-pages show a back row.
    fn parent_of(popup: Popup) -> Option<Popup> {
        match popup {
            Popup::Targets | Popup::Overview => Some(Popup::Menu),
            Popup::TargetInput => Some(Popup::Targets),
            Popup::Prefix(_) => Some(Popup::Overview),
            _ => None,
        }
    }

    /// Sanitize an input value per popup, matching the previous
    /// hand-rolled handling: control characters are dropped, search
    /// keeps spaces, target input drops whitespace, and each popup
    /// has a length cap. `InputState` already strips control
    /// characters, but it has no cap or whitespace rule.
    fn sanitize_query(popup: Popup, raw: &str) -> String {
        let (cap, drop_whitespace) = match popup {
            Popup::Search => (1024, false),
            Popup::TargetInput => (512, true),
            Popup::Prefix(_) => (64, false),
            _ => (1024, false),
        };
        raw.chars()
            .filter(|c| !c.is_control() && !(drop_whitespace && c.is_whitespace()))
            .take(cap)
            .collect()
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

    /// Creates (or reuses) the shared Meniscus input for text popups.
    /// The input owns editing, caret and focus; `query` mirrors its
    /// value so search/submit paths stay unchanged.
    fn open_input(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        use meniscus_ui::text_input::{InputEvent, InputState};
        let tokens = self.meniscus_tokens(cx);
        let placeholder = match popup {
            Popup::Search => "Find in terminal",
            Popup::TargetInput => "SSH host or user@host",
            Popup::Prefix(_) => "Title prefix",
            _ => "",
        };
        let initial = self.query.clone();
        let weak = std::sync::Arc::new(cx.weak_entity());
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .tokens(&tokens)
                .default_value(initial)
                .on_submit({
                    let weak = weak.clone();
                    move |value, _window, cx| {
                        let _ = weak.update_in(cx, |view, window, cx| match view.popup {
                            Some(Popup::Search) => {
                                view.query = value.to_string();
                                view.run_search(SearchDirection::Previous, cx);
                            }
                            Some(Popup::TargetInput) => {
                                view.query = value.to_string();
                                view.open_ssh_destination(window, cx);
                            }
                            Some(Popup::Prefix(pane)) => {
                                view.set_title_prefix(pane, value.to_string());
                                view.query.clear();
                                view.popup = Some(Popup::Overview);
                                view.choice = 0;
                            }
                            _ => {}
                        });
                    }
                })
                .on_cancel({
                    let weak = weak.clone();
                    move |_window, cx| {
                        let _ = weak.update(cx, |view, _cx| view.retract_panel());
                    }
                })
        });
        input.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        self._input_sub = Some(cx.subscribe(&input, |view, _, event, _cx| {
            if *event != InputEvent::Change {
                return;
            }
            let Some(popup) = view.popup else { return };
            let Some(input) = &view.input else { return };
            let raw = input.read(_cx).value().to_string();
            let sanitized = Self::sanitize_query(popup, &raw);
            // Mirror the sanitized value into `query` (the value
            // search/submit consume). InputState has no window here,
            // so a write-back is not available in this callback;
            // its own editing already strips control characters.
            let _ = &raw;
            view.query = sanitized;
            if popup == Popup::Search {
                // Incremental search: every edit re-runs from the
                // previous match, as the hand-rolled input did.
                let options = view.search_options();
                let query = view.query.clone();
                view.current().update(_cx, |pane, cx| {
                    pane.search(query, options, SearchDirection::Previous, cx)
                });
                _cx.notify();
            }
        }));
        input.update(cx, |state, cx| state.focus(window, cx));
        self.input = Some(input);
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
        self.retract_panel();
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

    pub(super) fn execute(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        // While the panel is on its way out it stops taking input. A fresh
        // show request still lands: it reverses the retract into an emerge.
        if self
            .panel_motion
            .closing(Instant::now(), self.settings.reduce_motion)
            && !matches!(command, Command::Show(_))
        {
            return;
        }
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
        if let Preferences = command {
            self.retract_panel();
            super::prefs::open_preferences(cx.weak_entity(), cx);
            return;
        }
        if let Back = command {
            if let Some(parent) = popup.and_then(Self::parent_of) {
                self.show(parent, window, cx);
            } else {
                self.retract_panel();
            }
            return;
        }
        if let SetTitlePrefix(pane) = command {
            self.show(Popup::Prefix(pane), window, cx);
            return;
        }
        // Both search mode chips keep the find popup open. Every other
        // command starts the retract.
        let keep = match popup {
            Some(Popup::Search) => matches!(command, ToggleSearchCase | ToggleSearchRegex),
            _ => false,
        };
        if popup == Some(Popup::Search) && !keep {
            self.clear_query(cx);
        }
        if !keep {
            self.retract_panel();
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
            Toolbar => {
                if !self.toolbar.contains_focused(window, cx) {
                    self.toolbar.focus(window, cx);
                    window.focus_next(cx);
                }
                return;
            }
            Cancel => self.settings_error = None,
            MenuItem(_) | Show(_) | SetTitlePrefix(_) | Preferences | Back => (),
            OpenTarget(index) => self.open_target(index, window, cx),
        }
        if self.popup.is_none()
            || self
                .panel_motion
                .closing(Instant::now(), self.settings.reduce_motion)
        {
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
                    row(Preferences, "Preferences", String::new(), Icon::Preferences).group(),
                ]);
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
            Popup::Prefix(_) => Vec::new(),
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
        // While the panel is on its way out it stops taking input.
        if self
            .panel_motion
            .closing(Instant::now(), self.settings.reduce_motion)
        {
            return;
        }
        if matches!(name, "escape" | "f10") {
            // Escape steps back to the parent page, and closes from the root.
            if let Some(parent) = Self::parent_of(popup) {
                self.show(parent, window, cx);
            } else {
                self.execute(Command::Cancel, window, cx);
            }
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
        } else if matches!(popup, Popup::Prefix(_) | Popup::TargetInput | Popup::Search) {
            // InputState owns editing, caret, selection, Enter (submit)
            // and Escape (cancel). It has no Up/Down handling, and the
            // capture handler here runs before it, so walk search
            // matches here. Other popups leave the input alone.
            if popup == Popup::Search {
                match name {
                    "down" => self.run_search(SearchDirection::Next, cx),
                    "up" => {
                        let direction = if key.modifiers.shift {
                            SearchDirection::Next
                        } else {
                            SearchDirection::Previous
                        };
                        self.run_search(direction, cx);
                    }
                    _ => {}
                }
            }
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

    /// Keep the anchor outside the shared pressure transform so its hit area stays fixed.
    pub(super) fn panel_surface(
        &self,
        base: Stateful<Div>,
        content: Div,
        progress: f32,
        tokens: &Tokens,
    ) -> Stateful<Div> {
        let reduced = tokens.preferences().reduced_motion;
        let progress = panel::emerge_progress(progress, reduced);
        let opacity = panel::page_opacity(progress, tokens.motion.popover.page_fade_end, reduced);
        base.child(panel::pressable_frost_panel(
            "frost",
            progress,
            content.opacity(opacity),
            tokens,
        ))
    }

    pub(super) fn panel(
        &self,
        popup: Popup,
        progress: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let size = window.viewport_size();
        let width = (size.width - px(2. * GUTTER)).min(px(280.));
        let tokens = self.overlay_tokens(cx);
        let (_, ink, muted) = meniscus_ui::materials::frost_palette(&tokens);
        let base = div()
            .id("panel")
            .key_context("RtermPopup")
            .absolute()
            .top(px(super::HEADER))
            .right(px(GUTTER))
            .w(width)
            .max_h(size.height - px(super::HEADER + STATUS + 6.))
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
                Popup::Confirm(_) => "A program is running",
                Popup::Menu => "Menu",
            });
        let mut content = div().p(px(8.));
        if Self::parent_of(popup).is_some() {
            let title = match popup {
                Popup::Targets => "Open target",
                Popup::TargetInput => "SSH destination",
                Popup::Overview => "Tabs and windows",
                Popup::Prefix(_) => "Title prefix",
                _ => "",
            };
            content = content.child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(2.))
                    .pb(px(4.))
                    .child(self.icon_button(
                        Command::Back,
                        "Back",
                        Icon::Left.draw(16., ink),
                        &tokens,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(self.icon_button(
                        Command::Cancel,
                        "Close",
                        Icon::Close.draw(16., ink),
                        &tokens,
                        cx,
                    )),
            );
        }
        if let Some(error) = self
            .settings_error
            .as_ref()
            .or(self.settings_load_error.as_ref())
        {
            content = content.child(
                div()
                    .px(px(8.))
                    .py(px(5.))
                    .text_size(px(11.))
                    .text_color(meniscus_ui::materials::to_rgba(tokens.colors.danger))
                    .child(error.clone()),
            );
        }
        if matches!(popup, Popup::Search | Popup::TargetInput | Popup::Prefix(_)) {
            let placeholder = match popup {
                Popup::Search => "Find in terminal",
                Popup::TargetInput => "SSH host or user@host",
                Popup::Prefix(_) => "Title prefix",
                _ => "",
            };
            content = content.child(
                meniscus_ui::controls::field("search-field".into(), true, &tokens)
                    .flex()
                    .h(px(36.))
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .child(Icon::Search.draw(16., ink))
                    .child(match &self.input {
                        Some(input) => meniscus_ui::text_input::Input::new(input)
                            .with_tokens(&tokens)
                            .w_full()
                            .into_any_element(),
                        None => div()
                            .text_color(meniscus_ui::materials::to_rgba(tokens.colors.ink_3))
                            .child(placeholder.to_string())
                            .into_any_element(),
                    }),
            );
            if popup == Popup::Search {
                if let Some(error) = self.current().read(cx).search_error() {
                    content = content.child(
                        div()
                            .px(px(10.))
                            .pt(px(5.))
                            .text_size(px(11.))
                            .text_color(meniscus_ui::materials::to_rgba(tokens.colors.danger))
                            .child(error),
                    );
                }
                content = content.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .pt(px(6.))
                        .child(self.button(
                            Command::ToggleSearchCase,
                            "Match case",
                            "Aa",
                            &tokens,
                            cx,
                        ))
                        .child(self.button(
                            Command::ToggleSearchRegex,
                            "Regular expression",
                            ".*",
                            &tokens,
                            cx,
                        ))
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(10.))
                                .text_color(muted)
                                .child("Enter older · Shift+Enter newer"),
                        ),
                );
            }
        } else {
            let confirm = matches!(popup, Popup::Confirm(_));
            if confirm {
                content = content.child(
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
                content = content.child(
                    div()
                        .px(px(8.))
                        .py(px(5.))
                        .text_size(px(11.))
                        .child(format!("Unavailable tools: {unavailable}")),
                );
            }
            let banner = self.settings_error.is_some() || self.settings_load_error.is_some();
            let list_max = (size.height
                - px(super::HEADER + STATUS + 6. + 16.)
                - if banner { px(30.) } else { px(0.) })
            .max(px(48.));
            let mut list = meniscus_ui::controls::reveal_focus(
                div().id("commands").overflow_y_scroll().max_h(list_max),
                &self.scroll,
                &tokens,
            );
            for (index, row) in self.rows(popup, cx).into_iter().enumerate() {
                let selected = self.choice == index;
                let mut item = meniscus_ui::row::Row::new(format!("menu-item-{index}"), row.label)
                    .role(Role::MenuItem)
                    .selected(selected)
                    .focusable(false)
                    .leading(div().size(px(16.)).child(row.icon.draw(16., ink)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.execute(Command::MenuItem(index), window, cx);
                    }));
                if selected {
                    item = item.aria_active_descendant();
                }
                if !row.shortcut.is_empty() {
                    item = item.aria_keyshortcuts(aria_shortcut(&row.shortcut));
                }
                if width >= px(255.) {
                    item = item.trailing_hint(row.shortcut);
                }
                let button = div()
                    .id(format!("menu-item-hover-{index}"))
                    .w_full()
                    .on_hover(cx.listener(move |view, hover, _, cx| {
                        if *hover && view.choice != index {
                            view.choice = index;
                            cx.notify();
                        }
                    }))
                    .child(item.build(&tokens));
                list = list.child(
                    div()
                        .when(row.separator, |d| {
                            d.child(
                                div()
                                    .mx(px(9.))
                                    .my(px(4.))
                                    .h(px(1.))
                                    .bg(meniscus_ui::materials::to_rgba(tokens.hairline)),
                            )
                        })
                        .child(button),
                );
            }
            content = content.child(list);
        }
        let panel = self.panel_surface(base, content, progress, &tokens);
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_any_mouse_down(cx.listener(|view, _, window, cx| {
                        cx.stop_propagation();
                        view.execute(Command::Cancel, window, cx);
                    })),
            )
            .child(panel)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn menu_shortcuts_describe_one_chord_per_command() {
        assert_eq!(super::aria_shortcut("Ctrl Shift t"), "Control+Shift+t");
        assert_eq!(super::aria_shortcut("Super Alt x"), "Meta+Alt+x");
        assert_eq!(
            super::aria_shortcut("Ctrl+Shift+Left"),
            "Control+Shift+ArrowLeft"
        );
        assert_eq!(super::aria_shortcut("Esc"), "Escape");
    }

    #[test]
    fn test_popup_motion_reduced_open_and_close_are_immediate() {
        let mut motion = super::PanelMotion::default();
        motion.emerge(true);
        assert_eq!(motion.progress(super::Instant::now(), true), 1.);
        motion.retract(true);
        assert_eq!(motion.progress(super::Instant::now(), true), 0.);
        assert!(!motion.closing(super::Instant::now(), true));
    }
}
