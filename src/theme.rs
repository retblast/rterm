//! Only chrome reads this provider. The VT owns its independent colour palette.
mod appearance;

use gpui::{App, Global};
use notify::{Event, RecursiveMode, Watcher};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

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
    let color = meniscus_core::theme::Color::from_rgb(
        ((accent >> 16) & 0xff) as u8,
        ((accent >> 8) & 0xff) as u8,
        (accent & 0xff) as u8,
    );
    let prefs = meniscus_core::theme::Preferences {
        accent: Some(color),
        reduced_motion: reduce_motion,
        high_contrast,
        reduced_transparency: reduce_transparency,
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

fn directory() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|p| p.join("rshell"))
}

fn optional(path: PathBuf) -> Result<Option<String>, ()> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(()),
    }
}

fn colour(value: Option<&str>) -> Result<Option<u32>, ()> {
    value
        .map(|hex| {
            let digits = hex
                .strip_prefix('#')
                .filter(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or(())?;
            u32::from_str_radix(digits, 16).map_err(|_| ())
        })
        .transpose()
}

fn resolve(dir: &Path, wallpaper: Option<u32>) -> Result<u32, ()> {
    if let Some(s) = optional(dir.join("shell.json"))? {
        let root: serde_json::Value = serde_json::from_str(&s).map_err(|_| ())?;
        let root = root.as_object().ok_or(())?;
        if let Some(a) = root.get("appearance") {
            let a = a.as_object().ok_or(())?;
            let enabled = a
                .get("wallpaper_accent")
                .map(|v| v.as_bool().ok_or(()))
                .transpose()?
                .unwrap_or(false);
            if let Some(rgb) = wallpaper.filter(|_| enabled) {
                return Ok(rgb);
            }
            if let Some(v) = a.get("accent").filter(|v| !v.is_null()) {
                return colour(Some(v.as_str().ok_or(())?))?.ok_or(());
            }
        }
    }
    if let Some(s) = optional(dir.join("tokens.toml"))? {
        let root = toml::from_str::<toml::Table>(&s).map_err(|_| ())?;
        if let Some(colors) = root.get("colors") {
            let colors = colors.as_table().ok_or(())?;
            if let Some(v) = colors.get("accent") {
                return colour(Some(v.as_str().ok_or(())?))?.ok_or(());
            }
        }
    }
    Ok(BLUE)
}

// Rebuild the watches before each read so a replaced directory gets a new inode watch.
fn subscribe(dir: &Path, wake: mpsc::SyncSender<()>) -> notify::Result<notify::RecommendedWatcher> {
    let paths = [dir.join("tokens.toml"), dir.join("shell.json")];
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if event.map_or(true, |e| {
            !e.kind.is_access()
                && (e.paths.is_empty()
                    || e.paths
                        .iter()
                        .any(|p| paths.iter().any(|file| file.starts_with(p))))
        }) {
            let _ = wake.try_send(());
        }
    })?;
    for parent in dir.ancestors().filter(|p| p.is_dir()).take(3) {
        watcher.watch(parent, RecursiveMode::NonRecursive)?;
    }
    Ok(watcher)
}

fn watch(dir: PathBuf, tx: async_channel::Sender<u32>) {
    let (wake, rx) = mpsc::sync_channel(1);
    let mut last = None;
    let mut watcher = subscribe(&dir, wake.clone());
    loop {
        if let Ok(accent) = resolve(&dir, None)
            && last != Some(accent)
        {
            if tx.send_blocking(accent).is_err() {
                return;
            }
            last = Some(accent);
        }
        let interval = if watcher.is_ok() {
            Duration::from_secs(60)
        } else {
            Duration::from_secs(2)
        };
        if rx.recv_timeout(interval).is_ok() {
            thread::sleep(Duration::from_millis(100));
            let _ = rx.try_recv();
        }
        if tx.is_closed() {
            return;
        }
        watcher = subscribe(&dir, wake.clone());
    }
}

pub fn install(cx: &mut App) {
    cx.set_global(crate::blur::Effects::None);
    cx.set_global(Theme {
        accent: BLUE,
        blur: false,
        flags: appearance::AppearanceFlags::default(),
    });
    let (changes, effects) = async_channel::bounded(1);
    thread::spawn(move || crate::blur::monitor(changes));
    cx.spawn(async move |cx| {
        while let Ok(effect) = effects.recv().await {
            cx.update(|cx| {
                if *cx.global::<crate::blur::Effects>() != effect {
                    cx.set_global(effect);
                    cx.global_mut::<Theme>().blur = effect != crate::blur::Effects::None;
                    cx.refresh_windows();
                }
            });
        }
    })
    .detach();
    // The shared appearance client owns accent precedence: an accepted
    // org.meniscus.Appearance1 snapshot accent wins, and the file watcher
    // below stays warm as the standalone fallback while no snapshot accent
    // applies.
    let (fallback_tx, fallback_rx) = async_channel::bounded(1);
    let (tx, rx) = async_channel::bounded(1);
    appearance::start(fallback_rx, tx);
    if let Some(dir) = directory() {
        thread::spawn(move || watch(dir, fallback_tx));
    }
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

    #[test]
    fn watch_replacements_and_reset() {
        let root = env::temp_dir().join(format!(
            "rterm-accent-{}-{:?}",
            std::process::id(),
            thread::current().id()
        ));
        fs::create_dir(&root).unwrap();
        let dir = root.join("rshell");
        let (tx, rx) = async_channel::bounded(8);
        let path = dir.clone();
        thread::spawn(move || watch(path, tx));
        let next = || {
            for _ in 0..200 {
                if let Ok(v) = rx.try_recv() {
                    return v;
                }
                thread::sleep(Duration::from_millis(15));
            }
            panic!("no update")
        };
        assert_eq!(next(), BLUE);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("tokens.toml"), "[colors]\naccent='#009192'").unwrap();
        assert_eq!(next(), 0x009192);
        let shell = dir.join("shell.json");
        fs::write(&shell, "{").unwrap();
        thread::sleep(Duration::from_millis(220));
        assert!(rx.is_empty());
        let tmp = dir.join("tmp");
        fs::write(
            &tmp,
            r##"{"appearance":{"accent":"#abcdef","wallpaper_accent":true}}"##,
        )
        .unwrap();
        fs::rename(tmp, shell).unwrap();
        assert_eq!(next(), 0xabcdef);
        for (event, expected) in [(Some(1), 1), (None, 0xabcdef), (Some(2), 2)] {
            assert_eq!(resolve(&dir, event), Ok(expected));
        }
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(next(), BLUE);
        fs::create_dir(&dir).unwrap();
        for i in 0..10 {
            fs::write(
                dir.join("tokens.toml"),
                format!("[colors]\naccent='#{i:06x}'"),
            )
            .unwrap();
        }
        assert_eq!(next(), 9);
        fs::remove_dir_all(root).unwrap();
    }
}
