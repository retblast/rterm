//! Notebook geometry and Meniscus-backed terminal tabs.
//!
//! The shared folder owns the strip, sheet outline, shadow and scrolling.
//! The workspace supplies pane content and preserves group identity on drag.
use super::{
    Command, Popup, Workspace,
    controls::Icon,
    tree::{Axis, PaneId, TabId},
};
use gpui::{prelude::*, *};
use meniscus_core::theme::Tokens;
use meniscus_ui::theme::tab::{
    GridSplitModel, GroupedTabEntry, GroupedTabPane, GroupedTabStrip, TabStyle, TabWheelMode,
    grouped_tabs_folder,
};

pub(super) const GUTTER: f32 = 5.;
pub(super) const HEADER: f32 = 40.;
pub(super) const STATUS: f32 = 40.;
/// Corner radius of the sheet.
pub(super) const SHEET_RADIUS: f32 = 10.;

/// Map the split button state to an axis.
///
/// A plain click matches the unrotated split icon and splits
/// side by side. Alt rotates the icon and splits stacked.
fn split_axis_for_alt(alt: bool) -> Axis {
    if alt { Axis::Rows } else { Axis::Columns }
}

/// Use the active frame's palette once the terminal has published a snapshot.
fn terminal_style(tokens: &Tokens, palette: Option<(u32, u32)>) -> TabStyle {
    let color = |rgb: u32| {
        let [_, red, green, blue] = rgb.to_be_bytes();
        meniscus_core::theme::Color::from_rgb(red, green, blue)
    };
    let (terminal, terminal_text) = palette
        .map(|(background, foreground)| (color(background), color(foreground)))
        .unwrap_or((tokens.colors.terminal, tokens.colors.terminal_text));
    let inactive = tokens.colors.terminal;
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
        let palette = self
            .current()
            .read(cx)
            .frame()
            .map(|frame| (frame.theme_background, frame.theme_foreground));
        let style = terminal_style(tokens, palette);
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
                            leading: None,
                            status: None,
                            accessory: None,
                            middle_click_close: true,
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
        let reveal_weak = weak.clone();
        let reorder_weak = weak.clone();
        let new_weak = weak.clone();
        let split_weak = weak.clone();
        let menu_weak = weak.clone();
        let new_tab_focus = self.toolbar.clone();
        let menu_open = self.popup.is_some();
        GroupedTabStrip::new("tabs", "Sessions", entries, style)
            .active(active, active_pane)
            .with_reveal(reveal)
            .with_reveal_change(move |_window, cx| {
                let _ = reveal_weak.update(cx, |_, cx| cx.notify());
            })
            .with_reorder(move |dragged, target, _window, cx| {
                let _ = reorder_weak.update(cx, |view, cx| {
                    let from = view.tab_id_from_string(dragged);
                    let to = view.tab_id_from_string(target);
                    if let (Some(from), Some(to)) = (from, to)
                        && from != to
                    {
                        view.reorder_group(from, to);
                        cx.notify();
                    }
                });
            })
            .with_wheel_mode(TabWheelMode::Viewport)
            .with_new_tab(move |window, cx| {
                let _ = new_weak.update(cx, |view, cx| view.execute(Command::New, window, cx));
            })
            .with_new_tab_focus(new_tab_focus)
            .with_split(move |alt, window, cx| {
                let axis = split_axis_for_alt(alt);
                let _ = split_weak.update(cx, |view, cx| {
                    view.execute(Command::Split(axis), window, cx)
                });
            })
            .with_split_model(GridSplitModel::Custom)
            .with_split_icon(Icon::Columns.name())
            .with_menu(move |window, cx| {
                let _ = menu_weak.update(cx, |view, cx| {
                    view.execute(Command::Show(Popup::Menu), window, cx)
                });
            })
            .with_menu_open(menu_open)
    }

    fn new_terminal_button(&self, tokens: &Tokens, cx: &Context<Self>) -> Div {
        let ink = meniscus_ui::materials::bar_inks(tokens).0;
        // F6 enters this group. The button carries the toolbar focus handle.
        div()
            .ml(px(10.))
            .mb(px(1.))
            .tab_group()
            .child(self.icon_button_with_focus(
                Command::New,
                "New terminal",
                Icon::Plus.draw(16., ink),
                tokens,
                &self.toolbar,
                cx,
            ))
    }

    fn tab_id_from_string(&self, id: &str) -> Option<TabId> {
        let value = id.parse::<u64>().ok()?;
        self.groups
            .iter()
            .map(|group| group.id)
            .find(|group| group.value() == value)
    }

    pub(super) fn notebook(
        &mut self,
        window: &Window,
        tokens: &Tokens,
        cx: &mut Context<Self>,
    ) -> Div {
        let host = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full()
            .pt(px(GUTTER));
        if self.groups.is_empty() {
            return host.child(self.new_terminal_button(tokens, cx));
        }
        self.grouped_reveal
            .update(window, tokens.preferences().reduced_motion, true);
        let strip = self.grouped_strip(tokens, cx);
        let sheet = self.sheet(&strip.style, cx);
        let folder = grouped_tabs_folder(
            strip,
            sheet,
            |_, window, _| window.start_window_move(),
            tokens,
            window,
            cx,
        );
        host.child(folder)
    }
}

#[cfg(test)]
mod tests {
    use crate::ui::tree::{PaneId, TabId};

    #[test]
    fn terminal_sheet_follows_the_active_palette() {
        use meniscus_core::theme::Color;

        let tokens = crate::theme::meniscus_tokens(
            0x3584e4,
            false,
            false,
            false,
            meniscus_core::theme::BlurCapability::Supported,
        );
        let initial = super::terminal_style(&tokens, None);
        assert_eq!(initial.selected_face, tokens.colors.terminal);

        let style = super::terminal_style(&tokens, Some((0xfaf3e1, 0x123456)));
        assert_eq!(style.selected_face, Color::from_rgb(0xfa, 0xf3, 0xe1));
        assert_eq!(style.selected_ink, Color::from_rgb(0x12, 0x34, 0x56));
        assert_eq!(style.panel_edge, style.selected_face);
        assert_eq!(style.selected_edge, style.selected_face);
        assert_eq!(style.panel_radius, super::SHEET_RADIUS);
    }

    #[test]
    fn split_button_maps_plain_click_to_vertical_and_alt_to_horizontal() {
        use crate::ui::tree::Axis;

        assert_eq!(super::split_axis_for_alt(false), Axis::Columns);
        assert_eq!(super::split_axis_for_alt(true), Axis::Rows);
    }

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
