//! The preferences window. One per process; opening it again focuses the
//! existing window.
//!
//! Edits go straight to the settings worker and apply live. The terminal
//! windows watch the same settings file, so every window picks the change
//! up on its own.

use std::cell::RefCell;
use std::sync::Arc;

use gpui_kit::{prelude::*, *};

use crate::{
    settings::{
        KeyBindingAction, NotifyPolicy, PaletteChoice, ResetTarget, Settings, SettingsError,
        SettingsHandle, SettingsUpdate, validate_keystroke,
    },
    theme, ui,
    ui::controls::Icon,
};

thread_local! {
    static OPEN: RefCell<Option<AnyWindowHandle>> = const { RefCell::new(None) };
}

/// Opens the preferences window, or focuses it if it is already open.
///
/// `workspace` is the terminal window the palette was opened from. The
/// Text section drives that window's font size.
pub(crate) fn open_preferences(workspace: WeakEntity<ui::Workspace>, cx: &mut App) {
    OPEN.with(|slot| {
        if let Some(handle) = *slot.borrow()
            && cx
                .update_window(handle, |_, window, _| window.activate_window())
                .is_ok()
        {
            return;
        }
        let handle = SettingsHandle::start_default().map(Arc::new);
        let settings = handle.as_ref().map(|h| h.current()).unwrap_or_default();
        let options = WindowOptions {
            app_id: Some("rterm".into()),
            titlebar: None,
            app_owns_titlebar_drag: true,
            window_min_size: Some(size(px(420.), px(360.))),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(480.), px(620.)),
                cx,
            ))),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("Preferences");
            let focus = cx.focus_handle();
            cx.new(|_| Preferences {
                settings,
                handle,
                error: None,
                capture_error: None,
                capturing: None,
                workspace,
                focus,
                scroll: ScrollHandle::new(),
                focused: false,
            })
        });
        match opened {
            Ok((window, _)) => *slot.borrow_mut() = Some(window),
            Err(error) => eprintln!("rterm: cannot open preferences: {error}"),
        }
    });
}

pub(crate) struct Preferences {
    settings: Settings,
    handle: Option<Arc<SettingsHandle>>,
    error: Option<String>,
    capture_error: Option<String>,
    capturing: Option<KeyBindingAction>,
    workspace: WeakEntity<ui::Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    focused: bool,
}

const BINDINGS: [(&str, KeyBindingAction); 16] = [
    ("New terminal shortcut", KeyBindingAction::NewTab),
    ("New window shortcut", KeyBindingAction::NewWindow),
    ("Close terminal shortcut", KeyBindingAction::CloseTab),
    ("Copy shortcut", KeyBindingAction::Copy),
    ("Paste shortcut", KeyBindingAction::Paste),
    ("Find shortcut", KeyBindingAction::Search),
    ("Split vertically shortcut", KeyBindingAction::SplitColumns),
    ("Split horizontally shortcut", KeyBindingAction::SplitRows),
    ("Focus other pane shortcut", KeyBindingAction::FocusPeer),
    ("Next tab shortcut", KeyBindingAction::NextTab),
    ("Previous tab shortcut", KeyBindingAction::PreviousTab),
    ("Larger text shortcut", KeyBindingAction::ZoomIn),
    ("Smaller text shortcut", KeyBindingAction::ZoomOut),
    ("Default text size shortcut", KeyBindingAction::ZoomReset),
    ("Menu shortcut", KeyBindingAction::Menu),
    ("Toolbar shortcut", KeyBindingAction::Toolbar),
];

fn shortcut_label(keystroke: &Keystroke) -> String {
    let mut parts: Vec<String> = Vec::new();
    if keystroke.modifiers.control {
        parts.push("Ctrl".to_owned());
    }
    if keystroke.modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if keystroke.modifiers.shift {
        parts.push("Shift".to_owned());
    }
    if keystroke.modifiers.function {
        parts.push("Fn".to_owned());
    }
    if keystroke.modifiers.platform {
        parts.push("Super".to_owned());
    }
    parts.push(keystroke.key.clone());
    parts.join(" ")
}

impl Preferences {
    fn apply(&mut self, update: SettingsUpdate, cx: &mut Context<Self>) {
        let Some(handle) = self.handle.clone() else {
            self.error = Some("The settings service is unavailable.".into());
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = handle.update(update).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(settings) => {
                        this.settings = settings;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn validate(keystroke: &Keystroke) -> Result<Keystroke, SettingsError> {
        let mut key = keystroke.clone();
        key.key_char = None;
        validate_keystroke(&key).map(|()| key)
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if self.capturing.is_none() {
            if key == "escape" {
                window.remove_window();
            }
            return;
        }
        if key == "escape" {
            self.capturing = None;
            self.capture_error = None;
            cx.notify();
            return;
        }
        let action = self.capturing.expect("capturing checked above");
        let keystroke = match Self::validate(&event.keystroke) {
            Ok(keystroke) => keystroke,
            Err(error) => {
                self.capture_error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.capturing = None;
        self.capture_error = None;
        self.apply(SettingsUpdate::SetKeyBinding(action, keystroke), cx);
    }

    fn zoom(&mut self, delta: i32, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let _ = workspace.update(cx, |workspace, cx| workspace.zoom_pane(delta, cx));
    }

    fn reset_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.apply(SettingsUpdate::Reset(ResetTarget::KeyBindings), cx);
    }
}

const INK: u32 = 0x22303b;
const SOFT: u32 = 0x55636f;
const WASH: u32 = 0xffffff59;

fn section(title: &str) -> Div {
    div()
        .pt(px(16.))
        .pb(px(5.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(SOFT))
        .child(title.to_uppercase())
}

fn toggle(active: bool, accent: u32) -> Div {
    div()
        .w(px(34.))
        .h(px(19.))
        .rounded_full()
        .flex()
        .items_center()
        .bg(if active { rgb(accent) } else { rgb(0xb9c4cd) })
        .child(
            div()
                .size(px(15.))
                .rounded_full()
                .bg(rgb(0xffffff))
                .ml(if active { px(17.) } else { px(2.) })
                .shadow(vec![
                    BoxShadow::new(px(0.), px(1.), rgba(0x0000002e).into()).blur_radius(px(2.)),
                ]),
        )
}

fn swatch(background: u32, foreground: u32) -> Div {
    div()
        .size(px(18.))
        .rounded_full()
        .bg(rgb(background))
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(8.)).rounded_full().bg(rgb(foreground)))
}

impl Render for Preferences {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focused {
            self.focus.focus(window, cx);
            self.focused = true;
        }
        let accent = cx.global::<theme::Theme>().accent;
        let high_contrast = self.settings.high_contrast;

        // ---- Header ---------------------------------------------------------
        let close = div()
            .id("close-preferences")
            .role(Role::Button)
            .aria_label("Close preferences")
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .hover(|d| d.bg(rgba(WASH)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, _, cx| cx.stop_propagation()),
            )
            .on_click(cx.listener(|_, _, window, _| {
                window.remove_window();
            }))
            .child(Icon::Close.draw(15., INK));
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(40.))
            .px(px(12.))
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(
                div()
                    .flex_1()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Preferences"),
            )
            .child(close);

        // ---- Text size ------------------------------------------------------
        let zoom = |label: &'static str, id: &'static str, delta: i32| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .px(px(12.))
                .h(px(30.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .text_size(px(12.))
                .bg(rgba(0xffffff99))
                .hover(|d| d.bg(rgb(0xffffff)))
                .on_click(cx.listener(move |view, _, _, cx| view.zoom(delta, cx)))
                .child(label)
        };
        let text_row = div()
            .flex()
            .gap(px(8.))
            .px(px(4.))
            .py(px(2.))
            .child(zoom("Smaller", "zoom-out", -1))
            .child(zoom("Larger", "zoom-in", 1))
            .child(zoom("Reset text size", "zoom-reset", 0));

        // ---- Palette ---------------------------------------------------------
        let palettes = [
            (PaletteChoice::Dark, "Dark", &self.settings.dark_palette),
            (PaletteChoice::Light, "Light", &self.settings.light_palette),
            (
                PaletteChoice::Custom,
                "Custom",
                &self.settings.custom_palette,
            ),
        ];
        let mut palette_rows = div().flex().flex_col().gap(px(2.));
        for (choice, name, colors) in palettes {
            let active = self.settings.palette == choice;
            palette_rows = palette_rows.child(
                div()
                    .id(("palette", choice as usize))
                    .role(Role::Button)
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .w_full()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .hover(|d| d.bg(rgba(WASH)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.apply(SettingsUpdate::SetPalette(choice), cx);
                    }))
                    .child(swatch(colors.background, colors.foreground))
                    .child(div().flex_1().child(name))
                    .when(active, |d| d.child(Icon::Check.draw(16., accent))),
            );
        }

        // ---- Toggles ----------------------------------------------------------
        let toggle_row = |label: &'static str, active: bool, update: fn(bool) -> SettingsUpdate| {
            let id = format!("toggle-{label}");
            div()
                .id(ElementId::Name(id.into()))
                .role(Role::Button)
                .aria_selected(active)
                .flex()
                .w_full()
                .items_center()
                .justify_between()
                .px(px(10.))
                .py(px(7.))
                .rounded(px(8.))
                .hover(|d| d.bg(rgba(WASH)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.apply(update(!active), cx);
                }))
                .child(div().child(label))
                .child(toggle(active, accent))
        };

        // ---- Notifications ---------------------------------------------------
        let policies = [
            (NotifyPolicy::Off, "Off"),
            (NotifyPolicy::Unfocused, "When unfocused"),
            (NotifyPolicy::Always, "Always"),
        ];
        let mut notify_row = div()
            .flex()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(10.))
            .bg(rgba(0x1d324614));
        for (policy, label) in policies {
            let active = self.settings.notify_policy == policy;
            notify_row = notify_row.child(
                div()
                    .id(("notify", policy as usize))
                    .role(Role::Button)
                    .aria_selected(active)
                    .px(px(12.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .text_size(px(12.))
                    .when(active, |d| {
                        d.bg(rgb(0xffffff)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.apply(SettingsUpdate::SetNotifyPolicy(policy), cx);
                    }))
                    .child(label),
            );
        }

        // ---- Status bar fields -----------------------------------------------
        let mut status_rows = div().flex().flex_col().gap(px(1.));
        for (index, (field, key, label)) in super::status::FIELDS.into_iter().enumerate() {
            let _ = field;
            let active = self.settings.status_fields.iter().any(|f| f == key);
            let key_owned = (*key).to_owned();
            status_rows = status_rows.child(
                div()
                    .id(("field", index))
                    .role(Role::Button)
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .hover(|d| d.bg(rgba(WASH)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        let mut fields = view.settings.status_fields.clone();
                        if let Some(pos) = fields.iter().position(|f| f == &key_owned) {
                            fields.remove(pos);
                        } else {
                            fields.push(key_owned.clone());
                        }
                        view.apply(SettingsUpdate::SetStatusFields(fields), cx);
                    }))
                    .child(div().child(label))
                    .child(toggle(active, accent)),
            );
        }

        // ---- Shortcuts ---------------------------------------------------------
        let mut binding_rows = div().flex().flex_col().gap(px(1.));
        for (index, (label, action)) in BINDINGS.iter().enumerate() {
            let capturing_this = self.capturing == Some(*action);
            let action = *action;
            let current = shortcut_label(self.settings.keybindings.get(action));
            binding_rows = binding_rows.child(
                div()
                    .id(("binding", index))
                    .role(Role::Button)
                    .aria_label(format!("{label}: {current}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(8.))
                    .when(capturing_this, |d| {
                        d.bg(rgb(0xffffff)).shadow(vec![
                            BoxShadow::new(px(0.), px(0.), rgba(0x00000018).into())
                                .blur_radius(px(4.)),
                        ])
                    })
                    .hover(|d| d.bg(rgba(WASH)))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.capturing = Some(action);
                        view.capture_error = None;
                        cx.notify();
                    }))
                    .child(div().flex_1().text_size(px(13.)).child(*label))
                    .child(
                        div()
                            .text_size(px(12.))
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .bg(rgba(0x1d32461a))
                            .child(if capturing_this {
                                "Press keys…".to_owned()
                            } else {
                                current
                            }),
                    ),
            );
        }

        let error = self
            .capture_error
            .clone()
            .or_else(|| self.error.clone())
            .map(|message| {
                div()
                    .flex_none()
                    .px(px(14.))
                    .py(px(7.))
                    .text_size(px(11.))
                    .text_color(rgb(0x8b1e2d))
                    .bg(rgba(0xc23b221f))
                    .child(message)
            });

        div()
            .id("preferences")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xeef2f6))
            .text_color(rgb(INK))
            .font_family(crate::fonts::configured().ui.clone())
            .text_size(px(13.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::on_key))
            .child(header)
            .when_some(error, |d, banner| d.child(banner))
            .child(
                div()
                    .id("preferences-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(12.))
                    .pb(px(16.))
                    .child(section("Text"))
                    .child(text_row)
                    .child(section("Palette"))
                    .child(palette_rows)
                    .child(section("Reduce"))
                    .child(toggle_row("High contrast", high_contrast, |v| {
                        SettingsUpdate::SetHighContrast(v)
                    }))
                    .child(toggle_row(
                        "Reduce transparency",
                        self.settings.reduce_transparency,
                        SettingsUpdate::SetReduceTransparency,
                    ))
                    .child(toggle_row(
                        "Reduce motion",
                        self.settings.reduce_motion,
                        SettingsUpdate::SetReduceMotion,
                    ))
                    .child(section("Notifications"))
                    .child(notify_row)
                    .child(section("Status bar"))
                    .child(status_rows)
                    .child(section("Keyboard shortcuts"))
                    .child(
                        div().px(px(4.)).pb(px(4.)).child(
                            div()
                                .id("reset-shortcuts")
                                .role(Role::Button)
                                .text_size(px(11.))
                                .text_color(rgb(SOFT))
                                .hover(|d| d.text_color(rgb(INK)))
                                .on_click(cx.listener(|view, _, _, cx| view.reset_shortcuts(cx)))
                                .child("Reset all shortcuts"),
                        ),
                    )
                    .child(binding_rows)
                    .when(high_contrast, |d| d.bg(rgb(0xffffff))),
            )
    }
}
