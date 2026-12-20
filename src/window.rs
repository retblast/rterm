use crate::{
    launch::{LaunchProfiles, LaunchSpec},
    layout::{LayoutService, WindowState},
    settings::{Settings, SettingsHandle},
    ui,
};
use gpui::{prelude::*, *};
use std::sync::Arc;

/// The startup data for one restored terminal window.
pub struct RestoreOptions {
    /// The saved window state.
    pub state: WindowState,
    /// The launch profiles available to the current process.
    pub profiles: LaunchProfiles,
    /// The fallback launch specification.
    pub root: LaunchSpec,
    /// The effective interface settings.
    pub settings: Settings,
    /// Whether an unavailable directory may use the fallback directory.
    pub directory_fallback: bool,
    /// The process-wide layout writer.
    pub layout_service: Option<Arc<LayoutService>>,
    /// The stable layout key for this window.
    pub layout_key: Option<u64>,
}

struct OpenOptions {
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    start_tab: bool,
    window_size: (u32, u32),
    layout_service: Option<Arc<LayoutService>>,
    layout_key: Option<u64>,
    restored: Option<(WindowState, LaunchProfiles)>,
}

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
    if let Err(error) = open_workspace(
        OpenOptions {
            spec,
            settings,
            directory_fallback,
            start_tab: true,
            window_size: (980, 680),
            layout_service: None,
            layout_key: None,
            restored: None,
        },
        cx,
    ) {
        eprintln!("Could not open terminal window: {error}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}

fn log_open_error(
    result: Result<(AnyWindowHandle, Entity<ui::Workspace>), String>,
) -> Option<(AnyWindowHandle, Entity<ui::Workspace>)> {
    match result {
        Ok(window) => Some(window),
        Err(error) => {
            eprintln!("Could not open terminal window: {error}");
            None
        }
    }
}

/// Opens a terminal window that shares the application layout writer.
pub fn open_with_settings_and_layout(
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    layout_service: Option<Arc<LayoutService>>,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<ui::Workspace>)> {
    log_open_error(open_workspace(
        OpenOptions {
            spec,
            settings,
            directory_fallback,
            start_tab: true,
            window_size: (980, 680),
            layout_service,
            layout_key: None,
            restored: None,
        },
        cx,
    ))
}

/// Opens an empty window that shares the application layout writer.
pub(crate) fn open_empty_with_settings_and_layout(
    spec: LaunchSpec,
    settings: Settings,
    directory_fallback: bool,
    layout_service: Option<Arc<LayoutService>>,
    layout_key: Option<u64>,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<ui::Workspace>)> {
    log_open_error(open_workspace(
        OpenOptions {
            spec,
            settings,
            directory_fallback,
            start_tab: false,
            window_size: (980, 680),
            layout_service,
            layout_key,
            restored: None,
        },
        cx,
    ))
}

/// Opens one window from saved layout state.
pub fn open_restored(
    options: RestoreOptions,
    cx: &mut App,
) -> Option<(AnyWindowHandle, Entity<ui::Workspace>)> {
    log_open_error(open_workspace(
        OpenOptions {
            spec: options.root,
            settings: options.settings,
            directory_fallback: options.directory_fallback,
            start_tab: false,
            window_size: (options.state.width, options.state.height),
            layout_service: options.layout_service,
            layout_key: options.layout_key,
            restored: Some((options.state, options.profiles)),
        },
        cx,
    ))
}

fn open_workspace(
    options: OpenOptions,
    cx: &mut App,
) -> Result<(AnyWindowHandle, Entity<ui::Workspace>), String> {
    let OpenOptions {
        spec,
        settings,
        directory_fallback,
        start_tab,
        window_size,
        layout_service,
        layout_key,
        restored,
    } = options;
    let layout_key = layout_key.or_else(|| {
        layout_service
            .as_ref()
            .map(|service| service.allocate_key())
    });
    let options = WindowOptions {
        app_id: Some("rterm".into()),
        titlebar: None,
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(238.), px(170.))),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(window_size.0 as f32), px(window_size.1 as f32)),
            cx,
        ))),
        ..Default::default()
    };
    let window = cx
        .open_window_sync(options, move |window, cx| {
            window.set_window_title("rterm");
            // Every window watches the settings file on its own worker.
            let handle = SettingsHandle::start_default().map(Arc::new);
            cx.new(|cx| {
                let workspace_options = ui::WorkspaceOptions {
                    root: spec,
                    root_directory_fallback: directory_fallback,
                    settings,
                    settings_handle: handle,
                    layout_service,
                    layout_key,
                };
                if let Some((state, profiles)) = restored {
                    ui::restored_workspace_with_settings(
                        &state,
                        &profiles,
                        workspace_options,
                        window,
                        cx,
                    )
                } else if start_tab {
                    ui::workspace_with_settings_and_layout(workspace_options, window, cx)
                } else {
                    ui::empty_workspace_with_settings_and_layout(workspace_options, window, cx)
                }
            })
        })
        .map_err(|error| error.to_string())?;
    let workspace = window.entity(cx).map_err(|error| error.to_string())?;
    ui::register_workspace(&workspace, *window, cx);
    Ok((*window, workspace))
}
