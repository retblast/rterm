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

const PATH_CHARS: usize = 48;

/// Replaces the local user home directory prefix with `~`.
fn display_path(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|home| !home.is_empty()) else {
        return path.to_owned();
    };
    if path == home {
        return "~".to_owned();
    }
    match path.strip_prefix(home) {
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

/// Middle ellipsis that keeps both ends. Works on characters, so it is
/// UTF-8 safe.
fn middle_ellipsis(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars || max_chars < 2 {
        return text.to_owned();
    }
    let keep = max_chars - 1;
    let head = keep.div_ceil(2);
    let tail = keep - head;
    let mut out: String = text.chars().take(head).collect();
    out.push('…');
    out.extend(text.chars().skip(total - tail));
    out
}

/// Shared visible hover and active highlight for interactive footer controls.
fn interactive(control: Stateful<Div>, high_contrast: bool) -> Stateful<Div> {
    let hover = if high_contrast {
        rgb(0x2a353e)
    } else {
        rgba(0xffffff1a)
    };
    let active = if high_contrast {
        rgb(0x36434d)
    } else {
        rgba(0xffffff2e)
    };
    control
        .rounded(px(4.))
        .hover(move |style| style.bg(hover))
        .active(move |style| style.bg(active))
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
        let home = std::env::var("HOME").ok();
        let shown_path = if frame.is_some() && local && !path.is_empty() {
            middle_ellipsis(&display_path(&path, home.as_deref()), PATH_CHARS)
        } else {
            path.clone()
        };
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
                    interactive(div().id("git-branch"), self.high_contrast)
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
                    .id("directory-path")
                    .when(
                        frame.is_some() && !path.is_empty() && pane.target_is_local(),
                        |d| {
                            let directory = pane.cwd();
                            interactive(d, self.high_contrast)
                                .focusable()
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
                    .child(shown_path),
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
                interactive(div().id("command-exit-error-button"), self.high_contrast)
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
                        interactive(div().id("foreground-memory"), self.high_contrast)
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
                } else if field == Pid {
                    if let Some(pid) = frame.foreground.as_ref().map(|proc| proc.pid) {
                        footer.child(
                            interactive(div().id("foreground-pid"), self.high_contrast)
                                .focusable()
                                .tab_stop(true)
                                .role(Role::Button)
                                .aria_label(format!("Copy process ID {pid}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        pid.to_string(),
                                    ));
                                    view.show_toast("PID copied", cx);
                                    view.focus_grid(window, cx);
                                }))
                                .child(text),
                        )
                    } else {
                        footer.child(div().flex_none().child(text))
                    }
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
mod footer_tests {
    use super::{display_path, middle_ellipsis};

    #[test]
    fn local_home_is_shown_as_tilde() {
        assert_eq!(display_path("/home/ana", Some("/home/ana")), "~");
        assert_eq!(
            display_path("/home/ana/project", Some("/home/ana")),
            "~/project"
        );
        assert_eq!(
            display_path("/home/anastasia/x", Some("/home/ana")),
            "/home/anastasia/x"
        );
        assert_eq!(display_path("/srv/app", Some("/home/ana")), "/srv/app");
        assert_eq!(display_path("/srv/app", None), "/srv/app");
    }

    #[test]
    fn middle_ellipsis_keeps_both_ends_and_utf8() {
        assert_eq!(middle_ellipsis("short", 12), "short");
        let long = "~/projects/very/long/path/name";
        let clipped = middle_ellipsis(long, 12);
        assert_eq!(clipped.chars().count(), 12);
        assert!(clipped.starts_with("~/proj"), "{clipped}");
        assert!(clipped.ends_with("/name"), "{clipped}");
        assert!(clipped.contains('…'), "{clipped}");
        let unicode = "~/日本語/パス/とても長い名前";
        let clipped = middle_ellipsis(unicode, 10);
        assert_eq!(clipped.chars().count(), 10);
        assert!(clipped.contains('…'), "{clipped}");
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
