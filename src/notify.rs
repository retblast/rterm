//! Completion notifications.
//!
//! The notification service is optional. A missing service must never
//! stop the terminal, so every failure here is ignored. Durable file
//! preferences provide the defaults. Valid environment values override
//! the matching file values.

use std::{
    env,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

// A terminal can emit arbitrary OSC markers. Bound outstanding action
// listeners before starting a thread or launching a helper.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
pub(crate) struct Slot;

impl Slot {
    pub(crate) fn acquire() -> Option<Self> {
        ACTIVE
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < 4).then_some(n + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        ACTIVE.fetch_sub(1, Ordering::Relaxed);
    }
}

use crate::core::{CommandState, CommandStatus, duration_text};

/// When a finished command raises a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Never notify.
    Off,
    /// Notify only when the pane is not focused.
    Unfocused,
    /// Notify for every finished command.
    Always,
}

/// Notification settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// When a notification is raised.
    pub policy: Policy,
    /// Only commands that ran at least this long are notified.
    pub threshold: Duration,
    /// Program that shows the notification.
    pub program: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            policy: Policy::Off,
            threshold: Duration::ZERO,
            program: "notify-send".into(),
        }
    }
}

impl Settings {
    /// Read the settings from the environment.
    ///
    /// `RTERM_NOTIFICATIONS` takes `off`, `unfocused` or `always`.
    /// `RTERM_NOTIFICATION_THRESHOLD` takes a number of seconds.
    /// `RTERM_NOTIFY_COMMAND` takes the program that shows the notice.
    pub fn from_env() -> Self {
        let mut settings = Settings::default();
        if let Ok(policy) = env::var("RTERM_NOTIFICATIONS") {
            settings.policy = match policy.trim().to_ascii_lowercase().as_str() {
                "unfocused" => Policy::Unfocused,
                "always" => Policy::Always,
                _ => Policy::Off,
            };
        }
        if let Ok(threshold) = env::var("RTERM_NOTIFICATION_THRESHOLD")
            && let Ok(seconds) = threshold.trim().parse::<f64>()
        {
            settings.threshold = Duration::try_from_secs_f64(seconds).unwrap_or_default();
        }
        if let Ok(program) = env::var("RTERM_NOTIFY_COMMAND")
            && !program.trim().is_empty()
        {
            settings.program = program.trim().to_owned();
        }
        settings
    }

    /// True when a command that took `duration` should raise a notice.
    pub fn allows(&self, focused: bool, duration: Option<Duration>) -> bool {
        match self.policy {
            Policy::Off => return false,
            Policy::Always => {}
            Policy::Unfocused if focused => return false,
            Policy::Unfocused => {}
        }
        duration.unwrap_or_default() >= self.threshold
    }

    /// Builds the notification settings from the stored preferences.
    ///
    /// Valid environment values override the policy and threshold from
    /// the settings file. The helper program keeps its environment
    /// value.
    pub fn from_preferences(preferences: &crate::settings::Settings) -> Self {
        Self::from_preferences_with_env(preferences, &|name| env::var(name).ok())
    }

    fn from_preferences_with_env(
        preferences: &crate::settings::Settings,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Self {
        let mut settings = Settings::default();
        let file_policy = match preferences.notify_policy {
            crate::settings::NotifyPolicy::Off => Policy::Off,
            crate::settings::NotifyPolicy::Unfocused => Policy::Unfocused,
            crate::settings::NotifyPolicy::Always => Policy::Always,
        };
        settings.policy = env("RTERM_NOTIFICATIONS")
            .and_then(|value| match value.trim().to_ascii_lowercase().as_str() {
                "off" => Some(Policy::Off),
                "unfocused" => Some(Policy::Unfocused),
                "always" => Some(Policy::Always),
                _ => None,
            })
            .unwrap_or(file_policy);
        settings.threshold = env("RTERM_NOTIFICATION_THRESHOLD")
            .and_then(|value| value.trim().parse::<f64>().ok())
            .and_then(|seconds| Duration::try_from_secs_f64(seconds).ok())
            .unwrap_or_else(|| Duration::from_secs(preferences.notify_threshold_seconds));
        if let Some(program) = env("RTERM_NOTIFY_COMMAND")
            && !program.trim().is_empty()
        {
            settings.program = program.trim().to_owned();
        }
        settings
    }
}

/// A notice to show. The text never carries command text or output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub summary: String,
    pub body: String,
    /// Label of the action that focuses the pane again.
    pub action: &'static str,
}

impl Notice {
    pub fn new(summary: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            body: body.into(),
            action: "Focus",
        }
    }

    /// A completion notice for a finished command. The text carries the
    /// exit code, the duration only. Command text
    /// and output never enter it. None means the command has no result yet.
    pub fn for_command(command: &CommandState) -> Option<Self> {
        let summary = match command.status {
            CommandStatus::Success => "Command finished",
            CommandStatus::Failure => "Command failed",
            CommandStatus::Interrupted => "Command interrupted",
            _ => return None,
        };
        let mut body = match command.status {
            CommandStatus::Success => format!("Exit {}", command.exit_code.unwrap_or(0)),
            CommandStatus::Failure => format!("Exit {}", command.exit_code.unwrap_or(1)),
            CommandStatus::Interrupted => "Interrupted".to_string(),
            _ => String::new(),
        };
        if let Some(duration) = command.duration {
            body.push_str(" · ");
            body.push_str(&duration_text(duration));
        }

        Some(Self::new(summary, body))
    }
}

/// Show a notice and wait for the user. True when the action was
/// activated. A missing service or an unsupported option is not an error.
///
/// The argument form matches libnotify `notify-send`: a named action
/// prints its name on stdout when the user activates it.
pub fn show(settings: &Settings, notice: &Notice) -> bool {
    let output = Command::new(&settings.program)
        .arg("--app-name=rterm")
        .arg("--expire-time=15000")
        .arg(format!("--action=focus={}", notice.action))
        .arg(&notice.summary)
        .arg(&notice.body)
        .output();
    let Ok(output) = output else {
        return false;
    };
    output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "focus"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outstanding_notices_are_bounded() {
        let slots = (0..4).map(|_| Slot::acquire().unwrap()).collect::<Vec<_>>();
        assert!(Slot::acquire().is_none());
        drop(slots);
        assert!(Slot::acquire().is_some());
    }

    #[test]
    fn policy_defaults_to_off() {
        let settings = Settings::default();
        assert_eq!(settings.policy, Policy::Off);
        assert!(!settings.allows(false, Some(Duration::from_secs(10))));
    }

    #[test]
    fn the_stored_policy_and_threshold_reach_the_service() {
        let preferences = crate::settings::Settings {
            notify_policy: crate::settings::NotifyPolicy::Unfocused,
            notify_threshold_seconds: 5,
            ..Default::default()
        };
        let settings = Settings::from_preferences_with_env(&preferences, &|_| None);
        assert_eq!(settings.policy, Policy::Unfocused);
        assert_eq!(settings.threshold, Duration::from_secs(5));
        assert!(!settings.allows(true, Some(Duration::from_secs(9))));
        assert!(settings.allows(false, Some(Duration::from_secs(9))));
        assert!(!settings.allows(false, Some(Duration::from_secs(1))));
    }

    #[test]
    fn environment_notification_values_override_the_file() {
        let preferences = crate::settings::Settings {
            notify_policy: crate::settings::NotifyPolicy::Off,
            notify_threshold_seconds: 10,
            ..Default::default()
        };
        let env = |name: &str| match name {
            "RTERM_NOTIFICATIONS" => Some("always".to_owned()),
            "RTERM_NOTIFICATION_THRESHOLD" => Some("2.5".to_owned()),
            _ => None,
        };
        let settings = Settings::from_preferences_with_env(&preferences, &env);
        assert_eq!(settings.policy, Policy::Always);
        assert_eq!(settings.threshold, Duration::from_millis(2500));
    }

    #[test]
    fn an_invalid_environment_notification_value_keeps_the_file() {
        let preferences = crate::settings::Settings {
            notify_policy: crate::settings::NotifyPolicy::Unfocused,
            notify_threshold_seconds: 7,
            ..Default::default()
        };
        let env = |name: &str| match name {
            "RTERM_NOTIFICATIONS" => Some("invalid".to_owned()),
            "RTERM_NOTIFICATION_THRESHOLD" => Some("invalid".to_owned()),
            _ => None,
        };
        let settings = Settings::from_preferences_with_env(&preferences, &env);
        assert_eq!(settings.policy, Policy::Unfocused);
        assert_eq!(settings.threshold, Duration::from_secs(7));
    }

    #[test]
    fn unfocused_policy_skips_a_focused_pane() {
        let settings = Settings {
            policy: Policy::Unfocused,
            ..Settings::default()
        };
        assert!(!settings.allows(true, None));
        assert!(settings.allows(false, None));
    }

    #[test]
    fn the_threshold_filters_short_commands() {
        let settings = Settings {
            policy: Policy::Always,
            threshold: Duration::from_secs(5),
            ..Settings::default()
        };
        assert!(!settings.allows(true, Some(Duration::from_secs(1))));
        assert!(settings.allows(true, Some(Duration::from_secs(5))));
        assert!(!settings.allows(true, None));
    }

    #[test]
    fn notice_text_carries_only_the_result_and_duration() {
        let command = CommandState {
            status: CommandStatus::Failure,
            exit_code: Some(101),
            duration: Some(Duration::from_millis(1234)),
            ..Default::default()
        };
        let notice = Notice::for_command(&command).unwrap();
        assert_eq!(notice.summary, "Command failed");
        assert_eq!(notice.body, "Exit 101 · 1.2s");
        assert_eq!(notice.action, "Focus");

        let command = CommandState {
            status: CommandStatus::Interrupted,
            exit_code: Some(130),
            ..Default::default()
        };
        let notice = Notice::for_command(&command).unwrap();
        assert_eq!(notice.summary, "Command interrupted");
        assert_eq!(notice.body, "Interrupted");
    }

    #[test]
    fn unfinished_commands_raise_no_notice() {
        for status in [
            CommandStatus::Unknown,
            CommandStatus::Running,
            CommandStatus::Exited,
        ] {
            let command = CommandState {
                status,
                ..Default::default()
            };
            assert_eq!(Notice::for_command(&command), None);
        }
    }

    #[test]
    fn a_missing_service_is_not_an_error() {
        let settings = Settings {
            program: "rterm-notify-service-that-does-not-exist".into(),
            ..Settings::default()
        };
        assert!(!show(&settings, &Notice::new("Command finished", "Exit 0")));
    }

    #[test]
    fn a_dismissed_notice_does_not_focus_a_pane() {
        // A service that exits without printing the action stands for a
        // notice the user dismissed or that expired.
        let settings = Settings {
            program: "true".into(),
            ..Settings::default()
        };
        assert!(!show(&settings, &Notice::new("Command finished", "Exit 0")));
    }

    #[test]
    fn the_action_name_reaches_the_service() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rterm-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-notify");
        std::fs::write(
            &script,
            "#!/bin/sh\nfor arg in \"$@\"; do\n  if [ \"$arg\" = \"--action=focus=Focus\" ]; then echo focus; exit 0; fi\ndone\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let settings = Settings {
            program: script.to_string_lossy().into_owned(),
            ..Settings::default()
        };
        assert!(show(&settings, &Notice::new("Command finished", "Exit 0")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
