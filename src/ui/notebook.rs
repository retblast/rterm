//! Notebook geometry belongs to the sheet, independent of its contents.
//! The active face overlaps the sheet by a device pixel so the rasterizer
//! cannot expose the window through their shared baseline.
use super::{
    Axis, Command, Popup, Workspace,
    controls::Icon,
    tree::{PaneId, TabId},
};
use gpui::{prelude::*, *};
use std::time::{Duration, Instant};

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

struct TabDragPreview;

impl Render for TabDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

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

    /// The sheet's drop shadow painted below the tab strip and sheet. The
    /// active tab fuses with the sheet above this shadow, so the shadow must
    /// not darken the tab faces.
    pub fn sheet_shadow(self, viewport: Size<Pixels>) -> Div {
        div()
            .absolute()
            .left(px(GUTTER))
            .top(px(HEADER))
            .w(viewport.width - px(2. * GUTTER))
            .h(viewport.height - px(HEADER + STATUS))
            .rounded(px(SHEET_RADIUS))
            .rounded_tl(px(0.))
            .shadow(vec![
                BoxShadow::new(px(0.), px(3.), rgba(0x15233438).into()).blur_radius(px(9.)),
            ])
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
                    .overflow_hidden()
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
    pub hovered: Option<TabId>,
    pub hovered_pane: Option<PaneId>,
    group: Option<TabId>,
    amount: f32,
    last: Option<Instant>,
    pub hover_started: Option<Instant>,
}

impl Reveal {
    fn update(&mut self, window: &Window, reduced: bool, enabled: bool) {
        let target = self.hovered.filter(|_| enabled && window.modifiers().alt);
        if target.is_some() && self.group != target {
            self.amount = 0.;
            self.group = target;
            self.last = None;
        }
        if target.is_some() {
            if self.hover_started.is_none() {
                self.hover_started = Some(Instant::now());
            }
        } else {
            self.hover_started = None;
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

    fn width(&self, group: TabId) -> f32 {
        if self.group != Some(group) {
            return 0.;
        }
        EXTENSION * self.amount * self.amount * (3. - 2. * self.amount)
    }
}

/// Constant-speed ping-pong scroll offset for an overflowing title.
/// Pauses briefly at each end; driven by elapsed time since Alt+hover
/// became active. Returns a negative px offset (0 == title start).
fn scroll_offset(elapsed: f32, overflow: f32) -> f32 {
    if overflow <= 0. {
        return 0.;
    }
    let speed = 40.;
    let pause = 0.6;
    let move_t = overflow / speed;
    let cycle = 2.0 * (move_t + pause);
    let t = elapsed % cycle;
    if t < move_t {
        -overflow * (t / move_t)
    } else if t < move_t + pause {
        -overflow
    } else if t < 2.0 * move_t + pause {
        let back = (t - move_t - pause) / move_t;
        -overflow * (1.0 - back)
    } else {
        0.
    }
}

#[cfg(test)]
mod scroll_offset_tests {
    use super::scroll_offset;

    #[test]
    fn offset_at_boundaries() {
        let distance = 100.;
        let move_t = distance / 40.; // speed 40 px/s
        let pause = 0.6;
        assert_eq!(scroll_offset(0., distance), 0.);
        assert_eq!(scroll_offset(move_t * 0.5, distance), -distance / 2.0);
        assert_eq!(scroll_offset(move_t, distance), -distance);
        assert_eq!(scroll_offset(move_t + pause, distance), -distance);
        assert_eq!(scroll_offset(2.0 * move_t + pause, distance), 0.);
    }

    #[test]
    fn offset_zero_when_text_fits() {
        assert_eq!(scroll_offset(1.0, 0.), 0.);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Group {
    id: TabId,
    panes: Vec<PaneId>,
    focused: PaneId,
}

impl Group {
    fn units(&self) -> usize {
        self.panes.len()
    }

    fn contains(&self, pane: PaneId) -> bool {
        self.panes.contains(&pane)
    }
}

pub(super) fn groups(workspace: &Workspace) -> Vec<Group> {
    workspace
        .groups
        .iter()
        .map(|group| Group {
            id: group.id,
            panes: group.tree.leaves(),
            focused: group.focused,
        })
        .collect()
}

pub(super) fn cycle(groups: &[Group], active: PaneId, reverse: bool) -> PaneId {
    let current = groups
        .iter()
        .position(|group| group.contains(active))
        .expect("active pane belongs to a group");
    let count = groups.len();
    let next = &groups[(current + if reverse { count - 1 } else { 1 }) % count];
    if next.contains(next.focused) {
        next.focused
    } else {
        next.panes.first().copied().expect("non-empty group")
    }
}

impl Layout {
    fn grouped(viewport: f32, groups: &[Group], active: usize) -> Self {
        let total: usize = groups.iter().map(|group| group.units()).sum();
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
    fn pane_label_w(&self, width: f32) -> f32 {
        // Meniscus tab_item spends 24 px on horizontal padding and up to 2 px
        // on the selected border. The close control and optional terminal icon
        // take the rest before the title can use the space.
        let close = if width < 65. { 20. } else { 24. };
        let icon = if width >= 87. { 21. } else { 0. };
        (width - 26. - close - icon).max(0.)
    }

    fn tab_width(
        &self,
        groups: &[Group],
        layout: &Layout,
        i: usize,
        width: f32,
        window: &Window,
    ) -> f32 {
        let group = &groups[i];
        let close_alloc = if group.panes.len() > 1 {
            self.reveal.width(group.id)
        } else {
            0.
        };
        width * group.units() as f32
            + close_alloc
            + self.title_extra(groups, layout, i, width, window)
    }

    fn title_extra(
        &self,
        groups: &[Group],
        layout: &Layout,
        i: usize,
        width: f32,
        window: &Window,
    ) -> f32 {
        let extra = self.reveal.width(groups[i].id);
        let ratio = if EXTENSION > 0. {
            extra / EXTENSION
        } else {
            0.
        };
        let arrows = if layout.arrows { 64. } else { 0. };
        let tabs_room =
            f32::from(window.viewport_size().width) - 2. * GUTTER - 116. - EXTENSION - arrows;
        let used: f32 = groups[layout.start..layout.start + layout.count]
            .iter()
            .map(|g| {
                let close = if g.panes.len() > 1 {
                    self.reveal.width(g.id)
                } else {
                    0.
                };
                width * g.units() as f32 + close
            })
            .sum::<f32>()
            + GAP * (layout.count - 1) as f32;
        let headroom = (tabs_room - used).max(0.);
        (120. * ratio).min(headroom)
    }

    fn pane_buttons(
        &self,
        pane: PaneId,
        ordinal: usize,
        width: f32,
        color: u32,
        flags: (bool, Option<&Window>),
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let (grouped, scroll_window) = flags;
        let id = pane;
        let tab = self.tab(id);
        let pane = tab.pane.read(cx);
        let active = id == self.active;
        let title = format!("{} {}", tab.display_title(pane), ordinal);
        let label_w = self.pane_label_w(width);
        let (scroll, overflow) = if let Some(window) = scroll_window {
            let mut font = gpui::font(crate::fonts::configured().ui.clone());
            if active {
                font.weight = FontWeight::SEMIBOLD;
            }
            let run = TextRun {
                len: title.len(),
                font,
                color: rgb(0xffffffff).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line =
                window
                    .text_system()
                    .shape_line(title.to_owned().into(), px(13.), &[run], None);
            let text_w = f32::from(line.width);
            let overflow = text_w - label_w;
            if overflow > 0. {
                window.request_animation_frame();
            }
            (true, overflow)
        } else {
            (false, 0.)
        };
        let elapsed = self
            .reveal
            .hover_started
            .map(|start| Instant::now().duration_since(start).as_secs_f32())
            .unwrap_or(0.);
        let offset = scroll_offset(elapsed, overflow.max(0.));
        let long = width >= 65. && overflow > 0.;
        let label_inner = if scroll && long {
            div().flex_1().min_w_0().overflow_hidden().child(
                div()
                    .flex_none()
                    .whitespace_nowrap()
                    .ml(px(offset))
                    .child(title.clone()),
            )
        } else {
            div().flex_1().min_w_0().truncate().child(if width < 65. {
                ordinal.to_string()
            } else {
                title.clone()
            })
        };
        let label = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(5.))
            .when(width >= 87., |d| d.child(Icon::Terminal.draw(16., color)))
            .when(active, |d| d.font_weight(FontWeight::SEMIBOLD))
            .child(label_inner);
        let close = meniscus_ui::controls::block_panel_press(
            div()
                .id(format!("pane-tab-close-{}", id.value()))
                .role(Role::Button)
                .aria_label(format!("Close {title}"))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(if width < 65. { 20. } else { 24. }))
                .h(px(24.))
                .rounded(px(8.))
                .hover(|d| d.bg(rgba(0xffffff73)))
                .focusable()
                .tab_index(0)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |view, _, window, cx| {
                    cx.stop_propagation();
                    view.execute(Command::Close(id), window, cx);
                }))
                .child(Icon::Close.draw(13., color)),
        );
        // The notebook paints its own terminal tab faces, including the dark
        // selected face and concave feet. Keep the shared tab item's press,
        // focus and accessibility, but let that face show through instead of
        // painting the light Meniscus paper over it. The close control uses
        // the shared block_panel_press guard below.
        let mut tokens = self.meniscus_tokens(cx);
        let high_contrast = tokens.preferences().high_contrast;
        let edge = tokens.fallbacks.edge;
        tokens.paper.background = meniscus_core::theme::Color::new(0, 0, 0, 0);
        tokens.paper.border = Some(if high_contrast {
            edge
        } else {
            meniscus_core::theme::Color::new(0, 0, 0, 0)
        });
        tokens.accent_ink = meniscus_core::theme::Color::from_rgb(
            ((color >> 16) & 0xff) as u8,
            ((color >> 8) & 0xff) as u8,
            (color & 0xff) as u8,
        );
        let close = meniscus_ui::controls::focus_ring(close, tokens.radii.button, &tokens);
        let content = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(2.))
            .child(label)
            .child(close);
        let press = tab.tab_press.clone();
        let tab_item = meniscus_ui::theme::tab::tab_item(
            format!("pane-tab-item-{}", id.value()),
            title.clone(),
            content,
            active,
            press,
            cx.listener(move |view, _, window, cx| {
                view.execute(Command::Select(id), window, cx);
            }),
            None,
            String::new(),
            &tokens,
        );
        div()
            .id(("pane-tab", id.value()))
            .flex()
            .flex_none()
            .w(px(width))
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(move |view, hover, _, cx| {
                if *hover && view.reveal.hovered_pane != Some(id) {
                    view.reveal.hovered_pane = Some(id);
                    cx.notify();
                }
            }))
            .when(grouped && active, |d| {
                d.rounded(px(8.)).bg(rgba(0xffffff19))
            })
            .child(tab_item)
    }

    pub(super) fn strip(&mut self, window: &Window, cx: &Context<Self>) -> Div {
        self.reveal
            .update(window, self.settings.reduce_motion, self.popup.is_none());
        if self.groups.is_empty() {
            return div()
                .flex()
                .flex_none()
                .items_end()
                .relative()
                .h(px(HEADER))
                .child(div().ml(px(10.)).mb(px(1.)).child(self.tool_focus(
                    Command::New,
                    "New terminal",
                    Icon::Plus,
                    &self.toolbar,
                    cx,
                )));
        }
        let groups = groups(self);
        let active = groups
            .iter()
            .position(|group| group.contains(self.active))
            .expect("active pane belongs to a group");
        let layout = Layout::grouped(window.viewport_size().width.into(), &groups, active);
        let width = layout.width;
        let strip = Strip {
            visible: layout.start..layout.start + layout.count,
            width,
            active,
            peer: None,
            accent: cx.global::<super::Theme>().accent,
        };
        let tabs = NotebookSurface::Terminal.sized_tabs(
            "tabs",
            "Sessions",
            &strip,
            |i| self.tab_width(&groups, &layout, i, width, window),
            |i, color| {
                let group = groups[i].clone();
                let extra = self.reveal.width(group.id);
                let target = group.id;
                let expanded = self.reveal.hovered == Some(group.id)
                    && window.modifiers().alt
                    && self.popup.is_none();
                let tab_w = self.tab_width(&groups, &layout, i, width, window);
                let units = group.panes.len() as f32;
                let close_alloc = if group.panes.len() > 1 { extra } else { 0. };
                let seps = group.panes.len().saturating_sub(1) as f32 * 3.;
                let title_extra = self.title_extra(&groups, &layout, i, width, window);
                let per_pane = (tab_w - close_alloc - title_extra - seps) / units;
                let mut content = div()
                    .id(("split-tab", group.id.value()))
                    .flex()
                    .size_full()
                    .items_center()
                    .on_drag(group.id, |_, _, _, cx| cx.new(|_| TabDragPreview))
                    .on_drop(cx.listener(move |view, dragged: &TabId, _, cx| {
                        view.reorder_group(*dragged, target);
                        cx.notify();
                    }))
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(move |view, hover, _, cx| {
                        if *hover {
                            if view.reveal.hovered != Some(group.id) {
                                view.reveal.hover_started = Some(Instant::now());
                            }
                            view.reveal.hovered = Some(group.id);
                        } else if view.reveal.hovered == Some(group.id) {
                            view.reveal.hovered = None;
                            view.reveal.hover_started = None;
                            view.reveal.hovered_pane = None;
                        }
                        cx.notify();
                    }));
                for (index, pane) in group.panes.iter().copied().enumerate() {
                    if index > 0 {
                        content =
                            content.child(div().flex_none().mx(px(1.)).w(px(1.)).h(px(16.)).bg(
                                if i == active {
                                    rgba(0xffffff40)
                                } else {
                                    rgba(0x22303b40)
                                },
                            ));
                    }
                    let pane_expanded = expanded && self.reveal.hovered_pane == Some(pane);
                    content = content.child(self.pane_buttons(
                        pane,
                        index + 1,
                        if pane_expanded {
                            per_pane + title_extra
                        } else {
                            per_pane
                        },
                        color,
                        (
                            group.panes.len() > 1,
                            if pane_expanded && !self.settings.reduce_motion {
                                Some(window)
                            } else {
                                None
                            },
                        ),
                        cx,
                    ));
                }
                if extra > 0. && group.panes.len() > 1 {
                    let button = self.button(
                        Command::CloseGroup(group.id),
                        "Close all panes in this group",
                        Icon::Close.draw(16., color),
                        cx,
                    );
                    content = content.child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_end()
                            .w(px(extra))
                            .h_full()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .rounded(px(8.))
                                    .bg(if i == active {
                                        rgba(0xffffff22)
                                    } else {
                                        rgba(0xffffff99)
                                    })
                                    .child(button),
                            ),
                    );
                }
                content.into_any_element()
            },
        );
        let mut strip = div()
            .flex()
            .flex_none()
            .items_end()
            .relative()
            .h(px(HEADER))
            .child(tabs)
            .child(div().ml(px(10.)).mb(px(1.)).child(self.tool_focus(
                Command::New,
                "New terminal",
                Icon::Plus,
                &self.toolbar,
                cx,
            )));
        if layout.arrows {
            for (backward, name, icon) in [
                (true, "Previous tab", Icon::Left),
                (false, "Next tab", Icon::Right),
            ] {
                strip = strip.child(div().ml(px(2.)).mb(px(1.)).child(self.tool(
                    Command::Cycle(backward),
                    name,
                    icon,
                    cx,
                )));
            }
        }
        let effective = self.split_effective_axis(window.modifiers().alt);
        self.note_split_axis(effective);
        let label = if effective == Axis::Columns {
            "Split vertically"
        } else {
            "Split horizontally"
        };
        let angle_from = self.split_icon_from;
        let angle_to = self.split_icon_to;
        let icon = svg()
            .data(Icon::Columns.bytes())
            .size(px(16.))
            .flex_none()
            .text_color(rgb(0x344351));
        let icon = if self.settings.reduce_motion {
            icon.with_transformation(Transformation::rotate(radians(angle_to)))
                .into_any_element()
        } else {
            icon.with_animation(
                ("split-toggle-icon", self.split_icon_nonce),
                Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                move |icon, t| {
                    let angle = angle_from + (angle_to - angle_from) * t;
                    icon.with_transformation(Transformation::rotate(radians(angle)))
                },
            )
            .into_any_element()
        };
        strip
            .child(div().flex_1().min_w_0().h_full().on_mouse_down(
                MouseButton::Left,
                |_, window, _| {
                    window.start_window_move();
                },
            ))
            .child(
                div()
                    .id("split-tool")
                    .flex_none()
                    .mb(px(5.))
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(|view, hover, _, cx| {
                        if view.split_hovered != *hover {
                            view.split_hovered = *hover;
                            cx.notify();
                        }
                    }))
                    .child(self.button(Command::SplitToggle, label, icon, cx)),
            )
            .child(div().ml(px(5.)).mb(px(5.)).child(self.tool(
                Command::Show(Popup::Menu),
                "Menu",
                Icon::Menu,
                cx,
            )))
    }
}

#[cfg(test)]
mod tests {
    use super::{Bounds, FOOT, GUTTER, HEADER, Layout, TAB, face, offset, point, px, size, snap};
    use crate::ui::tree::{PaneId, TabId};

    #[test]
    fn grouped_tabs_remain_whole_and_restore_focus() {
        let first = PaneId::next();
        let second = PaneId::next();
        let third = PaneId::next();
        let fourth = PaneId::next();
        let groups = vec![
            super::Group {
                id: TabId::next(),
                panes: vec![first],
                focused: first,
            },
            super::Group {
                id: TabId::next(),
                panes: vec![second, fourth],
                focused: fourth,
            },
            super::Group {
                id: TabId::next(),
                panes: vec![third],
                focused: third,
            },
        ];
        assert_eq!(super::cycle(&groups, first, false), fourth);
        assert_eq!(super::cycle(&groups, fourth, false), third);
        assert_eq!(super::cycle(&groups, third, true), fourth);
        for viewport in [238., 320., 420., 610., 1360.] {
            for active in 0..groups.len() {
                let layout = Layout::grouped(viewport, &groups, active);
                let range = layout.start..layout.start + layout.count;
                assert!(range.contains(&active));
                let units = groups[range]
                    .iter()
                    .map(|group| group.units())
                    .sum::<usize>();
                let tabs_width =
                    units as f32 * layout.width + (layout.count - 1) as f32 * super::GAP;
                let tools = if layout.arrows { 64. } else { 0. };
                assert!(layout.width >= 40.);
                assert!(
                    tabs_width + 2. * GUTTER + 116. + tools + super::EXTENSION <= viewport + 0.01
                );
            }
        }
    }

    #[test]
    fn one_group_occupies_one_fused_active_tab() {
        let panes = vec![PaneId::next(), PaneId::next(), PaneId::next()];
        let focused = panes[1];
        let groups = vec![super::Group {
            id: TabId::next(),
            panes: panes.clone(),
            focused,
        }];
        let layout = Layout::grouped(610., &groups, 0);
        assert_eq!(layout.count, 1);
        assert_eq!(layout.start, 0);
        assert_eq!(groups[0].units(), 3);
        assert_eq!(layout.width, 116.);
        assert!(layout.width * groups[0].units() as f32 <= 610. - 2. * GUTTER - 116.);
    }

    #[test]
    fn active_tab_fits_the_strip_after_resize() {
        for width in [238., 260., 370., 610., 1360.] {
            for total in 1..32 {
                for active in 0..total {
                    let layout = Layout::new(width, total, active);
                    assert!((layout.start..layout.start + layout.count).contains(&active));
                    assert_eq!(offset(layout.start, layout.start, layout.width), 0.);
                    let tools = if layout.arrows { 64. } else { 0. };
                    assert!(
                        offset(active, layout.start, layout.width) + layout.width + tools + 116.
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
                assert!(face(bounds, index != 0, scale).build().is_ok());
                if index == 0 {
                    assert!((snap(bounds.left().into(), scale) - snap(GUTTER, scale)).abs() < 0.01);
                }
                assert!(
                    snap(bounds.bottom().into(), scale) + 1. / scale
                        >= snap(HEADER, scale) + 0.99 / scale
                );
                assert!(
                    snap(bounds.right().into(), scale) + FOOT
                        > snap(bounds.right().into(), scale) + FOOT - 0.01
                );
            }
        }
    }
}
