//! Terminal context tints and command buttons built on Meniscus.
use super::{Command, Workspace};
use gpui::{prelude::*, *};
use meniscus_core::theme::Tokens;

macro_rules! icons {
    ($($name:ident => $file:literal),*) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon { $($name),* }
        impl Icon {
            pub(super) fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$name => include_bytes!(concat!("../../assets/", $file, ".svg"))),*
                }
            }
            pub(super) fn draw(self, size: f32, color: Rgba) -> Svg {
                svg().data(self.bytes()).size(px(size)).flex_none().text_color(color)
            }
        }
    }
}

icons! {
    Memory => "memory-stick", Terminal => "term", Close => "close", Plus => "plus", Menu => "menu",
    Columns => "split", Rows => "rows-2", Search => "search", Preferences => "prefs",
    Branch => "branch",
    Home => "home", Server => "server",
    Left => "left", Right => "right", Copy => "copy", Paste => "clipboard",
    Check => "check",
    Bell => "bell"
}

/// Alpha of the window tint for a failed command.
const ERROR_WASH_ALPHA: u32 = 0x32;

/// Vermilion wash for a failed command in the focused pane. The strength
/// scales the start alpha; the wash fades out at 75 percent.
/// Chrome colours stay immutable: this tints only the window frame layers.
pub(super) fn error_wash(strength: f32) -> Background {
    let alpha = (ERROR_WASH_ALPHA as f32 * strength.clamp(0., 1.)).round() as u32;
    linear_gradient(
        135.,
        linear_color_stop(rgba((0xc23b22 << 8) | alpha), 0.),
        linear_color_stop(rgba(0xc23b22 << 8), 0.75),
    )
}

/// Context wash for a verified SSH, container or local-root session.
/// It stays below the command-failure wash.
pub(super) fn context_wash(colour: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((colour << 8) | 0x1c), 0.),
        linear_color_stop(rgba(colour << 8), 0.75),
    )
}

impl Workspace {
    pub(super) fn meniscus_tokens(&self, cx: &App) -> Tokens {
        crate::theme::meniscus_tokens(
            cx.global::<super::Theme>().accent,
            self.settings.reduce_motion,
            self.high_contrast,
            self.reduce_transparency,
            crate::theme::blur_capability(cx.global::<super::Theme>().blur),
        )
    }

    /// The material manager can blur the base layer under a popup.
    /// Ordinary desktop blur applies only behind the top-level window.
    pub(super) fn overlay_tokens(&self, cx: &App) -> Tokens {
        crate::theme::meniscus_tokens(
            cx.global::<super::Theme>().accent,
            self.settings.reduce_motion,
            self.high_contrast,
            self.reduce_transparency,
            crate::theme::blur_capability(
                cx.try_global::<crate::blur::Effects>() == Some(&crate::blur::Effects::Materials),
            ),
        )
    }

    /// The Meniscus toggle state for a command, or `None` for a momentary
    /// action. Passing `None` keeps `aria_toggled` off ordinary buttons.
    fn button_toggle(&self, command: Command) -> Option<bool> {
        match command {
            Command::Show(super::Popup::Menu) => Some(self.popup.is_some()),
            Command::ToggleSearchCase => Some(self.search_case),
            Command::ToggleSearchRegex => Some(self.search_regex),
            _ => None,
        }
    }

    pub(super) fn button(
        &self,
        command: Command,
        label: &'static str,
        content: &'static str,
        tokens: &Tokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        meniscus_ui::button::button(
            format!("{command:?}"),
            label,
            content,
            self.button_toggle(command),
            true,
            tokens,
            cx.listener(move |view, _, window, cx| view.execute(command, window, cx)),
        )
        .into_any_element()
    }

    pub(super) fn icon_button(
        &self,
        command: Command,
        label: &'static str,
        content: impl IntoElement,
        tokens: &Tokens,
        cx: &Context<Self>,
    ) -> AnyElement {
        let button = meniscus_ui::button::icon_button(
            format!("{command:?}"),
            label,
            content,
            self.button_toggle(command),
            true,
            tokens,
            cx.listener(move |view, _, window, cx| view.execute(command, window, cx)),
        );
        if matches!(command, Command::Show(super::Popup::Menu)) {
            return div()
                .id("menu-tool")
                .flex()
                .flex_none()
                .aria_expanded(self.popup.is_some())
                .child(button)
                .into_any_element();
        }
        button.into_any_element()
    }

    pub(super) fn icon_button_with_focus(
        &self,
        command: Command,
        label: &'static str,
        content: impl IntoElement,
        tokens: &Tokens,
        focus: &FocusHandle,
        cx: &Context<Self>,
    ) -> AnyElement {
        meniscus_ui::theme::button::icon_button_with_focus(
            format!("{command:?}"),
            label,
            content,
            self.button_toggle(command),
            true,
            tokens,
            focus,
            cx.listener(move |view, _, window, cx| view.execute(command, window, cx)),
        )
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{ERROR_WASH_ALPHA, error_wash, linear_color_stop, linear_gradient, rgba};

    #[test]
    fn command_error_wash_scales_and_fades() {
        assert_eq!(
            error_wash(1.),
            linear_gradient(
                135.,
                linear_color_stop(rgba((0xc23b22 << 8) | ERROR_WASH_ALPHA), 0.),
                linear_color_stop(rgba(0xc23b22 << 8), 0.75),
            )
        );
        assert_eq!(
            error_wash(0.),
            linear_gradient(
                135.,
                linear_color_stop(rgba(0xc23b22 << 8), 0.),
                linear_color_stop(rgba(0xc23b22 << 8), 0.75),
            )
        );
    }
}
