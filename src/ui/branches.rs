//! Branches overlay: a compact, local-only branch switcher anchored above
//! the footer. All git access goes through crate::git::local; nothing in
//! this file builds a git command, and every selection revalidates the
//! pane and cwd before it touches the repo.

use std::path::PathBuf;

use super::{PaneId, Workspace, notebook::STATUS};
use gpui::{prelude::*, *};

/// Snapshot of the branches at the moment the panel was opened. The cwd
/// is revalidated before anything touches the repo.
#[derive(Clone, Debug)]
pub(super) struct BranchPanel {
    /// Pane the panel belongs to. Hidden once the focus moves.
    pub(super) pane: PaneId,
    /// Directory the branches were discovered in.
    pub(super) cwd: PathBuf,
    /// Branches discovered at open time.
    pub(super) branches: Vec<String>,
    /// Status message shown in the panel footer.
    pub(super) message: Option<String>,
    /// True while a switch is in flight: blocks a second switch.
    pub(super) busy: bool,
}

impl Workspace {
    /// Toggles the branch overlay for the focused pane.
    ///
    /// Clicking the button again closes the panel. The overlay is local
    /// only; the branch list loads off the UI thread and each selection
    /// revalidates the same pane and cwd before it runs.
    pub(super) fn toggle_branches(&mut self, cx: &mut Context<Self>) {
        if let Some(panel) = self.branch_panel.as_ref()
            && panel.pane == self.active
        {
            if self.footer_motion.target() > 0. {
                self.footer_motion
                    .animate_to(0., self.settings.reduce_motion);
            } else {
                self.footer_motion
                    .animate_to(1., self.settings.reduce_motion);
            }
            cx.notify();
            return;
        }
        self.memory_panel = None;
        let pane = self.current();
        let (pane_id, cwd) = {
            let pane = pane.read(cx);
            if !pane.target_is_local() {
                return;
            }
            (self.active, pane.cwd())
        };
        self.branch_panel = Some(BranchPanel {
            pane: pane_id,
            cwd: cwd.clone(),
            branches: Vec::new(),
            message: Some("Reading branches…".into()),
            busy: false,
        });
        self.footer_motion
            .animate_to(1., self.settings.reduce_motion);
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { crate::git::local::branches(&cwd) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                let live = {
                    let pane = view.current();
                    let pane = pane.read(cx);
                    (pane.target_is_local(), pane.cwd())
                };
                let Some(panel) = view.branch_panel.as_mut() else {
                    return;
                };
                if panel.pane != pane_id || !live.0 || live.1 != panel.cwd {
                    return;
                }
                match result {
                    Ok(branches) => {
                        panel.branches = branches;
                        panel.message = None;
                    }
                    Err(err) => {
                        panel.message = Some(format!("Could not list branches: {err}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Compact anchored overlay above the footer, or None when hidden.
    pub(super) fn branch_panel_element(
        &self,
        progress: f32,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let panel = self.branch_panel.as_ref()?;
        if panel.pane != self.active {
            return None;
        }
        let content_opacity = if self.settings.reduce_motion {
            progress
        } else if progress >= 0.92 {
            1.
        } else {
            0.
        };
        let tokens = self.meniscus_tokens(cx);
        let mut rows = meniscus_ui::controls::reveal_focus(
            div()
                .id("branch-rows")
                .flex()
                .flex_col()
                .gap(px(2.))
                .max_h(px(172.))
                .overflow_y_scroll(),
            &self.branch_scroll,
            &tokens,
        );
        for (index, name) in panel.branches.iter().enumerate() {
            let row_name = name.clone();
            let worker_name = name.clone();
            let click_name = name.clone();
            let pane_id = panel.pane;
            let row = meniscus_ui::controls::projective_ghost(
                format!("branch-{index}"),
                &tokens,
                meniscus_ui::theme::ControlState::Resting,
            )
            .role(Role::Button)
            .aria_label(format!("Switch to {row_name}"))
            .on_click(cx.listener(move |view, _, _, cx| {
                let Some(panel) = view.branch_panel.as_ref() else {
                    return;
                };
                if panel.pane != view.active || panel.busy {
                    return;
                }
                let click_cwd = panel.cwd.clone();
                let live = {
                    let pane = view.current();
                    let pane = pane.read(cx);
                    (pane.target_is_local(), pane.cwd())
                };
                if !live.0 || live.1 != click_cwd {
                    return;
                }
                if let Some(panel) = view.branch_panel.as_mut() {
                    panel.busy = true;
                    panel.message = Some(format!("Switching to {click_name}…"));
                }
                cx.notify();
                let worker_name = worker_name.clone();
                let click_name = click_name.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { crate::git::local::select(&click_cwd, &worker_name) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |view, cx| {
                        let live = {
                            let pane = view.current();
                            let pane = pane.read(cx);
                            (pane.target_is_local(), pane.cwd())
                        };
                        let Some(panel) = view.branch_panel.as_mut() else {
                            return;
                        };
                        if panel.pane != pane_id || !live.0 || live.1 != panel.cwd {
                            return;
                        }
                        panel.busy = false;
                        panel.message = Some(match result {
                            Ok(()) => format!("Switched to {click_name}"),
                            Err(err) => format!("Could not switch to {click_name}: {err}"),
                        });
                        cx.notify();
                    });
                })
                .detach();
            }))
            .child(meniscus_ui::controls::press_content(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(row_name.clone()),
                &tokens,
            ));
            rows = rows.child(meniscus_ui::controls::projective_press(row, &tokens));
        }
        let message = panel.message.clone();
        let base = div()
            .id("branch-panel")
            .aria_label(format!("Branches in {}", panel.cwd.display()))
            .role(Role::Dialog)
            .absolute()
            .bottom(px(STATUS + 8.))
            .left(px(70.))
            .w(px(320.))
            .max_h(px(220.))
            .rounded(px(16.))
            .p(px(12.))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.))
            .text_size(px(12.))
            .text_color(rgb(0x2e3436));
        let mut content = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .opacity(content_opacity)
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(0x4d5054))
                    .child("Branches".to_owned()),
            )
            .child(rows);
        if let Some(message) = message {
            content = content.child(
                div()
                    .id("branch-panel-message")
                    .aria_label(format!("Status: {message}"))
                    .text_size(px(11.))
                    .text_color(rgb(0x4d5054))
                    .child(message),
            );
        }
        Some(self.panel_surface(base, progress, true, cx).child(content))
    }
}
