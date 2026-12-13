use super::{
    Axis, Workspace,
    controls::{Icon, frost, frost_light, frost_shadow, mix},
    notebook::GUTTER,
};
use crate::core::{Cell, Snapshot};
use crate::pane::Pane;
use gpui_kit::{prelude::*, *};
use std::sync::Arc;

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

/// Average the terminal colours behind a panel. The popup sits at the top
/// right of the grid, so the right side of the visible cells feeds the
/// frosted backdrop. Text contributes a small share, which reads as a blur
/// instead of a flat sheet. The result never contains sharp glyphs.
fn backdrop_averages(frame: Option<&Snapshot>) -> (u32, u32) {
    const PAPER: u32 = 0x242424;
    let Some(frame) = frame else {
        return (PAPER, PAPER);
    };
    let rows = frame.lines.len();
    if rows == 0 {
        return (PAPER, PAPER);
    }
    let third = (rows / 3).max(1);
    let top_end = third.min(rows);
    let bottom_end = (third * 2).min(rows);
    let top = average_rows(&frame.lines[..top_end]).unwrap_or(PAPER);
    let bottom = average_rows(&frame.lines[top_end..bottom_end]).unwrap_or(top);
    (top, bottom)
}

/// Average the right side of the given rows. Cells without text use their
/// background. Text cells blend a little of the ink into the background.
fn average_rows(rows: &[Arc<Vec<Cell>>]) -> Option<u32> {
    let mut sums = [0u64; 3];
    let mut count = 0u64;
    for row in rows {
        let cells = row.as_slice();
        if cells.is_empty() {
            continue;
        }
        // The panel covers the right side of the grid.
        let start = cells.len() * 3 / 5;
        for cell in &cells[start..] {
            let colour = if cell.text.trim().is_empty() {
                cell.bg
            } else {
                mix(cell.bg, cell.fg, 18)
            };
            sums[0] += u64::from((colour >> 16) & 255);
            sums[1] += u64::from((colour >> 8) & 255);
            sums[2] += u64::from(colour & 255);
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    Some(
        ((((sums[0] / count) as u32) & 255) << 16)
            | ((((sums[1] / count) as u32) & 255) << 8)
            | (((sums[2] / count) as u32) & 255),
    )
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
            NewWindow => crate::window::open(self.current().read(cx).cwd(), cx),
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

    /// The pane that sits under the top right of the grid. A column split puts
    /// the second pane on the right. A row split keeps the first pane on top.
    fn backdrop_pane(&self) -> &Entity<Pane> {
        if let Some(split) = self.splits.iter().find(|s| s.peer(self.active).is_some()) {
            return if split.axis == Axis::Columns {
                &self.tabs[split.second].pane
            } else {
                &self.tabs[split.first].pane
            };
        }
        &self.tabs[self.active].pane
    }

    pub(super) fn panel(&self, popup: Popup, window: &Window, cx: &Context<Self>) -> Div {
        let accent = cx.global::<super::Theme>().accent;
        let size = window.viewport_size();
        let width = (size.width - px(2. * GUTTER)).min(px(280.));
        let backdrop = if self.high_contrast || self.reduce_transparency {
            // Accessibility modes use a solid panel, so no backdrop is needed.
            (0x242424, 0x242424)
        } else {
            let pane = self.backdrop_pane().read(cx);
            backdrop_averages(pane.frame())
        };
        let base = div()
            .id("panel")
            .key_context("RtermPopup")
            .absolute()
            .top(px(super::HEADER))
            .right(px(GUTTER))
            .w(width)
            .max_h(size.height - px(super::HEADER + 6.))
            .p(px(8.))
            .rounded(px(16.))
            .shadow(frost_shadow(self.high_contrast))
            .bg(frost(
                accent,
                self.high_contrast,
                self.reduce_transparency,
                backdrop,
            ))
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
        let mut panel = self.pressure(base, Command::Panel, cx);
        if !self.high_contrast {
            panel = panel.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| frost_light(window, bounds, 16.),
                )
                .absolute()
                .inset_0(),
            );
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
    use super::{backdrop_averages, mix};
    use crate::core::{Cell, Snapshot};

    use std::sync::Arc;

    fn row(bg: u32, fg: u32, text: &str, count: usize) -> Arc<Vec<Cell>> {
        Arc::new(
            (0..count)
                .map(|_| Cell {
                    text: text.to_owned(),
                    fg,
                    bg,
                    ..Default::default()
                })
                .collect(),
        )
    }

    #[test]
    fn backdrop_average_reads_the_right_side_of_the_grid() {
        // The left side of the row carries a different colour. The average
        // must ignore it, because the panel covers the right side only.
        let mut cells: Vec<Cell> = (0..10)
            .map(|_| Cell {
                text: " ".to_owned(),
                fg: 0x00ff00,
                bg: 0x00ff00,
                ..Default::default()
            })
            .collect();
        for cell in cells.iter_mut().skip(6) {
            cell.bg = 0x202020;
            cell.fg = 0xffffff;
            cell.text = "x".to_owned();
        }
        let frame = Snapshot {
            lines: vec![Arc::new(cells)],
            ..Default::default()
        };
        let (top, bottom) = backdrop_averages(Some(&frame));
        // Text cells keep a small share of the ink.
        let expected = mix(0x202020, 0xffffff, 18);
        assert_eq!(top, expected);
        assert_eq!(bottom, expected);
    }

    #[test]
    fn backdrop_average_separates_the_top_from_the_lower_rows() {
        let frame = Snapshot {
            lines: vec![
                row(0x000000, 0x000000, " ", 10),
                row(0x000000, 0x000000, " ", 10),
                row(0x000000, 0x000000, " ", 10),
                row(0x404040, 0x404040, " ", 10),
                row(0x404040, 0x404040, " ", 10),
                row(0x404040, 0x404040, " ", 10),
            ],
            ..Default::default()
        };
        let (top, bottom) = backdrop_averages(Some(&frame));
        assert_eq!(top, 0x000000);
        // The middle third contains one dark row and one grey row.
        assert_eq!(bottom, 0x202020);
    }

    #[test]
    fn backdrop_average_falls_back_to_the_terminal_paper() {
        assert_eq!(backdrop_averages(None), (0x242424, 0x242424));
        let empty = Snapshot::default();
        assert_eq!(backdrop_averages(Some(&empty)), (0x242424, 0x242424));
    }
}
