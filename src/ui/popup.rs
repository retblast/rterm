use super::{
    Axis, Workspace,
    controls::{
        Icon, chrome_wash, frost_base, frost_fallback, frost_gradient, frost_light, frost_shadow,
        frost_wash, mix,
    },
    notebook::{GUTTER, HEADER, SHEET_RADIUS, STATUS},
    visible_tabs,
};
use crate::{core::Direction, pane::Pane};
use gpui_kit::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Pane(usize),
    Pair(usize, usize),
    Window,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Popup {
    Menu,
    Preferences,
    Search,
    Confirm(Target),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Command {
    New,
    NewWindow,
    Select(usize),
    Cycle(bool),
    Close(usize),
    ClosePair(usize, usize),
    Split(Axis),
    Peer,
    Copy,
    Paste,
    CopyOutput,
    SelectOutput,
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
    Panel,
    MenuItem(usize),
    Toolbar,
}

struct Row {
    action: Command,
    label: &'static str,
    shortcut: &'static str,
    icon: Icon,
    separator: bool,
}

impl Row {
    fn new(action: Command, label: &'static str, shortcut: &'static str, icon: Icon) -> Self {
        Self {
            action,
            label,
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

/// The one pixel divider line centred in the gap between two split panes.
fn divider_line(first: Bounds<Pixels>, second: Bounds<Pixels>) -> Option<Bounds<Pixels>> {
    if second.left() >= first.right() {
        let top = first.top().max(second.top());
        let bottom = first.bottom().min(second.bottom());
        if bottom <= top {
            return None;
        }
        let x = (f32::from(first.right()) + f32::from(second.left())) / 2. - 0.5;
        Some(Bounds::new(point(px(x), top), size(px(1.), bottom - top)))
    } else if second.top() >= first.bottom() {
        let left = first.left().max(second.left());
        let right = first.right().min(second.right());
        if right <= left {
            return None;
        }
        let y = (f32::from(first.bottom()) + f32::from(second.top())) / 2. - 0.5;
        Some(Bounds::new(point(left, px(y)), size(right - left, px(1.))))
    } else {
        None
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
            if let [(_, first), (_, second)] = visible.as_slice()
                && let Some(line) = divider_line(*first, *second)
                && !line.intersect(&source).is_empty()
            {
                window.paint_quad(quad(
                    line,
                    Corners::all(px(0.)),
                    rgb(0x666666),
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        },
    );
}

impl Workspace {
    pub(super) fn show(&mut self, popup: Popup, window: &mut Window, cx: &mut Context<Self>) {
        if self.popup == Some(Popup::Search) {
            self.clear_query(cx);
        }
        self.popup = Some(popup);
        self.choice = 0;
        self.scroll = ScrollHandle::new();
        self.popup_focus.focus(window, cx);
        cx.notify();
    }

    fn clear_query(&mut self, cx: &mut Context<Self>) {
        self.query.clear();
        self.current()
            .update(cx, |pane, cx| pane.search(String::new(), cx));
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
                && let Some(row) = self.rows(popup).get(index)
            {
                self.execute(row.action, window, cx);
            }
            return;
        }
        if let Show(kind) = command {
            self.show(kind, window, cx);
            return;
        }
        if popup == Some(Popup::Search) {
            self.clear_query(cx);
        }
        if popup != Some(Popup::Preferences)
            || !matches!(
                command,
                Toggle(_) | Zoom(_) | Contrast | ReduceMotion | ReduceTransparency
            )
        {
            self.popup = None;
        }
        match command {
            New => self.open_tab(window, cx),
            NewWindow => {
                let spec = {
                    let pane = self.current().read(cx);
                    let live = pane.cwd();
                    pane.new_tab_spec(live.is_dir().then_some(live.as_path()))
                };
                crate::window::open(spec, cx)
            }
            Select(index) => self.active = index,
            Cycle(reverse) => {
                self.active =
                    super::notebook::cycle(self.tabs.len(), &self.splits, self.active, reverse);
            }
            Peer => self.active = self.peer().unwrap_or(self.active),
            Split(axis) => self.split(axis, window, cx),
            Close(index) if self.tabs[index].pane.read(cx).busy() => {
                self.show(Popup::Confirm(Target::Pane(index)), window, cx);
                return;
            }
            Close(index) | Confirm(Target::Pane(index)) => {
                self.close_tab(index, window, cx);
                return;
            }
            ClosePair(..) if !window.modifiers().alt => return,
            ClosePair(a, b) | Confirm(Target::Pair(a, b)) => {
                // Only the original two members can be closed by this action.
                if !self.splits.iter().any(|s| (s.first, s.second) == (a, b)) {
                    return;
                }
                if matches!(command, ClosePair(..))
                    && [a, b].iter().any(|&i| self.tabs[i].pane.read(cx).busy())
                {
                    self.show(Popup::Confirm(Target::Pair(a, b)), window, cx);
                    return;
                }
                self.close_tab(b, window, cx);
                self.close_tab(a, window, cx);
                return;
            }
            Confirm(Target::Window) => {
                window.remove_window();
                return;
            }
            Copy => self.current().update(cx, |pane, cx| pane.copy(cx)),
            Paste => self.current().update(cx, |pane, cx| pane.paste(cx)),
            CopyOutput => self.current().update(cx, |pane, cx| pane.copy_output(cx)),
            SelectOutput => self.current().update(cx, |pane, cx| pane.select_output(cx)),
            Prompt(direction) => self
                .current()
                .update(cx, |pane, cx| pane.jump_prompt(direction, cx)),
            Notify => self.notify_now(window, cx),
            Zoom(delta) => self.current().update(cx, |pane, cx| pane.zoom(delta, cx)),
            Toggle(field) => self.status.toggle(field),
            Contrast => self.high_contrast = !self.high_contrast,
            ReduceTransparency => self.reduce_transparency = !self.reduce_transparency,
            ReduceMotion => self.motion.reduced = !self.motion.reduced,
            Toolbar => {
                self.toolbar.focus(window, cx);
                return;
            }
            Cancel | Panel | MenuItem(_) | Show(_) => (),
        }
        if self.popup.is_none() {
            self.focus_grid(window, cx);
        }
        cx.notify();
    }

    fn rows(&self, popup: Popup) -> Vec<Row> {
        use Command::*;
        let row = Row::new;
        match popup {
            Popup::Menu => {
                let split = self.splits.iter().find(|s| s.peer(self.active).is_some());
                let label = |axis, text| {
                    if split.is_some_and(|s| s.axis == axis) {
                        "Join panes"
                    } else {
                        text
                    }
                };
                let mut rows = vec![
                    row(New, "New terminal", "Ctrl Shift T", Icon::Plus),
                    row(NewWindow, "New window", "Ctrl Shift N", Icon::Terminal),
                    row(
                        Close(self.active),
                        "Close terminal",
                        "Ctrl Shift W",
                        Icon::Close,
                    ),
                    row(
                        Split(Axis::Columns),
                        label(Axis::Columns, "Split vertically"),
                        "Ctrl Shift D",
                        Icon::Columns,
                    )
                    .group(),
                    row(
                        Split(Axis::Rows),
                        label(Axis::Rows, "Split horizontally"),
                        "Ctrl Shift E",
                        Icon::Rows,
                    ),
                ];
                if split.is_some() {
                    rows.push(row(
                        Peer,
                        "Focus other pane",
                        "Ctrl Shift J",
                        Icon::Terminal,
                    ));
                }
                rows.extend([
                    row(Cycle(false), "Next tab", "Ctrl Tab", Icon::Right),
                    row(Copy, "Copy", "Ctrl Shift C", Icon::Copy).group(),
                    row(Paste, "Paste", "Ctrl Shift V", Icon::Paste),
                    row(CopyOutput, "Copy last output", "", Icon::Copy),
                    row(SelectOutput, "Select last output", "", Icon::Check),
                    row(
                        Prompt(Direction::Previous),
                        "Previous prompt",
                        "",
                        Icon::Left,
                    )
                    .group(),
                    row(Prompt(Direction::Next), "Next prompt", "", Icon::Right),
                    row(Notify, "Notify command result", "", Icon::Bell),
                    row(Show(Popup::Search), "Find", "Ctrl Shift F", Icon::Search),
                    row(
                        Show(Popup::Preferences),
                        "Preferences",
                        "",
                        Icon::Preferences,
                    )
                    .group(),
                ]);
                rows
            }
            Popup::Preferences => {
                let mut rows = vec![
                    row(Zoom(1), "Larger text", "Ctrl +", Icon::Plus),
                    row(Zoom(-1), "Smaller text", "Ctrl -", Icon::Minus),
                    row(Zoom(0), "Reset text size", "Ctrl 0", Icon::Terminal),
                    row(
                        Contrast,
                        "High contrast",
                        if self.high_contrast { "On" } else { "Off" },
                        Icon::Contrast,
                    )
                    .group(),
                    row(
                        ReduceTransparency,
                        "Reduce transparency",
                        if self.reduce_transparency {
                            "On"
                        } else {
                            "Off"
                        },
                        Icon::Contrast,
                    ),
                    row(
                        ReduceMotion,
                        "Reduce motion",
                        if self.motion.reduced { "On" } else { "Off" },
                        Icon::Motion,
                    ),
                ];
                for (field, _, label) in super::status::FIELDS {
                    let item = row(
                        Toggle(field),
                        label,
                        if self.status.enabled(field) {
                            "On"
                        } else {
                            "Off"
                        },
                        Icon::Check,
                    );
                    rows.push(if field == super::status::Field::Directory {
                        item.group()
                    } else {
                        item
                    });
                }
                rows
            }
            Popup::Confirm(target) => vec![
                row(Cancel, "Cancel", "Esc", Icon::Close),
                row(
                    Confirm(target),
                    match target {
                        Target::Pane(_) => "Close terminal",
                        Target::Pair(..) => "Close both panes",
                        Target::Window => "Close all terminals",
                    },
                    "",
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
        if matches!(name, "escape" | "f10") {
            self.execute(Command::Cancel, window, cx);
        } else if popup == Popup::Search {
            match name {
                "enter" => (),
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
            let query = self.query.clone();
            self.current().update(cx, |pane, cx| pane.search(query, cx));
            cx.notify();
        } else {
            let rows = self.rows(popup);
            let count = rows.len();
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
            .role(if popup == Popup::Search {
                Role::SearchInput
            } else {
                Role::Menu
            })
            .aria_label(match popup {
                Popup::Search => "Find in terminal",
                Popup::Preferences => "Preferences",
                Popup::Confirm(_) => "A program is running",
                Popup::Menu => "Menu",
            });
        let mut panel = self.pressure_face(base, Command::Panel, cx);
        if frosted {
            // The blurred backdrop sits under the tint layers of the mock:
            // base, accent wash, gradient, then the accent wash again.
            let panes = visible_tabs(&self.splits, self.active)
                .into_iter()
                .map(|index| self.tabs[index].pane.clone())
                .collect::<Vec<_>>();
            panel = panel.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| backdrop_blur(window, cx, bounds, &panes),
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
        if popup == Popup::Search {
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
                            "Find in terminal".to_string()
                        } else {
                            self.query.clone()
                        },
                    ))
                    .child(div().w(px(1.)).h(px(15.)).bg(rgb(0x344351))),
            );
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
            let mut list = div()
                .id("commands")
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .max_h(size.height - px(if confirm { 114. } else { 81. }));
            for (index, row) in self.rows(popup).into_iter().enumerate() {
                let selected = self.choice == index;
                let content = div()
                    .flex()
                    .w_full()
                    .items_center()
                    .gap(px(11.))
                    .px(px(10.))
                    .child(div().size(px(16.)).when(
                        !matches!(row.action, Command::Toggle(_)) || row.shortcut == "On",
                        |d| d.child(row.icon.draw(16., 0x374b5c)),
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(row.label))
                    .when(width >= px(255.), |d| {
                        d.child(div().text_size(px(12.)).child(row.shortcut))
                    });
                let button = self
                    .button(Command::MenuItem(index), row.label, content, cx)
                    .role(Role::MenuItem)
                    .w_full()
                    .h(px(34.))
                    .tab_stop(false)
                    .when(!matches!(row.shortcut, "On" | "Off"), |d| {
                        d.aria_keyshortcuts(row.shortcut)
                    })
                    .when(matches!(row.shortcut, "On" | "Off"), |d| {
                        d.aria_label(format!("{} {}", row.label, row.shortcut))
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
    use super::{Bounds, GUTTER, HEADER, STATUS, divider_line, point, px, sheet_bounds, size};

    #[test]
    fn sheet_spans_between_gutters_below_the_strip() {
        let sheet = sheet_bounds(size(px(800.), px(600.)));
        assert_eq!(sheet.origin, point(px(GUTTER), px(HEADER)));
        assert_eq!(sheet.size.width, px(800. - 2. * GUTTER));
        assert_eq!(sheet.size.height, px(600. - HEADER - STATUS));
    }

    #[test]
    fn divider_line_centres_in_the_split_gap() {
        let left = Bounds::new(point(px(100.), px(50.)), size(px(200.), px(300.)));
        let right = Bounds::new(point(px(308.), px(50.)), size(px(200.), px(300.)));
        let line = divider_line(left, right).unwrap();
        assert_eq!(line.origin.x, px(303.5));
        assert_eq!(line.size.width, px(1.));
        assert_eq!((line.origin.y, line.size.height), (px(50.), px(300.)));

        let top = Bounds::new(point(px(100.), px(50.)), size(px(400.), px(200.)));
        let bottom = Bounds::new(point(px(100.), px(258.)), size(px(400.), px(200.)));
        let line = divider_line(top, bottom).unwrap();
        assert_eq!(line.origin.y, px(253.5));
        assert_eq!(line.size.height, px(1.));
        assert_eq!((line.origin.x, line.size.width), (px(100.), px(400.)));

        assert_eq!(divider_line(left, left), None);
    }
}
