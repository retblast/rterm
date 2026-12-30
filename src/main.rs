use rterm::{
    fonts,
    launch::{self, LaunchSpec},
    layout::{LayoutService, LayoutState, LayoutStore},
    quick, settings, theme, ui, window,
};
use std::{process::ExitCode, sync::Arc};

fn main() -> ExitCode {
    let cli = match launch::parse_cli_from_env() {
        Ok(launch::CliOutcome::Help) => {
            print!("{}", launch::USAGE);
            return ExitCode::SUCCESS;
        }
        Ok(launch::CliOutcome::Launch(cli)) => cli,
        Err(error) => {
            eprintln!("rterm: {error}");
            eprintln!("Try 'rterm --help' for usage.");
            return ExitCode::from(2);
        }
    };
    let restore = cli.restore_enabled();
    // The quick terminal action talks to a running instance. The first
    // request starts the process that owns the quick terminal.
    let owner = if cli.toggle_enabled() {
        match quick::request() {
            Ok(quick::Action::Handled) => return ExitCode::SUCCESS,
            Ok(quick::Action::Owned(owner)) => Some(owner),
            Err(error) => {
                eprintln!("rterm: cannot reach the quick terminal: {error}");
                return ExitCode::from(2);
            }
        }
    } else {
        None
    };

    let loaded = match settings::SettingsStore::default_store() {
        Some(store) => match store.load_file() {
            Ok(loaded) => loaded,
            Err(error) => {
                eprintln!("rterm: cannot read settings: {error}");
                eprintln!("rterm: starting with built-in defaults.");
                settings::LoadedSettings::defaults()
            }
        },
        None => settings::LoadedSettings::defaults(),
    };
    let profiles = match launch::LaunchProfiles::from_loaded_settings(&loaded) {
        Ok(profiles) => profiles,
        Err(error) => {
            eprintln!("rterm: {error}");
            return ExitCode::from(2);
        }
    };
    let context = launch::ResolveContext::from_process_env();
    let resolved = match launch::resolve_launch(
        &cli,
        &profiles,
        loaded.settings.default_profile.as_deref(),
        &context,
    ) {
        Ok(resolved) => resolved,
        Err(error) if restore => {
            eprintln!("rterm: cannot resolve the default launch: {error}");
            eprintln!("rterm: restoring with a local shell fallback.");
            match LaunchSpec::local().resolve(&context) {
                Ok(resolved) => resolved,
                Err(error) => {
                    eprintln!("rterm: {error}");
                    return ExitCode::from(2);
                }
            }
        }
        Err(error) => {
            eprintln!("rterm: {error}");
            return ExitCode::from(2);
        }
    };

    let effective = loaded.settings.with_env_overrides(&settings::process_env);
    fonts::configure(&effective.font);

    let store = LayoutStore::default_store();
    let mut saved = LayoutState::default();
    let mut loaded_layout = false;
    if restore && let Some(store) = store.as_ref() {
        match store.load() {
            Ok(Some(state)) => {
                saved = state;
                loaded_layout = true;
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("rterm: cannot read saved layout: {error}");
                eprintln!("rterm: starting with a fresh workspace.");
            }
        }
    }
    let initial_windows = if loaded_layout {
        saved.windows.clone()
    } else {
        Vec::new()
    };
    // The quick terminal owns no layout. The layout writer stays off in
    // that mode, so the saved workspace of the user is never replaced.
    let layout_service = if owner.is_some() {
        None
    } else {
        store.map(|store| Arc::new(LayoutService::start_with_windows(store, initial_windows)))
    };

    let app = gpui_platform::application().with_assets(meniscus_ui::icons::Assets);
    app.run(move |cx| {
        theme::install(cx);

        let root = resolved.to_spec();
        // The quick terminal owns the process. The window hides and
        // shows on request. The process stays alive without a window,
        // so the session of the quick terminal survives the hide.
        if let Some(owner) = owner {
            cx.set_quit_mode(gpui::QuitMode::Explicit);
            cx.on_window_closed(move |cx, window_id| {
                // The quick terminal hides itself on request. The
                // process stays alive, so the next request can show the
                // window again with the same session. A close from the
                // user ends the process.
                if quick::Quick::closed(cx, window_id) {
                    return;
                }
                cx.quit();
            })
            .detach();
            let preferences =
                ui::pane_preferences(&effective, &effective.font.grid, &root, false, false);
            // The system preference and the setting of the user both
            // ask for an instant movement.
            let reduced = effective.reduce_motion || cx.reduce_motion();
            quick::start(
                owner,
                root,
                preferences,
                reduced,
                effective.high_contrast,
                effective.reduce_transparency,
                cx,
            );
            return;
        }

        let close_service = layout_service.clone();
        cx.on_window_closed(move |cx, window_id| {
            let layout_key = ui::take_layout_key(window_id.as_u64());
            if cx.windows().is_empty() {
                if let Some(service) = close_service.as_ref() {
                    service.begin_shutdown();
                }
                cx.quit();
            } else if let (Some(service), Some(layout_key)) = (close_service.as_ref(), layout_key) {
                service.remove(layout_key);
            }
        })
        .detach();

        if let Some(service) = layout_service.clone() {
            cx.on_app_quit(move |_| {
                service.begin_shutdown();
                let service = service.clone();
                async move {
                    let _ = service.flush().await;
                }
            })
            .detach();
        }

        if restore && !saved.windows.is_empty() {
            let mut opened = 0;
            for (index, state) in saved.windows.iter().enumerate() {
                let result = window::open_restored(
                    window::RestoreOptions {
                        state: state.clone(),
                        profiles: profiles.clone(),
                        root: LaunchSpec::local(),
                        settings: effective.clone(),
                        directory_fallback: true,
                        layout_service: layout_service.clone(),
                        layout_key: Some(index as u64),
                    },
                    cx,
                );
                if result.is_some() {
                    opened += 1;
                } else if let Some(service) = layout_service.as_ref() {
                    service.remove(index as u64);
                }
            }
            if opened == 0 {
                window::open_with_settings_and_layout(root, effective, false, layout_service, cx);
            }
        } else {
            window::open_with_settings_and_layout(root, effective, false, layout_service, cx);
        }
    });
    ExitCode::SUCCESS
}
