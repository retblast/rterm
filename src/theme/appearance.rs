//! Chrome accent adapter over the shared `org.meniscus.Appearance1` client.
//!
//! rterm keeps the rshell file watcher as its standalone fallback. The
//! shared client owns the session bus, retry and backoff, signal-then-snapshot
//! ordering and generation filtering. An accepted snapshot accent overrides
//! the warm fallback. When a snapshot has no accent, the fallback applies
//! again; a provider disconnect keeps the last accepted snapshot, matching
//! the shared client contract. rterm settings remain the source for the
//! accessibility preference flags.

use std::thread;

use meniscus_client::AppearanceClient;
use meniscus_core::{appearance::AppearanceSnapshot, theme::Color};

#[derive(Clone, Copy, Debug)]
enum Input {
    Fallback(u32),
    Snapshot(AppearanceSnapshot),
}

fn rgb(color: Color) -> u32 {
    (u32::from(color.red) << 16) | (u32::from(color.green) << 8) | u32::from(color.blue)
}

/// Resolve the chrome accent from the warm file fallback and the latest
/// accepted Meniscus snapshot. The source is pure so precedence is tested
/// without a session bus.
/// Accessibility flags from the latest accepted snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AppearanceFlags {
    pub reduced_motion: bool,
    pub reduced_transparency: bool,
    pub high_contrast: bool,
    pub power_saver: bool,
    pub always_show_scrollbars: bool,
}

impl AppearanceFlags {
    fn from_snapshot(snapshot: &AppearanceSnapshot) -> Self {
        Self {
            reduced_motion: snapshot.reduced_motion,
            reduced_transparency: snapshot.reduced_transparency,
            high_contrast: snapshot.high_contrast,
            power_saver: snapshot.power_saver,
            always_show_scrollbars: snapshot.always_show_scrollbars,
        }
    }
}

#[derive(Debug)]
struct AccentSource {
    fallback: u32,
    snapshot: Option<u32>,
    published: u32,
    flags: AppearanceFlags,
    published_flags: AppearanceFlags,
}

impl AccentSource {
    fn new(initial: u32) -> Self {
        Self {
            fallback: initial,
            snapshot: None,
            published: initial,
            flags: AppearanceFlags::default(),
            published_flags: AppearanceFlags::default(),
        }
    }

    fn effective(&self) -> u32 {
        self.snapshot.unwrap_or(self.fallback)
    }

    fn publish_if_changed(&mut self) -> Option<(u32, AppearanceFlags)> {
        let effective = self.effective();
        let changed = effective != self.published || self.flags != self.published_flags;
        if !changed {
            return None;
        }
        self.published = effective;
        self.published_flags = self.flags;
        Some((effective, self.flags))
    }

    /// The flags from the latest accepted snapshot.
    #[cfg(test)]
    pub(crate) fn flags(&self) -> AppearanceFlags {
        self.flags
    }

    fn set_fallback(&mut self, accent: u32) -> Option<(u32, AppearanceFlags)> {
        self.fallback = accent;
        self.publish_if_changed()
    }

    fn set_snapshot(&mut self, snapshot: AppearanceSnapshot) -> Option<(u32, AppearanceFlags)> {
        self.flags = AppearanceFlags::from_snapshot(&snapshot);
        let accent = match snapshot.accent {
            Some(color) if color.alpha == 255 => Some(rgb(color)),
            Some(_) => self.snapshot,
            None => None,
        };
        self.snapshot = accent;
        self.publish_if_changed()
    }

    fn apply(&mut self, input: Input) -> Option<(u32, AppearanceFlags)> {
        match input {
            Input::Fallback(accent) => self.set_fallback(accent),
            Input::Snapshot(snapshot) => self.set_snapshot(snapshot),
        }
    }
}

pub(super) fn start(
    fallback_rx: async_channel::Receiver<u32>,
    publish_tx: async_channel::Sender<(u32, AppearanceFlags)>,
) {
    let (inputs_tx, inputs_rx) = async_channel::unbounded();
    let fallback_events = inputs_tx.clone();
    thread::spawn(move || {
        while let Ok(accent) = fallback_rx.recv_blocking() {
            if fallback_events
                .send_blocking(Input::Fallback(accent))
                .is_err()
            {
                break;
            }
        }
    });
    match AppearanceClient::spawn() {
        Ok(client) => {
            let snapshot_events = inputs_tx.clone();
            thread::spawn(move || {
                while let Some(snapshot) = client.recv_blocking() {
                    if snapshot_events
                        .send_blocking(Input::Snapshot(snapshot))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        Err(_) => {
            // The fallback watcher still applies without a bus subscriber.
        }
    }
    drop(inputs_tx);
    // The coordinator runs off the GPUI thread so theme installation
    // returns immediately and window creation can proceed.
    thread::spawn(move || {
        let mut source = AccentSource::new(super::BLUE);
        while let Ok(input) = inputs_rx.recv_blocking() {
            if let Some(published) = source.apply(input)
                && publish_tx.send_blocking(published).is_err()
            {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{AccentSource, AppearanceFlags, Input, rgb};
    use meniscus_core::{appearance::AppearanceSnapshot, theme::Color};

    fn snapshot(accent: Option<Color>) -> AppearanceSnapshot {
        AppearanceSnapshot {
            accent,
            ..Default::default()
        }
    }

    #[test]
    fn snapshot_accent_wins_over_a_warm_fallback() {
        let mut source = AccentSource::new(0x3584e4);
        assert_eq!(
            source.set_fallback(0x111111),
            Some((0x111111, AppearanceFlags::default()))
        );
        assert_eq!(
            source.set_snapshot(snapshot(Some(Color::from_rgb(0xaa, 0xbb, 0xcc)))),
            Some((0xaabbcc, AppearanceFlags::default()))
        );
        // A late file change stays warm while the snapshot is active.
        assert_eq!(source.set_fallback(0x333333), None);
        // An absent snapshot accent returns to the latest fallback.
        assert_eq!(
            source.set_snapshot(snapshot(None)),
            Some((0x333333, AppearanceFlags::default()))
        );
        // A non-opaque snapshot accent is ignored.
        assert_eq!(
            source.set_snapshot(snapshot(Some(Color::new(0x10, 0x20, 0x30, 0x80)))),
            None
        );
        assert_eq!(source.effective(), 0x333333);
    }

    #[test]
    fn unchanged_values_do_not_republish() {
        let mut source = AccentSource::new(0x3584e4);
        assert_eq!(source.apply(Input::Fallback(0x3584e4)), None);
        assert_eq!(
            source.apply(Input::Fallback(0x222222)),
            Some((0x222222, AppearanceFlags::default()))
        );
        assert_eq!(
            source.apply(Input::Snapshot(snapshot(Some(Color::from_rgb(
                0x22, 0x22, 0x22
            ))))),
            None
        );
        assert_eq!(source.apply(Input::Fallback(0x222222)), None);
        assert_eq!(
            source.apply(Input::Snapshot(snapshot(Some(Color::from_rgb(
                0x44, 0x55, 0x66
            ))))),
            Some((0x445566, AppearanceFlags::default()))
        );
        assert_eq!(
            source.apply(Input::Snapshot(snapshot(Some(Color::from_rgb(
                0x44, 0x55, 0x66
            ))))),
            None
        );
    }

    #[test]
    fn snapshot_flags_are_honored_and_republish_on_flag_change() {
        let mut source = AccentSource::new(0x3584e4);
        let mut snap = snapshot(Some(Color::from_rgb(0xaa, 0xbb, 0xcc)));
        snap.reduced_motion = true;
        snap.reduced_transparency = true;
        snap.high_contrast = true;
        snap.power_saver = true;
        snap.always_show_scrollbars = true;
        let all_flags = AppearanceFlags {
            reduced_motion: true,
            reduced_transparency: true,
            high_contrast: true,
            power_saver: true,
            always_show_scrollbars: true,
        };
        assert_eq!(source.set_snapshot(snap), Some((0xaabbcc, all_flags)));
        assert_eq!(source.flags(), all_flags);
        // Flag-only change republishes (same accent) so consumers wake.
        let mut snap2 = snapshot(Some(Color::from_rgb(0xaa, 0xbb, 0xcc)));
        snap2.reduced_motion = false;
        snap2.high_contrast = true;
        assert_eq!(
            source.set_snapshot(snap2),
            Some((
                0xaabbcc,
                AppearanceFlags {
                    reduced_motion: false,
                    reduced_transparency: false,
                    high_contrast: true,
                    power_saver: false,
                    always_show_scrollbars: false,
                }
            ))
        );
        assert!(!source.flags().reduced_motion);
        assert!(source.flags().high_contrast);
    }

    #[test]
    fn appearance_flags_propagate_to_meniscus_tokens() {
        let flags = AppearanceFlags {
            reduced_motion: true,
            reduced_transparency: true,
            high_contrast: true,
            power_saver: true,
            always_show_scrollbars: true,
        };
        let tokens = super::super::meniscus_tokens_with_flags(
            0x3584e4,
            flags,
            super::super::blur_capability(true),
        );
        let prefs = tokens.preferences();
        assert!(prefs.reduced_motion);
        assert!(prefs.reduced_transparency);
        assert!(prefs.high_contrast);
        assert!(prefs.power_saver);
        assert!(prefs.always_show_scrollbars);
        assert!(tokens.uses_solid_fallbacks());
    }

    #[test]
    fn hex_conversion_keeps_each_channel() {
        let color = Color::from_rgb(0x00, 0x91, 0x92);
        assert_eq!(rgb(color), 0x009192);
        assert_eq!(rgb(Color::black()), 0);
        assert_eq!(rgb(Color::white()), 0xffffff);
    }
}
