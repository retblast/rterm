//! The footer reports only the focused pane. Never read procfs during layout.
use super::{Workspace, controls::Icon, notebook::STATUS};
use crate::core::{CommandStatus, Snapshot, duration_text};
use gpui::{prelude::*, *};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Directory,
    Grid,
    Process,
    Memory,
    Pid,
    Exit,
}

use Field::*;

pub(super) const FIELDS: [(Field, &str, &str); 6] = [
    (Directory, "directory", "Show directory"),
    (Grid, "grid", "Grid dimensions"),
    (Process, "process", "Foreground process"),
    (Memory, "memory", "Process memory"),
    (Pid, "pid", "Process ID"),
    (Exit, "exit", "Show command exit status"),
];

pub(super) struct Status([bool; 6]);

impl Status {
    /// Builds the status fields from the stored names.
    ///
    /// Unknown names are ignored. The order of the stored names does
    /// not change the display order.
    pub fn from_fields(fields: &[String]) -> Self {
        Self(FIELDS.map(|(_, key, _)| fields.iter().any(|item| item.trim() == key)))
    }
    /// Returns the enabled field names in display order.
    #[cfg(test)]
    pub fn fields(&self) -> Vec<String> {
        FIELDS
            .iter()
            .filter(|(field, _, _)| self.enabled(*field))
            .map(|(_, key, _)| (*key).to_owned())
            .collect()
    }
    #[cfg(test)]
    fn parse(value: &str) -> Self {
        Self(FIELDS.map(|(_, key, _)| value.split(',').any(|item| item.trim() == key)))
    }
    #[cfg(test)]
    pub fn toggle(&mut self, field: Field) {
        self.0[field as usize] ^= true;
    }
    pub fn enabled(&self, field: Field) -> bool {
        self.0[field as usize]
    }
    fn trailing(&self, frame: &Snapshot, width: f32) -> Vec<(Field, String)> {
        let mut info = Vec::new();
        if self.enabled(Grid)
            && let Some(row) = frame.lines.first()
        {
            info.push((Grid, format!("{} × {}", row.len(), frame.lines.len())));
        }
        if self.enabled(Exit) && width >= 375. {
            let command = frame.command;
            let text = match command.status {
                CommandStatus::Running => Some("Running".to_string()),
                CommandStatus::Success => Some(format!("Exit {}", command.exit_code.unwrap_or(0))),
                CommandStatus::Failure => Some(format!("Exit {}", command.exit_code.unwrap_or(1))),
                CommandStatus::Interrupted => Some("Interrupted".to_string()),
                CommandStatus::Unknown | CommandStatus::Exited => None,
            };
            if let Some(mut text) = text {
                if command.status != CommandStatus::Running
                    && let Some(duration) = command.duration
                {
                    text.push_str(" · ");
                    text.push_str(&duration_text(duration));
                }
                info.push((Exit, text));
            }
        }
        if let Some(proc) = &frame.foreground {
            if self.enabled(Process) && width >= 510. {
                info.push((Process, proc.name.clone()));
            }
            if self.enabled(Pid) && width >= 610. {
                info.push((Pid, format!("PID {}", proc.pid)));
            }
            if self.enabled(Memory)
                && width >= 375.
                && let Some(rss) = proc.rss_kib
            {
                info.push((Memory, format!("{:.1} MiB", rss as f64 / 1024.)));
            }
        }
        info
    }
}

impl Workspace {
    pub(super) fn footer(&self, width: f32, cx: &Context<Self>) -> Div {
        if self.tabs.is_empty() {
            return div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(STATUS))
                .px(px(6.))
                .text_size(px(12.))
                .text_color(rgb(if self.high_contrast {
                    0x101820
                } else {
                    0x344351
                }))
                .child("No terminal");
        }
        let pane = self.current().read(cx);
        let frame = pane.frame().filter(|frame| frame.error.is_none());
        let context = pane.context_label();
        let git = pane.git_branch();
        let path = if frame.is_none() {
            pane.status()
        } else if self.status.enabled(Directory) && pane.target_is_local() {
            pane.cwd().display().to_string()
        } else {
            String::new()
        };
        let ink = if self.high_contrast {
            0x101820
        } else {
            0x344351
        };
        let local = pane.target_is_local();
        let mut footer = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(STATUS))
            .px(px(6.))
            .gap(px(19.))
            .text_size(px(12.))
            .font_features(FontFeatures::new([(
                gpui::FontFeatureTag::expect_valid(*b"tnum"),
                1,
            )]))
            .text_color(rgb(ink))
            .child(
                div()
                    .id("target-context")
                    .aria_label(format!("Terminal context: {context}"))
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .gap(px(5.))
                    .max_w(px(200.))
                    .child(if local {
                        Icon::Home.draw(13., ink)
                    } else {
                        Icon::Server.draw(13., ink)
                    })
                    .child(div().truncate().min_w_0().child(context.clone())),
            )
            .when_some(git, |child, branch| {
                let detached = branch.detached;
                let label = if detached {
                    format!("Detached HEAD {}", branch.name)
                } else {
                    format!("Git branch {}", branch.name)
                };
                let colour = if detached { 0x9a5b00 } else { ink };
                child.child(
                    div()
                        .id("git-branch")
                        .aria_label(label)
                        .focusable()
                        .tab_stop(true)
                        .role(Role::Button)
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.toggle_branches(cx);
                            view.focus_grid(window, cx);
                        }))
                        .flex()
                        .flex_row()
                        .flex_none()
                        .items_center()
                        .gap(px(5.))
                        .max_w(px(160.))
                        .text_color(rgb(colour))
                        .child(Icon::Branch.draw(13., colour))
                        .child(div().truncate().min_w_0().child(branch.name)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_start()
                    .id("directory-path")
                    .when(
                        frame.is_some() && !path.is_empty() && pane.target_is_local(),
                        |d| {
                            let directory = pane.cwd();
                            d.focusable()
                                .tab_stop(true)
                                .role(Role::Button)
                                .aria_label(format!("Open {path} in the file manager"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let directory = directory.clone();
                                    cx.background_executor()
                                        .spawn(async move {
                                            let safe = directory.is_absolute()
                                                && std::fs::metadata(&directory)
                                                    .map(|m| m.is_dir())
                                                    .unwrap_or(false);
                                            if !safe {
                                                return;
                                            }
                                            if let Ok(mut child) =
                                                std::process::Command::new("xdg-open")
                                                    .arg(&directory)
                                                    .stdin(std::process::Stdio::null())
                                                    .stdout(std::process::Stdio::null())
                                                    .stderr(std::process::Stdio::null())
                                                    .spawn()
                                            {
                                                let _ = child.wait();
                                            }
                                        })
                                        .detach();
                                }))
                        },
                    )
                    .child(path),
            )
            .when(width > 740. && self.peer().is_some(), |d| {
                d.child(format!("Pane {}", self.pane_ordinal(self.active)))
            })
            .when(pane.exited(), |d| d.child("Exited"));
        if let Some(code) = self
            .tabs
            .iter()
            .find(|tab| tab.pane_id == self.active)
            .and_then(|tab| tab.sticky_failure)
        {
            let active_id = self.active;
            let label = format!("Error, exit code {code}");
            footer = footer.child(
                div()
                    .id("command-exit-error-button")
                    .focusable()
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .child(label.clone())
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.focus_grid(window, cx);
                        let _response = window.prompt(PromptLevel::Info, &label, None, &["OK"], cx);
                        if let Some(tab) = view.tabs.iter_mut().find(|tab| tab.pane_id == active_id)
                        {
                            tab.sticky_failure = None;
                        }
                        cx.notify();
                    })),
            );
        }
        if let Some(frame) = frame {
            for (field, text) in self.status.trailing(frame, width) {
                footer = if field == Memory {
                    footer.child(
                        div()
                            .id("foreground-memory")
                            .focusable()
                            .tab_stop(true)
                            .role(Role::Button)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.toggle_memory_panel(cx);
                                view.focus_grid(window, cx);
                            }))
                            .aria_label(format!("Foreground process resident memory, {text}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(7.))
                            .child(Icon::Memory.draw(16., ink))
                            .child(text),
                    )
                } else if field == Exit {
                    let label = match frame.command.status {
                        CommandStatus::Failure => {
                            format!(
                                "Command failed, exit code {}",
                                frame.command.exit_code.unwrap_or(1)
                            )
                        }
                        CommandStatus::Interrupted => "Command interrupted".into(),
                        CommandStatus::Running => "Command running".into(),
                        _ => text.clone(),
                    };
                    footer.child(
                        div()
                            .id("command-exit")
                            .aria_label(label)
                            .flex_none()
                            .child(text),
                    )
                } else {
                    footer.child(div().flex_none().child(text))
                };
            }
        }
        footer
    }
}

#[cfg(test)]
mod tests {
    use super::{Field::*, Snapshot, Status};
    use crate::core::{CommandState, CommandStatus};
    #[test]
    fn memory_follows_the_grid_and_process_until_hidden() {
        let config = Status::parse("memory,grid,pid,process");
        let row = std::sync::Arc::new(vec![crate::core::Cell::default(); 80]);
        let frame = Snapshot {
            lines: vec![row; 24],
            foreground: Some(crate::core::Process {
                pid: 42,
                name: "bash".into(),
                rss_kib: Some(2560),
            }),
            ..Default::default()
        };
        assert_eq!(
            config.trailing(&frame, 800.),
            [
                (Grid, "80 × 24".into()),
                (Process, "bash".into()),
                (Pid, "PID 42".into()),
                (Memory, "2.5 MiB".into()),
            ]
        );
        assert_eq!(config.trailing(&frame, 320.), [(Grid, "80 × 24".into())]);
    }
    #[test]
    fn exit_field_reports_the_focused_pane_command() {
        let config = Status::parse("exit");
        let shown = |status, exit_code| {
            let frame = Snapshot {
                command: CommandState {
                    status,
                    exit_code,
                    ..Default::default()
                },
                ..Default::default()
            };
            config.trailing(&frame, 800.)
        };
        assert_eq!(
            shown(CommandStatus::Failure, Some(101)),
            [(Exit, "Exit 101".into())]
        );
        assert_eq!(
            shown(CommandStatus::Success, Some(0)),
            [(Exit, "Exit 0".into())]
        );
        assert_eq!(
            shown(CommandStatus::Running, None),
            [(Exit, "Running".into())]
        );
        assert_eq!(
            shown(CommandStatus::Interrupted, Some(130)),
            [(Exit, "Interrupted".into())]
        );
        assert!(shown(CommandStatus::Unknown, None).is_empty());
        assert!(shown(CommandStatus::Exited, Some(1)).is_empty());
    }

    #[test]
    fn exit_field_appends_the_duration() {
        let config = Status::parse("exit");
        let frame = Snapshot {
            command: CommandState {
                status: CommandStatus::Success,
                exit_code: Some(0),
                duration: Some(std::time::Duration::from_millis(1234)),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            config.trailing(&frame, 800.),
            [(Exit, "Exit 0 · 1.2s".into())]
        );
    }

    #[test]
    fn status_overrides_are_independent() {
        let mut config = Status::parse("directory, pid,grid,bad");
        config.toggle(Memory);
        config.toggle(Grid);
        assert!(config.enabled(Directory) && config.enabled(Pid) && config.enabled(Memory));
        assert!(!config.enabled(Grid) && !config.enabled(Process));
    }

    #[test]
    fn the_stored_names_round_trip() {
        let fields = vec!["grid".to_owned(), "memory".to_owned()];
        let config = Status::from_fields(&fields);
        assert!(config.enabled(Grid) && config.enabled(Memory));
        assert!(!config.enabled(Directory));
        // The display order comes from the field table.
        assert_eq!(
            config.fields(),
            vec!["grid".to_owned(), "memory".to_owned()]
        );
    }
}
