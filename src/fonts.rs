//! Resolve generic families before GPUI starts. Cosmic Text expects concrete names.
use std::{process::Command, sync::OnceLock};

#[derive(Debug)]
pub struct Fonts {
    pub ui: String,
    pub grid: String,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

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

pub fn configured() -> &'static Fonts {
    FONTS.get_or_init(|| {
        let resolve = |key, default: &str| {
            let alias = std::env::var(key)
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| default.to_owned());
            family(&alias).unwrap_or(alias)
        };
        Fonts {
            ui: resolve("RTERM_UI_FONT", "system-ui"),
            grid: resolve("RTERM_FONT", "monospace"),
        }
    })
}
