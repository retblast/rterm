//! Notebook geometry belongs to the sheet, independent of its contents.
//! The active face overlaps the sheet by a device pixel so the rasterizer
//! cannot expose the window through their shared baseline.
use super::{Axis, Command, Popup, Workspace, controls::Icon};
use gpui_kit::{prelude::*, *};

pub(super) const GUTTER: f32 = 11.;
pub(super) const HEADER: f32 = 58.;
pub(super) const STATUS: f32 = 40.;

const TAB: f32 = 36.;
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
            .rounded(px(14.))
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
        let Strip {
            visible,
            width,
            active,
            peer,
            accent,
        } = strip;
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
        for i in visible.clone().filter(|&i| i != active) {
            tabs = tabs.child(
                div()
                    .absolute()
                    .left(px(offset(i, visible.start, width)))
                    .top_0()
                    .w(px(width))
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
            .left(px(offset(active, visible.start, width)))
            .top_0()
            .w(px(width))
            .h(px(TAB)),
        );
        for i in visible {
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
                    .w(px(width))
                    .h(px(TAB))
                    .px(px(3.))
                    .children(content(i, color))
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

impl Workspace {
    pub(super) fn strip(&self, window: &Window, cx: &Context<Self>) -> Div {
        let layout = Layout::new(
            window.viewport_size().width.into(),
            self.tabs.len(),
            self.active,
        );
        let width = layout.width;
        let strip = Strip {
            visible: layout.start..layout.start + layout.count,
            width,
            active: self.active,
            peer: self.peer(),
            accent: cx.global::<super::Theme>().accent,
        };
        let tabs = NotebookSurface::Terminal.tabs("tabs", "Sessions", strip, |i, color| {
            let pane = self.tabs[i].pane.read(cx);
            let active = i == self.active;
            let title = format!("{} {}", pane.title(), i + 1);
            let label = div()
                .flex()
                .size_full()
                .items_center()
                .gap(px(6.))
                .px(px(6.))
                .when(width >= 87., |d| d.child(Icon::Terminal.draw(16., color)))
                .child(div().flex_1().min_w_0().truncate().child(title.clone()));
            let tab = self
                .button(Command::Select(i), title.clone(), label, cx)
                .role(Role::Tab)
                .aria_selected(active)
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .when(active, |d| d.font_weight(FontWeight::SEMIBOLD));
            let close = self
                .button(
                    Command::Close(i),
                    format!("Close {title}"),
                    Icon::Close.draw(13., color),
                    cx,
                )
                .flex_none()
                .size(px(28.));
            [
                self.project(Command::Select(i), tab),
                self.project(Command::Close(i), close),
            ]
        });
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
                            .mb(px(3.)),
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
                            .mb(px(3.)),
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
                    .mb(px(14.)),
                ),
            )
            .child(
                self.project(
                    Command::Show(Popup::Menu),
                    self.tool(Command::Show(Popup::Menu), "Menu", Icon::Menu, cx)
                        .aria_expanded(self.popup.is_some())
                        .ml(px(5.))
                        .mb(px(14.)),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, FOOT, GUTTER, HEADER, Layout, TAB, face, offset, point, px, size, snap};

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
