//! Only chrome reads this provider. The VT owns its independent colour palette.
mod appearance;

use gpui::{App, Global};

pub(crate) const BLUE: u32 = 0x3584e4;

/// Build the Meniscus token set for the current preferences. Shared by the
/// terminal window and the preferences window.
pub(crate) fn meniscus_tokens(
    accent: u32,
    reduce_motion: bool,
    high_contrast: bool,
    reduce_transparency: bool,
    compositor_blur: meniscus_core::theme::BlurCapability,
) -> meniscus_core::theme::Tokens {
    meniscus_tokens_with_flags(
        accent,
        appearance::AppearanceFlags {
            reduced_motion: reduce_motion,
            high_contrast,
            reduced_transparency: reduce_transparency,
            power_saver: false,
            always_show_scrollbars: false,
        },
        compositor_blur,
    )
}

/// Build the Meniscus token set including `power_saver` and
/// `always_show_scrollbars` from `org.meniscus.Appearance1`.
pub(crate) fn meniscus_tokens_with_flags(
    accent: u32,
    flags: appearance::AppearanceFlags,
    compositor_blur: meniscus_core::theme::BlurCapability,
) -> meniscus_core::theme::Tokens {
    let color = meniscus_core::theme::Color::from_rgb(
        ((accent >> 16) & 0xff) as u8,
        ((accent >> 8) & 0xff) as u8,
        (accent & 0xff) as u8,
    );
    let prefs = meniscus_core::theme::Preferences {
        accent: Some(color),
        reduced_motion: flags.reduced_motion,
        high_contrast: flags.high_contrast,
        reduced_transparency: flags.reduced_transparency,
        power_saver: flags.power_saver,
        always_show_scrollbars: flags.always_show_scrollbars,
        compositor_blur,
        ..Default::default()
    };
    meniscus_core::theme::Tokens::new(meniscus_core::theme::Meniscus::default(), prefs)
}

/// Map a boolean blur report to the Meniscus capability enum.
pub(crate) fn blur_capability(supported: bool) -> meniscus_core::theme::BlurCapability {
    if supported {
        meniscus_core::theme::BlurCapability::Supported
    } else {
        meniscus_core::theme::BlurCapability::Unsupported
    }
}

pub(crate) struct Theme {
    pub accent: u32,
    pub blur: bool,
    pub flags: appearance::AppearanceFlags,
}
impl Global for Theme {}

/// GPUI global wrapper for the shared blur capability report.
/// `meniscus_client::BlurEffects` has no GPUI dependency, so it cannot
/// implement `gpui::Global` itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Effects(meniscus_client::BlurEffects);
impl Global for Effects {}

impl Default for Effects {
    fn default() -> Self {
        Self(meniscus_client::BlurEffects::None)
    }
}

pub fn install(cx: &mut App) {
    cx.set_global(Effects::default());
    cx.set_global(Theme {
        accent: BLUE,
        blur: false,
        flags: appearance::AppearanceFlags::default(),
    });
    match meniscus_client::blur_monitor::BlurMonitor::spawn() {
        Ok(monitor) => {
            let effects = monitor.receiver().clone();
            cx.spawn(async move |cx| {
                while let Ok(effect) = effects.recv().await {
                    cx.update(|cx| {
                        if *cx.global::<Effects>() != Effects(effect) {
                            cx.set_global(Effects(effect));
                            cx.global_mut::<Theme>().blur =
                                effect != meniscus_client::BlurEffects::None;
                            cx.refresh_windows();
                        }
                    });
                }
            })
            .detach();
        }
        Err(error) => {
            log::warn!("failed to spawn blur monitor: {error}");
        }
    }
    // The shared appearance client owns accent precedence: an accepted
    // org.meniscus.Appearance1 snapshot accent wins, and the file watcher
    // below stays warm as the standalone fallback while no snapshot accent
    // applies.
    let (tx, rx) = async_channel::bounded(1);
    let fallback_rx = match meniscus_client::accent_watch::AccentWatcher::spawn(BLUE) {
        Ok(watcher) => watcher.receiver().clone(),
        Err(error) => {
            log::warn!("failed to spawn accent watcher: {error}");
            let (dummy_tx, dummy_rx) = async_channel::bounded(1);
            let _ = dummy_tx.force_send(BLUE);
            drop(dummy_tx);
            dummy_rx
        }
    };
    appearance::start(fallback_rx, tx);
    cx.spawn(async move |cx| {
        while let Ok((accent, flags)) = rx.recv().await {
            cx.update(|cx| {
                let theme = cx.global_mut::<Theme>();
                if theme.accent != accent || theme.flags != flags {
                    theme.accent = accent;
                    theme.flags = flags;
                    cx.refresh_windows();
                }
            })
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chrome_requires_blur_and_respects_accessibility_preferences() {
        for supported in [
            meniscus_core::theme::BlurCapability::Supported,
            meniscus_core::theme::BlurCapability::Unsupported,
        ] {
            for high_contrast in [false, true] {
                for reduced in [false, true] {
                    let tokens = meniscus_tokens(BLUE, false, high_contrast, reduced, supported);
                    assert_eq!(
                        tokens.uses_solid_fallbacks(),
                        !supported.is_supported() || high_contrast || reduced
                    );
                }
            }
        }
    }
}
