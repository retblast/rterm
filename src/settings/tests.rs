use super::{
    AnsiPalette, FontSettings, KeyBindingAction, NotifyPolicy, PaletteChoice, ResetTarget,
    SETTINGS_VERSION, Settings, SettingsError, SettingsHandle, SettingsStore, SettingsUpdate,
    keystroke_to_string, keystrokes_match, parse_keystroke,
};
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Barrier,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        let counter = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rterm-settings-test-{}-{counter}-{label}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }

    fn config(&self) -> PathBuf {
        self.root().join("rterm").join("config.toml")
    }

    fn root(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn store_at(dir: &TestDir) -> SettingsStore {
    SettingsStore::new(dir.config())
}

fn write_config(dir: &TestDir, text: &str) {
    let path = dir.config();
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
}

fn read_config(dir: &TestDir) -> String {
    fs::read_to_string(dir.config()).unwrap()
}

fn load_clean(store: &SettingsStore) -> Settings {
    store.load_with_env(&|_| None).unwrap()
}

fn env_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect()
}

fn wait_change(
    handle: &SettingsHandle,
    label: &str,
    mut matches: impl FnMut(&super::SettingsChange) -> bool,
) -> super::SettingsChange {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(change) = handle.try_next_change()
            && matches(&change)
        {
            return change;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_updated(
    handle: &SettingsHandle,
    label: &str,
    mut matches: impl FnMut(&Settings) -> bool,
) -> Settings {
    match wait_change(handle, label, |change| match change {
        super::SettingsChange::Updated(settings) => matches(settings),
        super::SettingsChange::Rejected(_) => false,
    }) {
        super::SettingsChange::Updated(settings) => settings,
        super::SettingsChange::Rejected(error) => panic!("unexpected rejection: {error}"),
    }
}

#[test]
fn defaults_match_behaviour_before_settings() {
    let settings = Settings::default();
    settings.validate().unwrap();
    assert_eq!(settings.font.ui, "system-ui");
    assert_eq!(settings.font.grid, "monospace");
    assert_eq!(settings.font.size, 15.0);
    assert!(!settings.high_contrast);
    assert!(!settings.reduce_motion);
    assert!(!settings.reduce_transparency);
    assert_eq!(
        settings.status_fields,
        ["directory", "grid", "process", "memory", "exit"]
    );
    assert!(settings.error_tint);
    assert_eq!(settings.notify_policy, NotifyPolicy::Off);
    assert_eq!(settings.notify_threshold_seconds, 10);
    assert_eq!(settings.history.max_lines, 10_000);
    assert_eq!(settings.history.max_bytes, 32 * 1024 * 1024);
    assert_eq!(settings.palette, PaletteChoice::Dark);
    assert_eq!(settings.effective_palette(), &AnsiPalette::DARK);
    assert_eq!(settings.default_profile, None);
    assert_eq!(
        settings.keybindings.get(KeyBindingAction::NewTab),
        &parse_keystroke("ctrl-shift-t").unwrap()
    );
    assert_eq!(
        settings.keybindings.get(KeyBindingAction::ZoomOut),
        &parse_keystroke("ctrl--").unwrap()
    );
    assert_eq!(
        keystroke_to_string(settings.keybindings.get(KeyBindingAction::ZoomOut)),
        "ctrl--"
    );
    assert_eq!(
        settings.action_for_keystroke(&parse_keystroke("ctrl-shift-f").unwrap()),
        Some(KeyBindingAction::Search)
    );
}

#[test]
fn keystroke_parse_canonical_form_and_reserved_keys() {
    let parsed = parse_keystroke("SHIFT-CTRL-F").unwrap();
    assert_eq!(keystroke_to_string(&parsed), "ctrl-shift-f");
    assert!(keystrokes_match(
        &parsed,
        &parse_keystroke("ctrl-shift-f").unwrap()
    ));
    assert_eq!(
        keystroke_to_string(&parse_keystroke("ctrl-+").unwrap()),
        "ctrl-+"
    );
    assert!(parse_keystroke("ctrl-c").is_err());
    assert!(parse_keystroke("a").is_err());
    assert!(parse_keystroke("shift-a").is_err());
    assert!(parse_keystroke("tab").is_err());
    assert!(parse_keystroke("ctrl").is_err());
    assert!(parse_keystroke("").is_err());
    assert!(parse_keystroke("ctrl-a->a").is_err());
    assert!(parse_keystroke("f10").is_ok());
    assert!(parse_keystroke("shift-tab").is_ok());
    assert!(parse_keystroke("ctrl-shift-c").is_ok());
}

#[test]
fn validation_rejects_bad_values_and_conflicts() {
    let base = Settings::default();
    let mut bad = base.clone();
    bad.font.ui = " ".to_owned();
    assert!(matches!(bad.validate(), Err(SettingsError::Invalid { .. })));

    let mut bad = base.clone();
    bad.font.size = 5.0;
    assert!(matches!(bad.validate(), Err(SettingsError::Invalid { .. })));
    let mut bad = base.clone();
    bad.font.size = f32::NAN;
    assert!(bad.validate().is_err());

    let mut bad = base.clone();
    bad.status_fields = vec!["directory".into(), "nope".into()];
    assert!(bad.validate().is_err());
    let mut bad = base.clone();
    bad.status_fields = vec!["pid".into(), "pid".into()];
    assert!(bad.validate().is_err());

    let mut bad = base.clone();
    bad.notify_threshold_seconds = super::MAX_NOTIFY_THRESHOLD_SECONDS + 1;
    assert!(bad.validate().is_err());
    let mut ok = base.clone();
    ok.notify_threshold_seconds = super::MAX_NOTIFY_THRESHOLD_SECONDS;
    ok.validate().unwrap();

    let mut bad = base.clone();
    bad.history.max_lines = super::MAX_HISTORY_MAX_LINES + 1;
    assert!(bad.validate().is_err());
    let mut bad = base.clone();
    bad.history.max_bytes = super::MAX_HISTORY_MAX_BYTES + 1;
    assert!(bad.validate().is_err());

    let mut bad = base.clone();
    bad.custom_palette.red = 0x0100_0000;
    assert!(bad.validate().is_err());

    let mut bad = base.clone();
    bad.default_profile = Some("bad name".into());
    assert!(bad.validate().is_err());

    let mut conflict = base.clone();
    conflict.keybindings.search = conflict.keybindings.copy.clone();
    assert!(matches!(
        conflict.validate(),
        Err(SettingsError::Conflict {
            first: KeyBindingAction::Copy,
            second: KeyBindingAction::Search,
            ..
        })
    ));

    // The settings parser refuses `ctrl-c`. A hand-built keystroke
    // with the same modifiers and key is refused by validation too.
    let mut ctrl_c = parse_keystroke("ctrl-shift-c").unwrap();
    ctrl_c.modifiers.shift = false;
    let mut reserved = base.clone();
    reserved.keybindings.toolbar = ctrl_c;
    assert!(matches!(
        reserved.validate(),
        Err(SettingsError::Invalid { .. })
    ));
}

#[test]
fn missing_file_loads_defaults_without_creating_dirs() {
    let dir = TestDir::new("missing");
    let store = store_at(&dir);
    assert_eq!(load_clean(&store), Settings::default());
    assert!(!dir.config().parent().unwrap().exists());
}

#[test]
fn missing_version_is_v1_and_other_versions_fail() {
    let dir = TestDir::new("version");
    let store = store_at(&dir);
    write_config(&dir, "[font]\nsize = 20\n");
    assert_eq!(load_clean(&store).font.size, 20.0);

    write_config(&dir, "version = 2\n");
    assert!(matches!(
        store.load(),
        Err(SettingsError::UnsupportedVersion { found: 2, .. })
    ));

    write_config(&dir, "version = \"1\"\n");
    assert!(store.load().is_err());
}

#[test]
fn invalid_known_values_fail_the_whole_load() {
    let dir = TestDir::new("invalid");
    let store = store_at(&dir);
    for text in [
        "version = 1\n[font]\nsize = \"big\"\n",
        "version = 1\nstatus_fields = \"pid\"\n",
        "version = 1\nstatus_fields = [\"pid\", \"pid\"]\n",
        "version = 1\nnotify_policy = \"loud\"\n",
        "version = 1\npalette = \"sepia\"\n",
        "version = 1\n[history]\nmax_lines = 1.5\n",
        "version = 1\n[history]\nmax_bytes = -1\n",
        "version = 1\n[keybindings]\nsearch = \"ctrl-c\"\n",
        "version = 1\n[keybindings]\nsearch = \"ctrl-shift-c\"\n",
        "version = 1\n[palettes.dark]\nred = \"red\"\n",
        "version = 1\n[palettes.dark]\nred = 1\n",
        "version = 1\nhigh_contrast = \"yes\"\n",
        "version = 1\n[font]\nui = \"\"\n",
    ] {
        write_config(&dir, text);
        assert!(
            load_clean_result(&store).is_err(),
            "accepted invalid file: {text}"
        );
    }
}

fn load_clean_result(store: &SettingsStore) -> Result<Settings, SettingsError> {
    store.load_with_env(&|_| None)
}

#[test]
fn unknown_keys_and_profiles_survive_an_update() {
    let dir = TestDir::new("unknown");
    let store = store_at(&dir);
    write_config(
        &dir,
        concat!(
            "version = 1\n",
            "future_option = true\n",
            "default_profile = \"work\"\n",
            "[font]\nsize = 18\nfuture_font_key = \"x\"\n",
            "[keybindings]\nfuture_action = \"ctrl-shift-u\"\n",
            "[profiles.work]\nprogram = \"/bin/bash\"\n",
            "[profiles.work.args]\nvalue = \"-l\"\n",
            "[future_section]\ninner = 7\n",
        ),
    );
    store
        .apply_update(&SettingsUpdate::SetHighContrast(true))
        .unwrap();
    let text = read_config(&dir);
    for needle in [
        "future_option",
        "future_font_key",
        "future_action",
        "future_section",
        "[profiles.work]",
        "program = \"/bin/bash\"",
        "high_contrast = true",
    ] {
        assert!(text.contains(needle), "lost {needle} in:\n{text}");
    }
    let loaded = store.load_file().unwrap();
    assert_eq!(
        loaded.table.get("future_option"),
        Some(&toml::Value::Boolean(true))
    );
    assert_eq!(loaded.settings.default_profile.as_deref(), Some("work"));
    assert_eq!(loaded.settings.font.size, 18.0);
}

#[test]
fn default_profile_must_exist() {
    let dir = TestDir::new("profile");
    let store = store_at(&dir);
    write_config(
        &dir,
        "version = 1\n[profiles.work]\nprogram = \"/bin/sh\"\n",
    );
    store
        .apply_update(&SettingsUpdate::SetDefaultProfile(Some("work".into())))
        .unwrap();
    assert!(read_config(&dir).contains("default_profile = \"work\""));

    let before = read_config(&dir);
    assert!(matches!(
        store.apply_update(&SettingsUpdate::SetDefaultProfile(Some("missing".into()))),
        Err(SettingsError::UnknownProfile { .. })
    ));
    assert_eq!(read_config(&dir), before);

    write_config(&dir, "version = 1\ndefault_profile = \"missing\"\n");
    assert!(matches!(
        load_clean_result(&store),
        Err(SettingsError::UnknownProfile { .. })
    ));
}

#[test]
fn environment_overrides_are_lenient_and_win_over_file() {
    let dir = TestDir::new("env");
    let store = store_at(&dir);
    write_config(
        &dir,
        "version = 1\n[font]\nui = \"File UI\"\ngrid = \"File Grid\"\n",
    );
    let env = env_map(&[
        ("RTERM_UI_FONT", " Serif "),
        ("RTERM_FONT", ""),
        ("RTERM_STATUS", "pid, directory,unknown,pid"),
    ]);
    let settings = store.load_with_env(&|name| env.get(name).cloned()).unwrap();
    assert_eq!(settings.font.ui, "Serif");
    assert_eq!(settings.font.grid, "File Grid");
    assert_eq!(settings.status_fields, ["pid", "directory"]);

    let env = env_map(&[("RTERM_FONT", "bad\u{7}font"), ("RTERM_STATUS", "  ")]);
    let settings = store.load_with_env(&|name| env.get(name).cloned()).unwrap();
    assert_eq!(settings.font.grid, "File Grid");
    assert_eq!(settings.status_fields, Settings::default().status_fields);
}

#[test]
fn per_setting_updates_round_trip() {
    let dir = TestDir::new("updates");
    let store = store_at(&dir);
    let mut palette = AnsiPalette::DARK;
    palette.red = 0x112233;
    let results = store
        .apply_updates(&[
            SettingsUpdate::SetFontUi("Serif".into()),
            SettingsUpdate::SetFontSize(21.5),
            SettingsUpdate::SetHighContrast(true),
            SettingsUpdate::SetReduceMotion(true),
            SettingsUpdate::SetReduceTransparency(true),
            SettingsUpdate::SetStatusFields(vec!["pid".into()]),
            SettingsUpdate::SetErrorTint(false),
            SettingsUpdate::SetNotifyPolicy(NotifyPolicy::Unfocused),
            SettingsUpdate::SetNotifyThresholdSeconds(30),
            SettingsUpdate::SetHistoryMaxLines(500),
            SettingsUpdate::SetHistoryMaxBytes(1024),
            SettingsUpdate::SetPalette(PaletteChoice::Custom),
            SettingsUpdate::SetCustomPalette(palette),
        ])
        .unwrap();
    assert_eq!(results.font.size, 21.5);
    let loaded = load_clean(&store);
    assert_eq!(loaded.font.ui, "Serif");
    assert!(loaded.high_contrast && loaded.reduce_motion && loaded.reduce_transparency);
    assert_eq!(loaded.status_fields, ["pid"]);
    assert!(!loaded.error_tint);
    assert_eq!(loaded.notify_policy, NotifyPolicy::Unfocused);
    assert_eq!(loaded.notify_threshold_seconds, 30);
    assert_eq!(loaded.history.max_lines, 500);
    assert_eq!(loaded.history.max_bytes, 1024);
    assert_eq!(loaded.effective_palette().red, 0x112233);
    let text = read_config(&dir);
    assert!(text.contains("red = \"#112233\""));
    assert!(text.contains(&format!("version = {SETTINGS_VERSION}")));
}

#[test]
fn invalid_update_and_invalid_file_change_nothing() {
    let dir = TestDir::new("no-clobber");
    let store = store_at(&dir);
    store
        .apply_update(&SettingsUpdate::SetFontSize(20.0))
        .unwrap();
    let before = read_config(&dir);
    assert!(
        store
            .apply_update(&SettingsUpdate::SetFontSize(999.0))
            .is_err()
    );
    assert_eq!(read_config(&dir), before);

    write_config(&dir, "version = [\n");
    let broken = read_config(&dir);
    assert!(
        store
            .apply_update(&SettingsUpdate::SetFontSize(21.0))
            .is_err()
    );
    assert_eq!(read_config(&dir), broken);
}

#[test]
fn resets_remove_only_the_named_keys() {
    let dir = TestDir::new("reset");
    let store = store_at(&dir);
    write_config(
        &dir,
        "version = 1\nfuture_option = 3\n[font]\nsize = 30\n[keybindings]\nsearch = \"ctrl-shift-u\"\n",
    );
    store
        .apply_update(&SettingsUpdate::Reset(ResetTarget::FontSize))
        .unwrap();
    let loaded = load_clean(&store);
    assert_eq!(loaded.font.size, 15.0);
    assert_eq!(
        loaded.keybindings.get(KeyBindingAction::Search),
        &parse_keystroke("ctrl-shift-u").unwrap()
    );

    store
        .apply_update(&SettingsUpdate::Reset(ResetTarget::KeyBinding(
            KeyBindingAction::Search,
        )))
        .unwrap();
    assert_eq!(
        load_clean(&store).keybindings.get(KeyBindingAction::Search),
        &parse_keystroke("ctrl-shift-f").unwrap()
    );

    store.reset().unwrap();
    let loaded = store.load_file().unwrap();
    assert_eq!(loaded.settings, Settings::default());
    assert_eq!(
        loaded.table.get("future_option"),
        Some(&toml::Value::Integer(3))
    );
    assert_eq!(
        loaded.table.get("version"),
        Some(&toml::Value::Integer(SETTINGS_VERSION))
    );
}

#[test]
fn palette_resets_keep_unknown_subkeys() {
    let dir = TestDir::new("palette-reset");
    let store = store_at(&dir);
    write_config(
        &dir,
        concat!(
            "version = 1\n",
            "[palettes.dark]\n",
            "foreground = \"#112233\"\n",
            "future_palette_key = \"keep\"\n",
        ),
    );
    store
        .apply_update(&SettingsUpdate::Reset(ResetTarget::DarkPalette))
        .unwrap();
    let loaded = store.load_file().unwrap();
    let palettes = loaded.table.get("palettes").and_then(toml::Value::as_table);
    let dark = palettes
        .and_then(|table| table.get("dark"))
        .and_then(toml::Value::as_table);
    assert_eq!(
        dark.and_then(|table| table.get("future_palette_key")),
        Some(&toml::Value::String("keep".into()))
    );
    assert!(!dark.is_some_and(|table| table.contains_key("foreground")));
}

#[test]
fn save_writes_known_keys_and_keeps_unknown_keys() {
    let dir = TestDir::new("save");
    let store = store_at(&dir);
    write_config(
        &dir,
        "version = 1\nfuture_option = \"keep\"\n[profiles.dev]\nprogram = \"/bin/sh\"\n",
    );
    let settings = Settings {
        high_contrast: true,
        font: FontSettings {
            size: 19.0,
            ..Default::default()
        },
        ..Default::default()
    };
    store.save(&settings).unwrap();
    assert_eq!(load_clean(&store), settings);
    let text = read_config(&dir);
    assert!(text.contains("keep"));
    assert!(text.contains("[profiles.dev]"));
}

#[test]
fn the_font_features_and_fallbacks_are_kept() {
    let dir = TestDir::new("font-features");
    let store = store_at(&dir);
    write_config(
        &dir,
        "version = 1\n[font]\nligatures = true\nfallbacks = [\"Noto Sans CJK SC\"]\n\n[font.features]\nliga = 0\nkern = 1\n",
    );
    let settings = load_clean(&store);
    assert!(settings.font.ligatures);
    assert_eq!(settings.font.fallbacks, vec!["Noto Sans CJK SC".to_owned()]);
    assert_eq!(settings.font.features.get("liga"), Some(&0));
    assert_eq!(settings.font.features.get("kern"), Some(&1));
    // The values survive a save.
    store.save(&settings).unwrap();
    assert_eq!(load_clean(&store), settings);
}

#[test]
fn an_invalid_feature_tag_is_rejected() {
    let dir = TestDir::new("font-feature-tag");
    let store = store_at(&dir);
    write_config(&dir, "version = 1\n[font.features]\nligaa = 1\n");
    assert!(store.load().is_err());
    // The file stays untouched.
    assert!(read_config(&dir).contains("ligaa"));
}

#[test]
fn two_writers_do_not_lose_updates() {
    let dir = TestDir::new("two-writers");
    let first = SettingsStore::new(dir.config());
    let second = SettingsStore::new(dir.config());
    let barrier = Barrier::new(2);
    thread::scope(|scope| {
        let barrier = &barrier;
        let first = &first;
        let second = &second;
        let a = scope.spawn(move || {
            barrier.wait();
            for _ in 0..25 {
                first
                    .apply_update(&SettingsUpdate::SetFontGrid("Monospace".into()))
                    .unwrap();
                first
                    .apply_update(&SettingsUpdate::SetKeyBinding(
                        KeyBindingAction::NewTab,
                        parse_keystroke("ctrl-shift-t").unwrap(),
                    ))
                    .unwrap();
            }
        });
        let b = scope.spawn(move || {
            barrier.wait();
            for _ in 0..25 {
                second
                    .apply_update(&SettingsUpdate::SetHighContrast(true))
                    .unwrap();
                second
                    .apply_update(&SettingsUpdate::SetStatusFields(vec![
                        "directory".into(),
                        "pid".into(),
                    ]))
                    .unwrap();
            }
        });
        a.join().unwrap();
        b.join().unwrap();
    });
    let loaded = load_clean(&first);
    assert_eq!(loaded.font.grid, "Monospace");
    assert!(loaded.high_contrast);
    assert_eq!(loaded.status_fields, ["directory", "pid"]);
    assert_eq!(
        loaded.keybindings.get(KeyBindingAction::NewTab),
        &parse_keystroke("ctrl-shift-t").unwrap()
    );
}

#[test]
fn read_only_file_is_respected_and_mode_is_preserved() {
    let dir = TestDir::new("readonly");
    let store = store_at(&dir);
    store
        .apply_update(&SettingsUpdate::SetFontSize(20.0))
        .unwrap();
    let path = dir.config();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    store
        .apply_update(&SettingsUpdate::SetFontSize(21.0))
        .unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(load_clean(&store).font.size, 21.0);

    let before = read_config(&dir);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(matches!(
        store.apply_update(&SettingsUpdate::SetFontSize(22.0)),
        Err(SettingsError::PermissionDenied { .. })
    ));
    assert_eq!(read_config(&dir), before);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

    let names: Vec<String> = fs::read_dir(dir.config().parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|name| name.contains(".tmp-")),
        "{names:?}"
    );
}

#[test]
fn runtime_keeps_last_good_on_invalid_input() {
    let dir = TestDir::new("runtime-invalid");
    let store = store_at(&dir);
    let handle = SettingsHandle::start_inner(store.clone(), HashMap::new());
    let initial = wait_updated(&handle, "initial defaults", |_| true);
    assert_eq!(initial, Settings::default());

    write_config(&dir, "version = 1\n[font]\nsize = 22\n");
    let loaded = wait_updated(&handle, "valid reload", |s| s.font.size == 22.0);
    assert_eq!(loaded.font.size, 22.0);

    write_config(&dir, "version = 1\n[font]\nsize = 999\n");
    let rejected = wait_change(&handle, "invalid reload", |change| {
        matches!(change, super::SettingsChange::Rejected(_))
    });
    assert!(matches!(rejected, super::SettingsChange::Rejected(_)));
    assert_eq!(handle.current().font.size, 22.0);
    assert!(handle.last_error().is_some());

    write_config(&dir, "version = 1\n[font]\nsize = 23\n");
    wait_updated(&handle, "recovery reload", |s| s.font.size == 23.0);
    assert_eq!(handle.current().font.size, 23.0);
    assert_eq!(handle.last_error(), None);
}

#[test]
fn runtime_watches_a_missing_parent_directory() {
    let dir = TestDir::new("runtime-missing-parent");
    let path = dir.root().join("cfg").join("rterm").join("config.toml");
    let store = SettingsStore::new(path.clone());
    let handle = SettingsHandle::start_inner(store, HashMap::new());
    wait_updated(&handle, "initial defaults", |_| true);
    write_config_at(&path, "version = 1\n[font]\nsize = 21\n");
    wait_updated(&handle, "created config", |s| s.font.size == 21.0);
    assert_eq!(handle.current().font.size, 21.0);
}

fn write_config_at(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn runtime_updates_re_read_and_reply() {
    let dir = TestDir::new("runtime-update");
    let store = store_at(&dir);
    let first = SettingsHandle::start_inner(store.clone(), HashMap::new());
    let second = SettingsHandle::start_inner(store.clone(), HashMap::new());
    wait_updated(&first, "first initial", |_| true);
    wait_updated(&second, "second initial", |_| true);

    let reply = first
        .update_blocking(SettingsUpdate::SetFontUi("Serif".into()))
        .unwrap();
    assert_eq!(reply.font.ui, "Serif");
    let reply = second
        .update_blocking(SettingsUpdate::SetFontGrid("Monospace".into()))
        .unwrap();
    assert_eq!(reply.font.grid, "Monospace");
    assert_eq!(reply.font.ui, "Serif");

    let loaded = load_clean(&store);
    assert_eq!(loaded.font.ui, "Serif");
    assert_eq!(loaded.font.grid, "Monospace");

    let before = read_config(&dir);
    assert!(
        first
            .update_blocking(SettingsUpdate::SetFontSize(1.0))
            .is_err()
    );
    assert_eq!(read_config(&dir), before);
    assert_eq!(first.current().font.size, 15.0);
}

#[test]
fn runtime_async_update_works() {
    let dir = TestDir::new("runtime-async");
    let store = store_at(&dir);
    let handle = SettingsHandle::start_inner(store, HashMap::new());
    wait_updated(&handle, "initial", |_| true);
    let reply =
        futures_lite::future::block_on(handle.update(SettingsUpdate::SetHighContrast(true)))
            .unwrap();
    assert!(reply.high_contrast);
    assert!(handle.current().high_contrast);
}

#[test]
fn unread_changes_do_not_block_writes() {
    let dir = TestDir::new("slow-observer");
    let store = store_at(&dir);
    let handle = SettingsHandle::start_inner(store, HashMap::new());
    for i in 0..135 {
        handle
            .update_blocking(SettingsUpdate::SetFontUi(format!("Font {i}")))
            .unwrap();
    }
    assert_eq!(handle.current().font.ui, "Font 134");
}
