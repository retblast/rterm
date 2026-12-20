//! Resolve generic families before GPUI starts. Cosmic Text expects concrete names.
use crate::settings::FontSettings;
use gpui::{Font, FontFallbacks, FontFeatures};
use std::{collections::BTreeMap, process::Command, sync::OnceLock};

#[derive(Debug)]
pub struct Fonts {
    pub ui: String,
    pub grid: String,
    /// The OpenType features for the terminal font.
    pub grid_features: Vec<(String, u32)>,
    /// The extra families for the terminal font.
    pub grid_fallbacks: Vec<String>,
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

/// The OpenType features for the terminal font.
///
/// Ligatures stay off unless the user asks for them. A terminal grid
/// keeps one character in one cell, so a font that merges characters
/// needs a wider glyph for the merge. The user features win over the
/// ligature setting.
pub fn grid_features(ligatures: bool, extra: &BTreeMap<String, u32>) -> Vec<(String, u32)> {
    let mut features = Vec::with_capacity(extra.len() + 4);
    // Contextual alternates and standard ligatures merge characters.
    for (tag, value) in [("calt", ligatures), ("liga", ligatures)] {
        features.push((tag.to_owned(), u32::from(value)));
    }
    if !ligatures {
        // Discretionary and historical ligatures are rare and never
        // wanted in a grid.
        features.push(("dlig".to_owned(), 0));
        features.push(("hlig".to_owned(), 0));
    }
    for (tag, value) in extra {
        match features.iter_mut().find(|(name, _)| name == tag) {
            Some(entry) => entry.1 = *value,
            None => features.push((tag.clone(), *value)),
        }
    }
    features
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
        grid_features: grid_features(settings.ligatures, &settings.features),
        grid_fallbacks: settings
            .fallbacks
            .iter()
            .map(|alias| resolve(alias.as_str()))
            .collect(),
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
            grid_features: grid_features(false, &BTreeMap::new()),
            grid_fallbacks: Vec::new(),
        })
    })
}

/// Builds the terminal font for a resolved family.
///
/// The features and the fallback families come from the settings. A
/// profile that names another family keeps the same features.
pub fn grid_font(family: String) -> Font {
    let fonts = configured();
    let mut font = gpui::font(family);
    font.features = FontFeatures::new(
        fonts
            .grid_features
            .iter()
            .filter_map(|(tag, value)| Some((tag.parse().ok()?, *value))),
    );
    if !fonts.grid_fallbacks.is_empty() {
        font.fallbacks = Some(FontFallbacks::from_fonts(fonts.grid_fallbacks.clone()));
    }
    font
}

/// Returns true when the process resolved its fonts during startup.
///
/// A caller on the UI thread can use this to avoid another Fontconfig
/// lookup. The pane resolver performs that lookup on its worker.
pub fn is_configured() -> bool {
    FONTS.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feature(features: &[(String, u32)], tag: &str) -> Option<u32> {
        features
            .iter()
            .find(|(name, _)| name == tag)
            .map(|(_, value)| *value)
    }

    #[test]
    fn ligatures_stay_off_by_default() {
        let features = grid_features(false, &BTreeMap::new());
        assert_eq!(feature(&features, "calt"), Some(0));
        assert_eq!(feature(&features, "liga"), Some(0));
        assert_eq!(feature(&features, "dlig"), Some(0));
        assert_eq!(feature(&features, "hlig"), Some(0));
    }

    #[test]
    fn ligatures_can_be_turned_on() {
        let features = grid_features(true, &BTreeMap::new());
        assert_eq!(feature(&features, "calt"), Some(1));
        assert_eq!(feature(&features, "liga"), Some(1));
    }

    #[test]
    fn the_user_features_win_over_the_ligature_setting() {
        let mut extra = BTreeMap::new();
        extra.insert("liga".to_owned(), 0);
        extra.insert("kern".to_owned(), 1);
        let features = grid_features(true, &extra);
        assert_eq!(feature(&features, "liga"), Some(0));
        assert_eq!(feature(&features, "calt"), Some(1));
        assert_eq!(feature(&features, "kern"), Some(1));
    }
}
