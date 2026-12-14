use rterm::{fonts, launch, settings, theme, window};
use std::process::ExitCode;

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
    let resolved = match launch::resolve_launch(
        &cli,
        &profiles,
        loaded.settings.default_profile.as_deref(),
        &launch::ResolveContext::from_process_env(),
    ) {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("rterm: {error}");
            return ExitCode::from(2);
        }
    };

    let effective = loaded.settings.with_env_overrides(&settings::process_env);
    fonts::configure(&effective.font);

    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        theme::install(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        window::open_with_settings(resolved.to_spec(), effective, false, cx);
    });
    ExitCode::SUCCESS
}
