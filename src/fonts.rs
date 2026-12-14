//! Resolve generic families before GPUI starts. Cosmic Text expects concrete names.
use crate::settings::FontSettings;
use std::{process::Command, sync::OnceLock};

#[derive(Debug)]
pub struct Fonts {
    pub ui: String,
    pub grid: String,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();
static FALLBACK: OnceLock<Fonts> = OnceLock::new();

fn family(alias: &str) -> Option<String> {
    // A bare hyphen starts the point size in Fontconfig pattern syntax.
    let pattern = format!(":family={alias}");
    let output = Command::new(option_env!("RTERM_FC_MATCH").unwrap_or("fc-match"))
        .args(["--format=%{family[0]}", "--", &pattern])
        .output()
        .ok()?;
    let name = String::from_utf8(output.stdout).ok()?;
    (output.status.success() && !name.is_empty()).then_some(name)
}

/// Resolves one Fontconfig alias to a concrete family name.
///
/// An alias that Fontconfig cannot resolve stays literal, so the
/// caller still gets a usable font request.
pub fn resolve(alias: &str) -> String {
    family(alias).unwrap_or_else(|| alias.to_owned())
}

/// Installs the process-wide fonts from effective settings.
///
/// Environment overrides are already part of `settings`. The first
/// call wins; later calls are ignored because Cosmic Text keeps the
/// resolved names for the process lifetime.
pub fn configure(settings: &FontSettings) {
    let _ = FONTS.set(Fonts {
        ui: resolve(&settings.ui),
        grid: resolve(&settings.grid),
    });
}

pub fn configured() -> &'static Fonts {
    FONTS.get().unwrap_or_else(|| {
        FALLBACK.get_or_init(|| Fonts {
            ui: std::env::var("RTERM_UI_FONT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "system-ui".into()),
            grid: std::env::var("RTERM_FONT")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "monospace".into()),
        })
    })
}

/// Returns true when the process resolved its fonts during startup.
///
/// A caller on the UI thread can use this to avoid another Fontconfig
/// lookup. The pane resolver performs that lookup on its worker.
pub fn is_configured() -> bool {
    FONTS.get().is_some()
}
