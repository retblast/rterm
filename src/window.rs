use crate::{
    launch::LaunchSpec,
    settings::{Settings, SettingsHandle},
    ui,
};
use gpui_kit::{prelude::*, *};
use std::sync::Arc;

/// Opens a terminal window with the built-in startup preferences.
pub fn open(spec: LaunchSpec, cx: &mut App) {
    open_with_settings(spec, Settings::default(), false, cx);
}

/// Opens a terminal window with explicit startup preferences.
pub fn open_with_settings(
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    cx: &mut App,
) {
    let options = WindowOptions {
        app_id: Some("rterm".into()),
        titlebar: None,
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(238.), px(170.))),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(980.), px(680.)),
            cx,
        ))),
        ..Default::default()
    };
    if let Err(error) = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("rterm");
        // Every window watches the settings file on its own worker.
        let handle = SettingsHandle::start_default().map(Arc::new);
        cx.new(|cx| {
            ui::workspace_with_settings(spec, directory_fallback, settings, handle, window, cx)
        })
    }) {
        eprintln!("Could not open terminal window: {error}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}
