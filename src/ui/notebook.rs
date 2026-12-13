//! Notebook geometry belongs to the sheet, independent of its contents.
//! The active face overlaps the sheet by a device pixel so the rasterizer
//! cannot expose the window through their shared baseline.
use super::{Axis, Command, Popup, Split, Workspace, controls::Icon};
use gpui_kit::{prelude::*, *};
use std::time::Instant;

pub(super) const GUTTER: f32 = 5.;
pub(super) const HEADER: f32 = 40.;
pub(super) const STATUS: f32 = 40.;
/// Corner radius of the sheet. The top left corner stays square, so the
/// active tab fuses with the sheet.
pub(super) const SHEET_RADIUS: f32 = 10.;

const TAB: f32 = 32.;
const GAP: f32 = 4.;
const FOOT: f32 = 8.;
const CORNER: f32 = 10.;

struct Layout {
    start: usize,
    count: usize,
    width: f32,
    arrows: bool,
}

impl Layout {
    fn new(viewport: f32, total: usize, active: usize) -> Self {
        // Reserve the wells and the right shoulder before distributing tab widths.
        let room = viewport - GUTTER * 2. - 116.;
        let overflow = total as f32 * 100. - GAP > room;
        let arrows = overflow && room >= 146.;
        let available = room - if arrows { 64. } else { 0. };
        let count = total.min((((available + GAP) / 100.).floor() as usize).max(1));
        let start = (active + 1).saturating_sub(count);
        let width = ((available + GAP) / count as f32 - GAP).clamp(64., 116.);
        Self {
            start,
            count,
            width,
            arrows,
        }
    }
}

#[cfg(test)]
fn offset(index: usize, start: usize, width: f32) -> f32 {
    (index - start) as f32 * (width + GAP)
}

fn snap(x: f32, scale: f32) -> f32 {
    (x * scale).round() / scale
}

fn face(bounds: Bounds<Pixels>, left_foot: bool, scale: f32) -> PathBuilder {
    let x = snap(bounds.left().into(), scale);
    let right = snap(bounds.right().into(), scale);
    let y = snap(bounds.top().into(), scale);
    let base = snap(bounds.bottom().into(), scale);
    let bottom = base + 1. / scale;
    let p = |x, y| point(px(x), px(y));
    let mut path = PathBuilder::fill();
    if left_foot {
        path.move_to(p(x - FOOT, bottom));
        path.line_to(p(x - FOOT, base));
        path.arc_to(p(FOOT, FOOT), px(0.), false, false, p(x, base - FOOT));
    } else {
        path.move_to(p(x, bottom));
    }
    path.line_to(p(x, y + CORNER));
    path.arc_to(p(CORNER, CORNER), px(0.), false, true, p(x + CORNER, y));
    path.line_to(p(right - CORNER, y));
    path.arc_to(p(CORNER, CORNER), px(0.), false, true, p(right, y + CORNER));
    path.line_to(p(right, base - FOOT));
    path.arc_to(p(FOOT, FOOT), px(0.), false, false, p(right + FOOT, base));
    path.line_to(p(right + FOOT, bottom));
    path.close();
    path
}

/// Choose the surface owned by the strip. An editor with a terminal below
/// its sheet still uses the editor variant.
#[derive(Clone, Copy, Debug)]
pub enum NotebookSurface {
    Terminal,
    Editor,
}

impl NotebookSurface {
    fn fill(self) -> u32 {
        match self {
            Self::Terminal => 0x242424,
            Self::Editor => 0xfffefc,
        }
    }

    fn inactive(self) -> u32 {
        match self {
            Self::Terminal => 0xdbe3e9,
            Self::Editor => 0xeae8e2,
        }
    }

    /// Place directly below the tab strip in the same column.
    pub fn sheet(self) -> Div {
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(SHEET_RADIUS))
            .rounded_tl(px(0.))
            .bg(rgb(self.fill()))
            .shadow(vec![
                BoxShadow::new(px(0.), px(3.), rgba(0x15233438).into()).blur_radius(px(9.)),
            ])
    }

    /// Render a contiguous range of tabs. Supply separate activation and
    /// close controls in document order. The second argument is the text ink.
    pub fn tabs(
        self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        strip: Strip,
        mut content: impl FnMut(usize, u32) -> [AnyElement; 2],
    ) -> Stateful<Div> {
        self.sized_tabs(
            id,
            name,
            &strip,
            |_| strip.width,
            |i, color| {
                div()
                    .flex()
                    .items_center()
                    .size_full()
                    .children(content(i, color))
                    .into_any_element()
            },
        )
    }

    fn sized_tabs(
        self,
        id: impl Into<ElementId>,
        name: impl Into<SharedString>,
        strip: &Strip,
        width: impl Fn(usize) -> f32,
        mut content: impl FnMut(usize, u32) -> AnyElement,
    ) -> Stateful<Div> {
        let Strip {
            ref visible,
            active,
            peer,
            accent,
            ..
        } = *strip;
        let mut tabs = div()
            .id(id.into())
            .role(Role::TabList)
            .aria_label(name)
            .relative()
            .flex()
            .flex_none()
            .h(px(TAB))
            .gap(px(GAP));

        // Draw all inactive faces before the active shoulders. Keep the hit
        // targets in document order regardless of which face is on top.
        let mut x = 0.;
        let mut active_x = 0.;
        for i in visible.clone() {
            let left = x;
            x += width(i) + GAP;
            if i == active {
                active_x = left;
                continue;
            }
            tabs = tabs.child(
                div()
                    .absolute()
                    .left(px(left))
                    .top_0()
                    .w(px(width(i)))
                    .h_full()
                    .rounded_t(px(CORNER))
                    .bg(rgb(if Some(i) == peer {
                        0xfffefc
                    } else {
                        self.inactive()
                    })),
            );
        }
        if !visible.contains(&active) {
            return tabs;
        }
        let left_foot = active != visible.start;
        tabs = tabs.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    if let Ok(path) = face(bounds, left_foot, window.scale_factor()).build() {
                        window.paint_path(path, rgb(self.fill()));
                    }
                },
            )
            .absolute()
            .left(px(active_x))
            .top_0()
            .w(px(width(active)))
            .h(px(TAB)),
        );
        for i in visible.clone() {
            let color = match (self, i == active) {
                (Self::Terminal, true) => 0xfaf9f6,
                (Self::Editor, true) => super::controls::mix(0x172f42, accent, 25),
                _ => 0x344351,
            };
            tabs = tabs.child(
                div()
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .text_color(rgb(color))
                    .w(px(width(i)))
                    .h(px(TAB))
                    .px(px(3.))
                    .child(content(i, color))
                    .when(Some(i) == peer, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.))
                                .right(px(5.))
                                .rounded_full()
                                .size(px(6.))
                                .bg(rgb(accent)),
                        )
                    }),
            );
        }
        tabs
    }
}

pub struct Strip {
    pub visible: std::ops::Range<usize>,
    pub width: f32,
    pub active: usize,
    pub peer: Option<usize>,
    pub accent: u32,
}

const EXTENSION: f32 = 30.;

#[derive(Default)]
pub(super) struct Reveal {
    pub hovered: Option<usize>,
    group: Option<usize>,
    amount: f32,
    last: Option<Instant>,
}

impl Reveal {
    fn update(&mut self, window: &Window, reduced: bool, enabled: bool) {
        let target = self.hovered.filter(|_| enabled && window.modifiers().alt);
        if let Some(first) = target
            && self.group != target
        {
            self.amount = 0.;
            self.group = Some(first);
            self.last = None;
        }
        let now = Instant::now();
        let step = if reduced {
            1.
        } else {
            self.last
                .map_or(0., |t| now.duration_since(t).as_secs_f32() / 0.16)
        };
        let opening = target.is_some();
        self.amount = (self.amount + if opening { step } else { -step }).clamp(0., 1.);
        if self.amount == 0. && !opening {
            self.group = None;
        }
        if self.amount != if opening { 1. } else { 0. } {
            self.last = Some(now);
            window.request_animation_frame();
        } else {
            self.last = None;
        }
    }
    fn width(&self, first: usize) -> f32 {
        if self.group != Some(first) {
            return 0.;
        }
        EXTENSION * self.amount * self.amount * (3. - 2. * self.amount)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
    first: usize,
    second: Option<usize>,
}

impl Group {
    fn units(self) -> usize {
        1 + usize::from(self.second.is_some())
    }
    fn contains(self, pane: usize) -> bool {
        self.first == pane || self.second == Some(pane)
    }
}

// A split keeps its first pane's position even if other tabs were opened before
// its second pane. Never cut a group in half at a scrolling boundary.
fn groups(total: usize, splits: &[Split]) -> Vec<Group> {
    let mut entries: Vec<_> = (0..total)
        .map(|first| {
            Some(Group {
                first,
                second: None,
            })
        })
        .collect();
    for split in splits {
        entries[split.first] = Some(Group {
            first: split.first,
            second: Some(split.second),
        });
        entries[split.second] = None;
    }
    entries.into_iter().flatten().collect()
}

pub(super) fn cycle(total: usize, splits: &[Split], active: usize, reverse: bool) -> usize {
    let tabs = groups(total, splits);
    let current = tabs
        .iter()
        .position(|g| g.contains(active))
        .expect("active tab");
    let n = tabs.len();
    let next = tabs[(current + if reverse { n - 1 } else { 1 }) % n];
    splits
        .iter()
        .find(|s| s.first == next.first && s.second_focused)
        .map_or(next.first, |s| s.second)
}

impl Layout {
    fn grouped(viewport: f32, groups: &[Group], active: usize) -> Self {
        let total: usize = groups.iter().map(|g| g.units()).sum();
        if total == groups.len() {
            return Self::new(viewport, total, active);
        }
        // Keep room for the reveal so hovering can't change the overflow range.
        let room = viewport - 2. * GUTTER - 116. - EXTENSION;
        let arrows = groups.len() > 1 && room >= 160. && total as f32 * 100. - GAP > room;
        let available = room - if arrows { 64. } else { 0. };
        let limit = ((available + GAP) / 100.).floor() as usize;
        let mut used = groups[active].units();
        let mut start = active;
        let mut end = active + 1;
        while start > 0 && used + groups[start - 1].units() <= limit {
            start -= 1;
            used += groups[start].units();
        }
        while end < groups.len() && used + groups[end].units() <= limit {
            used += groups[end].units();
            end += 1;
        }
        let count = end - start;
        let width = ((available - GAP * (count - 1) as f32) / used as f32).min(116.);
        Self {
            start,
            count,
            width,
            arrows,
        }
    }
}

impl Workspace {
    fn pane_buttons(
        &self,
        i: usize,
        width: f32,
        color: u32,
        paired: bool,
        cx: &Context<Self>,
    ) -> Div {
        let pane = self.tabs[i].pane.read(cx);
        let active = i == self.active;
        let title = format!("{} {}", pane.title(), i + 1);
        let label = div()
            .flex()
            .size_full()
            .items_center()
            .gap(px(5.))
            .px(px(if width < 65. { 1. } else { 5. }))
            .when(width >= 87., |d| d.child(Icon::Terminal.draw(16., color)))
            .child(div().flex_1().min_w_0().truncate().child(if width < 65. {
                (i + 1).to_string()
            } else {
                title.clone()
            }));
        let tab = self
            .button(Command::Select(i), title.clone(), label, cx)
            .role(Role::Tab)
            .aria_selected(active)
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .when(active, |d| d.font_weight(FontWeight::SEMIBOLD));
        let close = self
            .button(
                Command::Close(i),
                format!("Close {title}"),
                Icon::Close.draw(13., color),
                cx,
            )
            .flex_none()
            .w(px(if width < 65. { 20. } else { 28. }))
            .h(px(28.));
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .when(paired && active, |d| d.rounded(px(8.)).bg(rgba(0xffffff19)))
            .child(self.project(Command::Select(i), tab))
            .child(self.project(Command::Close(i), close))
    }

    pub(super) fn strip(&mut self, window: &Window, cx: &Context<Self>) -> Div {
        self.reveal
            .update(window, self.motion.reduced, self.popup.is_none());
        let groups = groups(self.tabs.len(), &self.splits);
        let active = groups
            .iter()
            .position(|g| g.contains(self.active))
            .expect("active pane belongs to a tab");
        let layout = Layout::grouped(window.viewport_size().width.into(), &groups, active);
        let width = layout.width;
        let strip = Strip {
            visible: layout.start..layout.start + layout.count,
            width,
            active,
            peer: None,
            accent: cx.global::<super::Theme>().accent,
        };
        let tabs =
            NotebookSurface::Terminal.sized_tabs(
                "tabs",
                "Sessions",
                &strip,
                |i| width * groups[i].units() as f32 + self.reveal.width(groups[i].first),
                |i, color| {
                    let Group { first, second } = groups[i];
                    let left = self.pane_buttons(first, width, color, second.is_some(), cx);
                    let Some(second) = second else {
                        return left.into_any_element();
                    };
                    let extra = self.reveal.width(first);
                    let cmd = Command::ClosePair(first, second);
                    div()
                        .id(("split-tab", first))
                        .flex()
                        .size_full()
                        .items_center()
                        .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                        .on_hover(cx.listener(move |view, hover, _, cx| {
                            if *hover {
                                view.reveal.hovered = Some(first);
                            } else if view.reveal.hovered == Some(first) {
                                view.reveal.hovered = None;
                            }
                            cx.notify();
                        }))
                        .child(left)
                        .child(div().flex_none().mx(px(1.)).w(px(1.)).h(px(16.)).bg(
                            if i == active {
                                rgba(0xffffff40)
                            } else {
                                rgba(0x22303b40)
                            },
                        ))
                        .child(self.pane_buttons(second, width, color, true, cx))
                        .when(extra > 0., |d| {
                            let button = self
                                .button(cmd, "Close both panes", Icon::Close.draw(16., color), cx)
                                .size(px(28.))
                                .flex_none()
                                .bg(if i == active {
                                    rgba(0xffffff22)
                                } else {
                                    rgba(0xffffff99)
                                });
                            d.child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .justify_end()
                                    .w(px(extra))
                                    .h_full()
                                    .overflow_hidden()
                                    .child(self.project(cmd, button)),
                            )
                        })
                        .into_any_element()
                },
            );
        let mut strip =
            div()
                .flex()
                .flex_none()
                .items_end()
                .relative()
                .h(px(HEADER))
                .child(div().absolute().inset_0().on_mouse_down(
                    MouseButton::Left,
                    |_, window, _| {
                        window.start_window_move();
                    },
                ))
                .child(tabs)
                .child(
                    self.project(
                        Command::New,
                        self.tool(Command::New, "New terminal", Icon::Plus, cx)
                            .track_focus(&self.toolbar)
                            .ml(px(10.))
                            .mb(px(1.)),
                    ),
                );
        if layout.arrows {
            for (backward, name, icon) in [
                (true, "Previous tab", Icon::Left),
                (false, "Next tab", Icon::Right),
            ] {
                strip = strip.child(
                    self.project(
                        Command::Cycle(backward),
                        self.tool(Command::Cycle(backward), name, icon, cx)
                            .ml(px(2.))
                            .mb(px(1.)),
                    ),
                );
            }
        }
        let split = self.splits.iter().find(|s| s.peer(self.active).is_some());
        let axis = split.map_or(Axis::Columns, |s| s.axis);
        strip
            .child(div().flex_1().min_w_0())
            .child(
                self.project(
                    Command::Split(axis),
                    self.tool(
                        Command::Split(axis),
                        if split.is_some() {
                            "Join panes"
                        } else {
                            "Split vertically"
                        },
                        Icon::Columns,
                        cx,
                    )
                    .when(split.is_some(), |d| d.bg(rgb(0xfffefc)))
                    .mb(px(5.)),
                ),
            )
            .child(
                self.project(
                    Command::Show(Popup::Menu),
                    self.tool(Command::Show(Popup::Menu), "Menu", Icon::Menu, cx)
                        .aria_expanded(self.popup.is_some())
                        .ml(px(5.))
                        .mb(px(5.)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, FOOT, GUTTER, HEADER, Layout, TAB, face, offset, point, px, size, snap};

    #[test]
    fn paired_tabs_remain_whole_and_restore_focus() {
        let split = super::Split {
            first: 1,
            second: 4,
            axis: super::Axis::Rows,
            ratio: 0.5,
            second_focused: true,
        };
        let splits = [
            split,
            super::Split {
                first: 2,
                second: 5,
                second_focused: false,
                ..split
            },
        ];
        let tabs = super::groups(6, &splits);
        assert_eq!(
            tabs.iter().map(|g| g.first).collect::<Vec<_>>(),
            [0, 1, 2, 3]
        );
        assert_eq!(super::cycle(6, &splits, 0, false), 4);
        assert_eq!(super::cycle(6, &splits, 4, false), 2);
        assert_eq!(super::cycle(6, &splits, 2, true), 4);
        for viewport in [238., 320., 420., 610., 1360.] {
            for active in 0..tabs.len() {
                let l = Layout::grouped(viewport, &tabs, active);
                let range = l.start..l.start + l.count;
                assert!(range.contains(&active));
                let units = tabs[range].iter().map(|g| g.units()).sum::<usize>();
                let tabs_width = units as f32 * l.width + (l.count - 1) as f32 * super::GAP;
                let tools = if l.arrows { 64. } else { 0. };
                assert!(l.width >= 40.);
                assert!(
                    tabs_width + 2. * GUTTER + 116. + tools + super::EXTENSION <= viewport + 0.01
                );
            }
        }
    }

    #[test]
    fn active_tab_fits_the_strip_after_resize() {
        for width in [238., 260., 370., 610., 1360.] {
            for total in 1..32 {
                for active in 0..total {
                    let l = Layout::new(width, total, active);
                    assert!((l.start..l.start + l.count).contains(&active));
                    assert_eq!(offset(l.start, l.start, l.width), 0.);
                    let tools = if l.arrows { 64. } else { 0. };
                    assert!(
                        offset(active, l.start, l.width) + l.width + tools + 116.
                            <= width - 2. * GUTTER + 0.01
                    );
                }
            }
        }
    }

    #[test]
    fn shoulders_and_sheet_share_a_device_pixel() {
        for scale in [1., 4. / 3., 5. / 3., 2.] {
            for index in 0..3 {
                let layout = Layout::new(1360., 3, index);
                let bounds = Bounds::new(
                    point(
                        px(GUTTER + offset(index, layout.start, layout.width)),
                        px(HEADER - TAB),
                    ),
                    size(px(layout.width), px(TAB)),
                );
                let path = face(bounds, index != 0, scale).build().unwrap();
                if index == 0 {
                    assert!((f32::from(path.bounds.left()) - snap(GUTTER, scale)).abs() < 0.01);
                }
                assert!(f32::from(path.bounds.bottom()) >= snap(HEADER, scale) + 0.99 / scale);
                assert!(
                    f32::from(path.bounds.right())
                        > snap(bounds.right().into(), scale) + FOOT - 0.01
                );
            }
        }
    }
}
