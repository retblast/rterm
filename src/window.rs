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
    if let Err(error) = open_workspace(spec, settings, directory_fallback, true, cx) {
        eprintln!("Could not open terminal window: {error}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}

/// Opens an empty window for a live group transfer.
///
/// The caller inserts the transferred group before the first frame. This
/// avoids starting a placeholder shell in the destination window.
pub(crate) fn open_empty_with_settings(
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<ui::Workspace>)> {
    open_workspace(spec, settings, directory_fallback, false, cx).ok()
}

fn open_workspace(
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    start_tab: bool,
    cx: &mut App,
) -> Result<(AnyWindowHandle, Entity<ui::Workspace>), String> {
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
    let (window, workspace) = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("rterm");
        // Every window watches the settings file on its own worker.
        let handle = SettingsHandle::start_default().map(Arc::new);
        cx.new(|cx| {
            if start_tab {
                ui::workspace_with_settings(spec, directory_fallback, settings, handle, window, cx)
            } else {
                ui::empty_workspace_with_settings(
                    spec,
                    directory_fallback,
                    settings,
                    handle,
                    window,
                    cx,
                )
            }
        })
    })
    .map_err(|error| error.to_string())?;
    ui::register_workspace(&workspace, window, cx);
    Ok((window, workspace))
}
