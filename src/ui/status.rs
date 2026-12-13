//! The footer reports only the focused pane. Never read procfs during layout.
use crate::pane::Pane;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Field {
    Directory,
    Grid,
    Process,
    Memory,
    Pid,
}

use Field::*;

pub(super) const FIELDS: [(Field, &str, &str); 5] = [
    (Directory, "directory", "Show directory"),
    (Grid, "grid", "Grid dimensions"),
    (Process, "process", "Foreground process"),
    (Memory, "memory", "Process memory"),
    (Pid, "pid", "Process ID"),
];

pub(super) struct Status([bool; 5]);

impl Status {
    pub fn new() -> Self {
        Self::parse(
            &std::env::var("RTERM_STATUS")
                .unwrap_or_else(|_| "directory,grid,process,memory".into()),
        )
    }
    fn parse(value: &str) -> Self {
        Self(FIELDS.map(|(_, key, _)| value.split(',').any(|item| item.trim() == key)))
    }
    pub fn toggle(&mut self, field: Field) {
        self.0[field as usize] ^= true;
    }
    pub fn enabled(&self, field: Field) -> bool {
        self.0[field as usize]
    }
    pub fn labels(&self, pane: &Pane, width: f32) -> (String, String) {
        let Some(frame) = pane.frame() else {
            return (pane.status(), String::new());
        };
        if let Some(error) = &frame.error {
            return (error.clone(), String::new());
        }
        let path = if self.enabled(Directory) {
            pane.cwd().display().to_string()
        } else {
            String::new()
        };
        let mut info = Vec::new();
        if let Some(proc) = &frame.foreground {
            if self.enabled(Process) && width >= 510. {
                info.push(proc.name.clone());
            }
            if self.enabled(Pid) && width >= 610. {
                info.push(format!("PID {}", proc.pid));
            }
            if self.enabled(Memory)
                && width >= 375.
                && let Some(rss) = proc.rss_kib
            {
                info.push(format!("{:.1} MiB RSS", rss as f64 / 1024.));
            }
        }
        if self.enabled(Grid)
            && let Some(row) = frame.lines.first()
        {
            info.push(format!("{} × {}", row.len(), frame.lines.len()));
        }
        (path, info.join("  ·  "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_overrides_are_independent() {
        let mut config = Status::parse("directory, pid,grid,bad");
        config.toggle(Memory);
        config.toggle(Grid);
        assert!(config.enabled(Directory) && config.enabled(Pid) && config.enabled(Memory));
        assert!(!config.enabled(Grid) && !config.enabled(Process));
    }
}
