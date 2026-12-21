use std::time::Instant;

use super::{
    Axis, FocusDirection, Workspace,
    controls::{Icon, frost_fallback, frost_light, frost_shadow, mix},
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
};
use gpui::{prelude::*, *};

// --- Emerge motion, ported from rshell's frost panel -----------------------
//
// The panel grows out of its control from a 24 px seed and shrinks back on
// close. The geometry is the same `smooth(phase())` interpolation rshell uses;
// the opacity rides the same progress. Keep the two in lockstep with rshell.

const OPEN: std::time::Duration = std::time::Duration::from_millis(370);
const CLOSE: std::time::Duration = std::time::Duration::from_millis(360);
const REDUCED: std::time::Duration = std::time::Duration::from_millis(120);
const SEED: f32 = 24.;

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

fn smooth(t: f32) -> f32 {
    t * t * (3. - 2. * t)
}

fn phase(p: f32, start: f32, end: f32) -> f32 {
    ((p - start) / (end - start)).clamp(0., 1.)
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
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
        let Some(start) = self.started else {
            return self.target;
        };
        let distance = (self.target - self.from).abs();
        if distance == 0. {
            return self.target;
        }
        let base = if reduced {
            REDUCED
        } else if self.target > self.from {
            OPEN
        } else {
            CLOSE
        };
        let duration = base
            .mul_f32(distance)
            .max(std::time::Duration::from_millis(1));
        let u = (now.duration_since(start).as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
        // The retract eases with cubic-bezier(0.65, 0, 0.35, 1); the emerge
        // keeps a linear clock and lets the blob geometry ease itself.
        let u = if self.target < self.from && !reduced {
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
        if (current - target).abs() < f32::EPSILON && self.started.is_none() {
            return;
        }
        if current == target {
            self.started = None;
            self.from = target;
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

/// The card while it emerges: a rounded rectangle that grows from a 24 px
/// circle parked under the trigger, widening and sinking into its final
/// bounds. `opens_up` mirrors the growth vertically for panels anchored
/// above a footer control and seeds them from the centre.
#[derive(Clone, Copy)]
struct Card {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    radius: f32,
}

fn emerging_card(size: Size<Pixels>, seed_x: f32, progress: f32, opens_up: bool) -> Card {
    let wide = f32::from(size.width);
    let tall = f32::from(size.height);
    let seed = SEED.min(wide.max(tall));
    let growth = smooth(phase(progress, 0.12, 1.));
    let width = lerp(seed.min(wide), wide, growth);
    let seed_x = if opens_up {
        wide / 2.
    } else {
        seed_x.clamp(seed / 2., (wide - seed / 2.).max(seed / 2.))
    };
    // The seed starts fully above the anchored edge and sinks into place.
    let seed_top = lerp(-(seed / 2.), 0., smooth(phase(progress, 0., 0.22)));
    let top = lerp(seed_top, 0., growth);
    let height = lerp(seed.min(tall), tall, growth).min(tall - top);
    let left = (lerp(seed_x, wide / 2., growth) - width / 2.).clamp(0., (wide - width).max(0.));
    let radius = lerp(seed / 2., PANEL_RADIUS, growth)
        .min(width / 2.)
        .min(height / 2.);
    let top = if opens_up { tall - (top + height) } else { top };
    Card {
        left,
        top,
        width,
        height,
        radius,
    }
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Point<Pixels>> {
    let steps = 8;
    let corners = [
        (x + w - r, y + r, -90.0f32, 0.0f32),
        (x + w - r, y + h - r, 0.0, 90.0),
        (x + r, y + h - r, 90.0, 180.0),
        (x + r, y + r, 180.0, 270.0),
    ];
    let mut points = Vec::with_capacity((steps + 1) * corners.len());
    for (cx, cy, from, to) in corners {
        for i in 0..=steps {
            let a = (from + (to - from) * i as f32 / steps as f32).to_radians();
            points.push(point(px(cx + r * a.cos()), px(cy + r * a.sin())));
        }
    }
    points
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
    radius: f32,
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
        Some((bounds, px(radius))),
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
        let fresh = self.popup.is_none()
            || self
                .panel_motion
                .closing(Instant::now(), self.motion.reduced);
        self.popup = Some(popup);
        if fresh {
            self.panel_motion.emerge(self.motion.reduced);
        }
        self.settings_error = None;
        self.choice = 0;
        self.scroll = meniscus_ui::controls::PageScroll::default();
        self.popup_focus.focus(window, cx);
        cx.notify();
    }

    /// Ask the panel to retract. The panel stays mounted until the
    /// retract finishes; `render` finalizes it then.
    pub(super) fn retract_panel(&mut self) {
        if self.popup.is_some()
            && !self
                .panel_motion
                .closing(Instant::now(), self.motion.reduced)
        {
            self.panel_motion.retract(self.motion.reduced);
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
            .closing(Instant::now(), self.motion.reduced)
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
                self.toolbar.focus(window, cx);
                return;
            }
            Cancel => self.settings_error = None,
            Panel | MenuItem(_) | Show(_) | SetTitlePrefix(_) | Preferences | Back => (),
            OpenTarget(index) => self.open_target(index, window, cx),
        }
        if self.popup.is_none()
            || self
                .panel_motion
                .closing(Instant::now(), self.motion.reduced)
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
            .closing(Instant::now(), self.motion.reduced)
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
        } else if let Popup::Prefix(pane) = popup {
            match name {
                "enter" => {
                    let prefix = self.query.clone();
                    self.set_title_prefix(pane, prefix);
                    self.query.clear();
                    self.popup = Some(Popup::Overview);
                    self.choice = 0;
                    self.scroll = meniscus_ui::controls::PageScroll::default();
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

    /// The shared frost surface of a popup panel. While the card emerges
    /// the blur and translucent tint follow the same rounded mask, so no
    /// full-size shadow, fallback or background shows before the area
    /// exists. `opens_up` mirrors the growth for footer anchors.
    pub(super) fn panel_surface(
        &self,
        base: Stateful<Div>,
        progress: f32,
        opens_up: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let frosted = !self.high_contrast && !self.reduce_transparency;
        let emerging = progress < 1.0 && !self.motion.reduced;
        let mut panel = base.overflow_hidden();
        if emerging {
            let panes = self.visible_panes();
            let layout = if self.zoom.is_zoomed() {
                TreeLayout::default()
            } else {
                self.tree_layout.clone()
            };
            let high_contrast = self.high_contrast;
            panel = panel.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let card = emerging_card(
                            bounds.size,
                            f32::from(bounds.size.width) - 20.,
                            progress,
                            opens_up,
                        );
                        let area = Bounds::new(
                            bounds.origin + point(px(card.left), px(card.top)),
                            size(px(card.width), px(card.height)),
                        );
                        if frosted {
                            backdrop_blur(window, cx, area, card.radius, &panes, &layout);
                        }
                        let points =
                            rounded_rect(card.left, card.top, card.width, card.height, card.radius);
                        let mut path = PathBuilder::fill();
                        let points: Vec<Point<Pixels>> =
                            points.iter().map(|p| *p + bounds.origin).collect();
                        path.add_polygon(&points, true);
                        if let Ok(path) = path.build() {
                            window.paint_path(
                                path,
                                if frosted {
                                    crate::ui::controls::frost_base()
                                } else {
                                    frost_fallback(high_contrast)
                                },
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        } else {
            panel = panel
                .shadow(frost_shadow(self.high_contrast))
                .bg(if frosted {
                    transparent_black().into()
                } else {
                    frost_fallback(self.high_contrast)
                });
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
                        move |bounds, _, window, cx| {
                            backdrop_blur(window, cx, bounds, PANEL_RADIUS, &panes, &layout)
                        },
                    )
                    .absolute()
                    .inset_0(),
                );
                let tokens = self.meniscus_tokens(cx);
                let (frost_bg, _, _) = meniscus_ui::materials::frost_palette(&tokens);
                let (rim_light, rim_dark) = meniscus_ui::materials::panel_rim_lines(
                    tokens.meniscus().frost.rim,
                    tokens.fallbacks.edge,
                    &tokens,
                );
                panel = panel
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded(px(PANEL_RADIUS))
                            .bg(frost_bg),
                    )
                    .child(meniscus_ui::materials::surface_rim(
                        PANEL_RADIUS,
                        rim_light,
                        rim_dark.unwrap_or_else(|| transparent_black().into()),
                    ));
                panel = panel.child(
                    canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| frost_light(window, bounds, PANEL_RADIUS),
                    )
                    .absolute()
                    .inset_0(),
                );
            }
        }
        panel
    }

    pub(super) fn panel(
        &self,
        popup: Popup,
        progress: f32,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let accent = cx.global::<super::Theme>().accent;
        let size = window.viewport_size();
        let width = (size.width - px(2. * GUTTER)).min(px(280.));
        // The emerge: while the card is growing it is one solid frost shape,
        // and the content fades in. Once settled the card becomes the usual
        // frosted stack.
        let emerging = progress < 1.0 && !self.motion.reduced;
        let content_opacity = if self.motion.reduced {
            progress
        } else {
            smooth(phase(progress, 0.3, 1.0))
        };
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
        let base = self.pressure_face(base, Command::Panel, cx);
        let mut panel = self.panel_surface(base, progress, false, cx);
        if !emerging && let Some(shade) = self.panel_shade(Command::Panel) {
            panel = panel.child(shade);
        }
        let mut content = div().opacity(content_opacity);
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
                    .child(self.project(
                        Command::Back,
                        self.tool(Command::Back, "Back", Icon::Left, cx),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(self.project(
                        Command::Cancel,
                        self.tool(Command::Cancel, "Close", Icon::Close, cx),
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
                    .text_color(rgb(0x8b1e2d))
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
                    content = content.child(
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
                content = content.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .pt(px(6.))
                        .child(self.project(
                            Command::ToggleSearchCase,
                            self.button(
                                Command::ToggleSearchCase,
                                "Match case",
                                mode(self.search_case, "Aa"),
                                cx,
                            ),
                        ))
                        .child(self.project(
                            Command::ToggleSearchRegex,
                            self.button(
                                Command::ToggleSearchRegex,
                                "Regular expression",
                                mode(self.search_regex, ".*"),
                                cx,
                            ),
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
                &self.meniscus_tokens(cx),
            );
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
                    .child(div().size(px(16.)).child(row.icon.draw(16., 0x374b5c)))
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
            content = content.child(list);
        }
        panel = panel.child(content);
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
