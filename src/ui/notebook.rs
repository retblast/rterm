//! Notebook geometry and Meniscus-backed terminal tabs.
//!
//! The shared folder owns the strip, sheet outline, shadow and scrolling.
//! The workspace supplies pane content and preserves group identity on drag.
use super::{
    Axis, Command, Popup, Workspace,
    controls::Icon,
    tree::{PaneId, TabId},
};
use gpui::{prelude::*, *};
use meniscus_core::theme::Tokens;
use meniscus_ui::theme::tab::{
    GroupedTabEntry, GroupedTabPane, GroupedTabStrip, TabStyle, grouped_tabs_folder,
};
use std::time::Duration;

pub(super) const GUTTER: f32 = 5.;
pub(super) const HEADER: f32 = 40.;
pub(super) const STATUS: f32 = 40.;
/// Corner radius of the sheet.
pub(super) const SHEET_RADIUS: f32 = 10.;

/// Tab style for a terminal notebook. The dark terminal surface uses
/// `TabStyle` directly instead of cloning Meniscus tokens or hiding the
/// paper face.
pub(super) fn terminal_style(tokens: &Tokens) -> TabStyle {
    let terminal = tokens.colors.terminal;
    let terminal_text = tokens.colors.terminal_text;
    let inactive = meniscus_core::theme::Color::from_rgb(0x1e, 0x1e, 0x1e);
    let high_contrast = tokens.preferences().high_contrast;
    let edge = if high_contrast {
        tokens.fallbacks.edge
    } else {
        terminal
    };
    let inactive_edge = if high_contrast {
        tokens.fallbacks.edge
    } else {
        inactive
    };
    TabStyle::from_tokens(tokens)
        .with_height(HEADER - GUTTER)
        .with_selected_face(terminal)
        .with_selected_ink(terminal_text)
        .with_inactive_face(inactive)
        .with_inactive_ink(terminal_text)
        .with_selected_edge(edge)
        .with_panel_edge(edge)
        .with_inactive_edge(inactive_edge)
        .with_radii(SHEET_RADIUS, SHEET_RADIUS, 8.)
        .with_shadow((!high_contrast).then_some(tokens.meniscus().paper.shadow))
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

    /// The sheet's drop shadow painted below the tab strip and sheet. The
    /// active tab fuses with the sheet above this shadow, so the shadow must
    /// not darken the tab faces.
    pub fn sheet_shadow(self, viewport: Size<Pixels>, tokens: &Tokens) -> Div {
        let style = match self {
            Self::Terminal => terminal_style(tokens),
            Self::Editor => TabStyle::from_tokens(tokens),
        };
        let shadows: Vec<BoxShadow> = style
            .shadow
            .map(|shadow| {
                vec![
                    meniscus_ui::controls::shadow_layer(shadow.key),
                    meniscus_ui::controls::shadow_layer(shadow.contact),
                ]
            })
            .unwrap_or_default();
        div()
            .absolute()
            .left(px(GUTTER))
            .top(px(HEADER))
            .w(viewport.width - px(2. * GUTTER))
            .h(viewport.height - px(HEADER + STATUS))
            .rounded(px(SHEET_RADIUS))
            .rounded_tl(px(0.))
            .when(!shadows.is_empty(), |sheet| sheet.shadow(shadows))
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
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Group {
    id: TabId,
    panes: Vec<PaneId>,
    focused: PaneId,
}

impl Group {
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

impl Workspace {
    fn grouped_strip(&self, tokens: &Tokens, cx: &Context<Self>) -> GroupedTabStrip {
        let groups = groups(self);
        let active = groups
            .iter()
            .position(|group| group.contains(self.active))
            .expect("active pane belongs to a group");
        let active_pane = groups[active]
            .panes
            .iter()
            .position(|pane| *pane == self.active)
            .unwrap_or(0);
        let style = terminal_style(tokens);
        let weak = cx.weak_entity();
        let reveal = self.grouped_reveal.clone();
        let entries: Vec<GroupedTabEntry> = groups
            .iter()
            .map(|group| {
                let group_id = group.id;
                let panes = group
                    .panes
                    .iter()
                    .enumerate()
                    .map(|(ordinal, pane_id)| {
                        let pane_id = *pane_id;
                        let tab = self.tab(pane_id);
                        let title =
                            format!("{} {}", tab.display_title(tab.pane.read(cx)), ordinal + 1);
                        let select_weak = weak.clone();
                        let close_weak = weak.clone();
                        GroupedTabPane {
                            id: pane_id.value().to_string().into(),
                            label: title.clone().into(),
                            icon: None,
                            on_select: Box::new(move |_, window, cx| {
                                let _ = select_weak.update(cx, |view, cx| {
                                    view.execute(Command::Select(pane_id), window, cx);
                                });
                            }),
                            on_close: Some(Box::new(move |_, window, cx| {
                                let _ = close_weak.update(cx, |view, cx| {
                                    view.execute(Command::Close(pane_id), window, cx);
                                });
                            })),
                            close_label: format!("Close {title}").into(),
                        }
                    })
                    .collect();
                let close_weak = weak.clone();
                GroupedTabEntry {
                    id: group.id.value().to_string().into(),
                    panes,
                    on_close_group: Some(Box::new(move |_, window, cx| {
                        let _ = close_weak.update(cx, |view, cx| {
                            view.execute(Command::CloseGroup(group_id), window, cx);
                        });
                    })),
                    close_group_label: "Close all panes in this group".into(),
                }
            })
            .collect();
        let reveal_weak = weak;
        GroupedTabStrip::new("tabs", "Sessions", entries, style)
            .active(active, active_pane)
            .with_reveal(reveal)
            .with_reveal_change(move |_window, cx| {
                let _ = reveal_weak.update(cx, |_, cx| cx.notify());
            })
    }

    fn new_terminal_button(&self, tokens: &Tokens, cx: &Context<Self>) -> Div {
        let ink = meniscus_ui::materials::bar_inks(tokens).0;
        // F6 enters this group. The Pebble is its only tab stop.
        div()
            .ml(px(10.))
            .mb(px(1.))
            .track_focus(&self.toolbar)
            .tab_group()
            .child(self.icon_button(
                Command::New,
                "New terminal",
                Icon::Plus.draw(16., ink),
                tokens,
                cx,
            ))
    }

    fn hovered_tab(&self) -> Option<TabId> {
        let hovered = self.grouped_reveal.hovered_group()?;
        let id = hovered.parse::<u64>().ok()?;
        self.groups
            .iter()
            .map(|group| group.id)
            .find(|group| group.value() == id)
    }

    pub(super) fn notebook(
        &mut self,
        window: &Window,
        tokens: &Tokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let host = div().w_full().flex_none().pt(px(GUTTER));
        if self.groups.is_empty() {
            return host.child(self.new_terminal_button(tokens, cx));
        }
        self.grouped_reveal
            .update(window, tokens.preferences().reduced_motion, true);
        let tools = self.folder_tools(window, tokens, cx);
        let strip = self.grouped_strip(tokens, cx).with_trailing(tools);
        let folder = grouped_tabs_folder(
            strip,
            self.sheet(window, cx),
            |_, window, _| window.start_window_move(),
            tokens,
            window,
            cx,
        );
        // The folder API reports hovered group IDs, but does not forward
        // GroupedTabStrip::on_reorder. Keep drag handling independent of
        // pane widths, scroll offsets and the shared close buttons.
        host.on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, event: &MouseDownEvent, _, _| {
                if event.position.y < px(HEADER) {
                    view.pressed_group = view.hovered_tab();
                }
            }),
        )
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|view, event: &MouseUpEvent, _, cx| {
                if let Some(from) = view.pressed_group.take()
                    && event.position.y < px(HEADER)
                    && let Some(to) = view.hovered_tab()
                    && from != to
                {
                    view.reorder_group(from, to);
                    cx.notify();
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|view, _, _, _| view.pressed_group = None),
        )
        .child(folder)
    }

    fn folder_tools(&mut self, window: &Window, tokens: &Tokens, cx: &Context<Self>) -> Div {
        let effective = self.split_effective_axis(window.modifiers().alt);
        self.note_split_axis(effective);
        let label = if effective == Axis::Columns {
            "Split vertically"
        } else {
            "Split horizontally"
        };
        let angle_from = self.split_icon_from;
        let angle_to = self.split_icon_to;
        let (ink, _) = meniscus_ui::materials::bar_inks(tokens);
        let icon = Icon::Columns.draw(16., ink);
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
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .child(self.new_terminal_button(tokens, cx))
            .child(
                div()
                    .id("split-tool")
                    .flex_none()
                    .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(|view, hover, _, cx| {
                        if view.split_hovered != *hover {
                            view.split_hovered = *hover;
                            cx.notify();
                        }
                    }))
                    .child(self.icon_button(Command::SplitToggle, label, icon, tokens, cx)),
            )
            .child(self.icon_button(
                Command::Show(Popup::Menu),
                "Menu",
                Icon::Menu.draw(16., ink),
                tokens,
                cx,
            ))
    }
}

#[cfg(test)]
mod tests {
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
    }
}
