//! Terminal context tints and command buttons built on Meniscus.
use super::{Command, Workspace};
use gpui::{prelude::*, *};
use meniscus_core::theme::Tokens;

/// Meniscus icon names for the terminal chrome, replacing the former
/// hand-bundled SVG assets.
#[derive(Clone, Copy)]
pub(super) enum Icon {
    Memory,
    Terminal,
    Close,
    Plus,
    Columns,
    Rows,
    Search,
    Preferences,
    Branch,
    Home,
    Server,
    Left,
    Right,
    Copy,
    Paste,
    Check,
    Bell,
}

impl Icon {
    pub(super) fn name(self) -> meniscus_ui::icons::IconName {
        use meniscus_ui::icons::IconName::*;
        match self {
            Self::Memory => MemoryStick,
            Self::Terminal => Terminal,
            Self::Close => X,
            Self::Plus => Plus,
            Self::Columns => Columns2,
            Self::Rows => Rows2,
            Self::Search => Search,
            Self::Preferences => Settings,
            Self::Branch => GitBranch,
            Self::Home => House,
            Self::Server => Server,
            Self::Left => ArrowLeft,
            Self::Right => ArrowRight,
            Self::Copy => Copy,
            Self::Paste => ClipboardPaste,
            Self::Check => Check,
            Self::Bell => Bell,
        }
    }

    pub(super) fn draw(self, size: f32, color: Rgba) -> Svg {
        meniscus_ui::icons::sized_icon(self.name(), size, color).flex_shrink_0()
    }
}

/// Alpha of the window tint for a failed command.
const ERROR_WASH_ALPHA: u32 = 0x32;

fn danger_rgb(tokens: &Tokens) -> u32 {
    let c = tokens.colors.danger;
    (u32::from(c.red) << 16) | (u32::from(c.green) << 8) | u32::from(c.blue)
}

/// Wash for a failed command in the focused pane, derived from `tokens.colors.danger`.
/// The strength scales the start alpha; the wash fades out at 75 percent.
/// Chrome colours stay immutable: this tints only the window frame layers.
pub(super) fn error_wash(strength: f32, tokens: &Tokens) -> Background {
    let alpha = (ERROR_WASH_ALPHA as f32 * strength.clamp(0., 1.)).round() as u32;
    let rgb = danger_rgb(tokens);
    linear_gradient(
        135.,
        linear_color_stop(rgba((rgb << 8) | alpha), 0.),
        linear_color_stop(rgba(rgb << 8), 0.75),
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
        let theme = cx.global::<super::Theme>();
        let mut flags = theme.flags;
        flags.reduced_motion |= self.settings.reduce_motion;
        flags.high_contrast |= self.high_contrast;
        flags.reduced_transparency |= self.reduce_transparency;
        crate::theme::meniscus_tokens_with_flags(
            theme.accent,
            flags,
            crate::theme::blur_capability(theme.blur),
        )
    }

    /// Popups paint in the compositor overlay layer, so their blur regions
    /// are forwarded to the overlay surface, not sampled from the base
    /// layer. Any blur-capable compositor can blur that surface, so use
    /// the same capability as the window shell. Gating this on the
    /// materials protocol alone left popups on solid fallback tokens and
    /// dropped their `Frost` surface hints on Desktop-only compositors.
    pub(super) fn overlay_tokens(&self, cx: &App) -> Tokens {
        self.meniscus_tokens(cx)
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
        meniscus_ui::button::icon_button_with_focus(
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
    use super::{
        ERROR_WASH_ALPHA, danger_rgb, error_wash, linear_color_stop, linear_gradient, rgba,
    };

    #[test]
    fn command_error_wash_scales_and_fades() {
        let tokens = crate::theme::meniscus_tokens(
            crate::theme::BLUE,
            false,
            false,
            false,
            meniscus_core::theme::BlurCapability::Supported,
        );
        let rgb = danger_rgb(&tokens);
        assert_eq!(
            error_wash(1., &tokens),
            linear_gradient(
                135.,
                linear_color_stop(rgba((rgb << 8) | ERROR_WASH_ALPHA), 0.),
                linear_color_stop(rgba(rgb << 8), 0.75),
            )
        );
        assert_eq!(
            error_wash(0., &tokens),
            linear_gradient(
                135.,
                linear_color_stop(rgba(rgb << 8), 0.),
                linear_color_stop(rgba(rgb << 8), 0.75),
            )
        );
    }
}
