//! Window chrome helpers and the command buttons built on Meniscus.
//! Meniscus owns control look, press physics and keyboard rings. This
//! module keeps only what rterm paints itself: the window chrome washes
//! and the pointer edge glow.
use super::{Command, Workspace};
use gpui::{prelude::*, *};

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
            pub(super) fn draw(self, size: f32, color: u32) -> Svg {
                svg().data(self.bytes()).size(px(size)).flex_none().text_color(rgb(color))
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

/// Ink of the chrome icons and labels on the glass frame.
pub(super) const ICON_INK: u32 = 0x344351;

#[cfg(test)]
pub(super) fn mix(base: u32, accent: u32, weight: u32) -> u32 {
    [0, 8, 16].iter().fold(0, |result, &shift| {
        let base = (base >> shift) & 255;
        let accent = (accent >> shift) & 255;
        result | (((base * (100 - weight) + accent * weight + 50) / 100) << shift)
    })
}

const CHROME_BASE_BLUR: u32 = 0xedfafc55;
const CHROME_BASE_OPAQUE: u32 = 0xeaf1f6;
const CHROME_WASH_ALPHA: u32 = 0x24;
/// The alpha of the vermilion wash of a failed command.
///
/// The wash is the failure cue of the chrome, so it has to read at a
/// glance. The value is 39 percent above the 14 percent of the accent
/// wash. The chrome text keeps a contrast of 7.8:1 over the washed
/// surface, so the stronger tint stays inside the contrast rule.
const ERROR_WASH_ALPHA: u32 = 0x32;
const FROST_WASH_ALPHA: u32 = 0x14;
const FROST_GRADIENT_START: u32 = 0xeef7ff69;
const FROST_GRADIENT_END: u32 = 0xeef4fa43;

/// Chrome base layer. The HTML mock paints `#edfafc55` over the blurred
/// desktop. Without compositor blur the chrome falls back to the solid
/// colour that the mock uses for reduced transparency.
pub(super) fn chrome_base(high_contrast: bool, blur: bool) -> Background {
    if high_contrast {
        return rgb(0xffffff).into();
    }
    if blur {
        return rgba(CHROME_BASE_BLUR).into();
    }
    rgb(CHROME_BASE_OPAQUE).into()
}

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

/// Chrome accent wash. The mock mixes the accent at 14 percent and fades it
/// out at 75 percent of the surface.
pub(super) fn chrome_wash(accent: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((accent << 8) | CHROME_WASH_ALPHA), 0.),
        linear_color_stop(rgba(accent << 8), 0.75),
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

/// Accent wash of the frosted gradient. The mock paints the whole group at
/// 56 percent, so the 14 percent accent wash keeps 8 percent.
pub(super) fn frost_wash(accent: u32) -> Background {
    linear_gradient(
        135.,
        linear_color_stop(rgba((accent << 8) | FROST_WASH_ALPHA), 0.),
        linear_color_stop(rgba(accent << 8), 0.76),
    )
}

/// Frost gradient layer. The mock paints `#eef7ffbc` to `#eef4fa77` at the
/// same 56 percent group opacity.
pub(super) fn frost_gradient() -> Background {
    linear_gradient(
        145.,
        linear_color_stop(rgba(FROST_GRADIENT_START), 0.),
        linear_color_stop(rgba(FROST_GRADIENT_END), 1.),
    )
}

/// Paint one soft reflection clipped to a rounded face. Meniscus keeps its
/// own light painter private; the window edge glow is frame chrome, not a
/// control, so rterm carries this small painter for it.
fn soft_light(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    radius: f32,
    position: [f32; 2],
    reach: [f32; 2],
    color: Rgba,
) {
    const SIDES: usize = 48;
    const BANDS: u8 = 12;
    static DIRECTIONS: std::sync::LazyLock<[(f32, f32); SIDES]> = std::sync::LazyLock::new(|| {
        std::array::from_fn(|index| (std::f32::consts::TAU * index as f32 / SIDES as f32).sin_cos())
    });
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if color.a <= 0. || width <= 0. || height <= 0. {
        return;
    }
    let [x, y] = position;
    let center = [x * width, y * height];
    let corner = radius.min(width.min(height) / 2.);
    let mut clear = 1.;
    for ring in (1..=BANDS).rev() {
        let share = f32::from(ring) / f32::from(BANDS);
        let target = 1. - color.a * (1. - share * 0.94).powi(2);
        let alpha = 1. - target / clear;
        clear = target;
        let points = DIRECTIONS.map(|(sin, cos)| {
            let x = (center[0] + cos * reach[0] * share).clamp(0., width);
            let y = (center[1] + sin * reach[1] * share).clamp(0., height);
            let cx = x.clamp(corner, width - corner);
            let cy = y.clamp(corner, height - corner);
            let distance = (x - cx).hypot(y - cy);
            if distance > corner {
                [
                    cx + (x - cx) * corner / distance,
                    cy + (y - cy) * corner / distance,
                ]
            } else {
                [x, y]
            }
        });
        let points: Vec<Point<Pixels>> = points
            .iter()
            .map(|&[x, y]| bounds.origin + point(px(x), px(y)))
            .collect();
        let mut path = PathBuilder::fill();
        path.add_polygon(&points, true);
        if let Ok(path) = path.build() {
            window.paint_path(path, Rgba { a: alpha, ..color });
        }
    }
}

/// Radial white edge glow painted inside the client area. One thin 2px strip
/// per edge; the strip is skipped when the pointer is more than 125px from
/// that edge. The painter clamps the highlight to the strip, so no extra
/// clip is needed.
pub(super) fn edge_glow(window: &mut Window, bounds: Bounds<Pixels>) {
    let cursor = window.mouse_position();
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0. || height <= 0. {
        return;
    }
    let x = f32::from(cursor.x) - f32::from(bounds.origin.x);
    let y = f32::from(cursor.y) - f32::from(bounds.origin.y);
    let thickness = 2.;
    let strips = [
        (0., 0., width, thickness, y),
        (0., height - thickness, width, thickness, height - y),
        (0., 0., thickness, height, x),
        (width - thickness, 0., thickness, height, width - x),
    ];
    for (origin_x, origin_y, strip_w, strip_h, distance) in strips {
        if distance > 125. {
            continue;
        }
        let px = (x - origin_x) / strip_w;
        let py = (y - origin_y) / strip_h;
        soft_light(
            window,
            Bounds {
                origin: Point::new(origin_x.into(), origin_y.into()),
                size: Size::new(strip_w.into(), strip_h.into()),
            },
            0.,
            [px, py],
            [125., 125.],
            Rgba {
                a: 0.54,
                ..rgb(0xffffff)
            },
        );
    }
}

/// One renderer-side mapping of a Meniscus shadow layer. Meniscus keeps its
/// own GPUI conversion private, so consumers map the token here.
pub(super) fn shadow_layer(layer: meniscus_core::theme::meniscus::ShadowLayer) -> BoxShadow {
    BoxShadow {
        color: meniscus_ui::materials::to_rgba(layer.color).into(),
        offset: point(px(0.), px(layer.y)),
        blur_radius: px(layer.sigma * 2.),
        spread_radius: px(0.),
        inset: false,
    }
}

/// The two-layer drop shadow of a Meniscus frost surface.
pub(super) fn frost_shadow(tokens: &meniscus_core::theme::Tokens) -> Vec<BoxShadow> {
    let shadow = tokens.meniscus().frost.shadow;
    vec![shadow_layer(shadow.key), shadow_layer(shadow.contact)]
}

impl Workspace {
    pub(super) fn meniscus_tokens(&self, cx: &App) -> meniscus_core::theme::Tokens {
        crate::theme::meniscus_tokens(
            cx.global::<super::Theme>().accent,
            self.settings.reduce_motion,
            self.high_contrast,
            self.reduce_transparency,
            cx.global::<super::Theme>().blur,
        )
    }

    /// Tokens for an in-window popup panel. The panel blurs its own copy of
    /// the terminal backdrop, so its frost and controls may use translucent
    /// materials when the compositor does not blur the window. Reduced
    /// transparency and high contrast still resolve solid fallbacks.
    pub(super) fn panel_tokens(&self, cx: &App) -> meniscus_core::theme::Tokens {
        let mut tokens = self.meniscus_tokens(cx);
        if !self.high_contrast && !self.reduce_transparency {
            tokens.set_compositor_blur(meniscus_core::theme::BlurCapability::Supported);
        }
        tokens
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

    /// A command button: a Meniscus pebble button with the command wired as
    /// its activation. `content` is the icon or label inside the face.
    pub(super) fn button(
        &self,
        command: Command,
        label: impl Into<SharedString>,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.button_with_focus(command, label, content, false, None, cx)
    }

    /// A single-icon command button rendered as a 1:1 circular Meniscus
    /// icon button.
    pub(super) fn icon_button(
        &self,
        command: Command,
        label: impl Into<SharedString>,
        content: impl IntoElement,
        cx: &Context<Self>,
    ) -> AnyElement {
        let button = self.button_with_focus(command, label, content, true, None, cx);
        if matches!(command, Command::Show(super::Popup::Menu)) {
            return div()
                .id("menu-tool")
                .flex()
                .flex_none()
                .aria_expanded(self.popup.is_some())
                .child(button)
                .into_any_element();
        }
        button
    }

    fn button_with_focus(
        &self,
        command: Command,
        label: impl Into<SharedString>,
        content: impl IntoElement,
        circle: bool,
        focus: Option<&FocusHandle>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tokens = self.meniscus_tokens(cx);
        let selected = self.button_toggle(command);
        let label: SharedString = label.into();
        let on_click = cx.listener(move |view, _, window, cx| view.execute(command, window, cx));
        let button = if circle {
            meniscus_ui::button::icon_button(
                format!("{command:?}"),
                label.clone(),
                content,
                selected,
                true,
                &tokens,
                on_click,
            )
            .into_any_element()
        } else {
            meniscus_ui::pebble::button(
                format!("{command:?}"),
                label.clone(),
                content,
                selected,
                true,
                &tokens,
                on_click,
            )
        };
        let Some(focus) = focus else {
            return button;
        };
        let radius = tokens.controls.target / 2.;
        // The wrapper owns the caller's focus handle. Give it the same role
        // and label so assistive technology announces the focused button
        // instead of falling back to the window.
        let wrapper = div()
            .id(ElementId::from(format!("{command:?}-focus")))
            .role(Role::Button)
            .aria_label(label)
            .when_some(selected, |wrapper, value| {
                wrapper.aria_toggled(if value { Toggled::True } else { Toggled::False })
            })
            .rounded_full()
            .track_focus(focus)
            .on_click(cx.listener(move |view, event: &ClickEvent, window, cx| {
                if event.is_keyboard() {
                    view.execute(command, window, cx);
                }
            }));
        meniscus_ui::controls::focus_ring(wrapper, radius, &tokens)
            .child(button)
            .into_any_element()
    }

    pub(super) fn tool(
        &self,
        command: Command,
        label: &'static str,
        icon: Icon,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        self.icon_button(command, label, icon.draw(16., ICON_INK), cx)
    }

    /// A tool button bound to an explicit focus handle, so a shortcut such as
    /// F6 can move keyboard focus onto it.
    pub(super) fn tool_focus(
        &self,
        command: Command,
        label: &'static str,
        icon: Icon,
        focus: &FocusHandle,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        self.button_with_focus(
            command,
            label,
            icon.draw(16., ICON_INK),
            true,
            Some(focus),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Background, CHROME_BASE_BLUR, CHROME_BASE_OPAQUE, CHROME_WASH_ALPHA, ERROR_WASH_ALPHA,
        FROST_GRADIENT_END, FROST_GRADIENT_START, FROST_WASH_ALPHA, Rgba, chrome_base, chrome_wash,
        error_wash, linear_color_stop, linear_gradient, mix, rgba,
    };

    fn alpha(colour: u32) -> f32 {
        (colour & 255) as f32 / 255.
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.002,
            "expected {expected}, got {actual}"
        );
    }

    fn solid_hex(background: Background) -> u32 {
        let colour = background.as_solid().expect("solid background");
        u32::from(Rgba::from(colour))
    }

    fn layer_over(top: u32, top_alpha: f32, bottom: u32) -> u32 {
        let channel = |shift: u32| {
            let top = ((top >> shift) & 255) as f32;
            let bottom = ((bottom >> shift) & 255) as f32;
            (top * top_alpha + bottom * (1. - top_alpha)).round() as u32
        };
        (channel(16) << 16) | (channel(8) << 8) | channel(0)
    }

    fn luminance(rgb: u32) -> f64 {
        let channel = |shift: u32| {
            let c = f64::from((rgb >> shift) & 255) / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn chrome_keeps_the_mock_layers_separate() {
        let accent = 0x3584e4;
        assert_eq!(solid_hex(chrome_base(false, true)), CHROME_BASE_BLUR);
        assert_eq!(
            solid_hex(chrome_base(false, false)),
            (CHROME_BASE_OPAQUE << 8) | 0xff
        );
        assert_eq!(solid_hex(chrome_base(true, true)), 0xffffffff);
        assert_close(alpha(CHROME_WASH_ALPHA), 0.14);
        assert_eq!(
            chrome_wash(accent),
            linear_gradient(
                135.,
                linear_color_stop(rgba((accent << 8) | CHROME_WASH_ALPHA), 0.),
                linear_color_stop(rgba(accent << 8), 0.75),
            )
        );
    }

    #[test]
    fn blurred_chrome_stack_reaches_the_mock_opacity() {
        let stack = |alphas: &[f32]| 1. - alphas.iter().fold(1., |a, &x| a * (1. - x));
        // Top-left corner: every layer is at its start stop.
        let top = stack(&[
            alpha(CHROME_BASE_BLUR),
            alpha(CHROME_WASH_ALPHA),
            alpha(FROST_GRADIENT_START),
            alpha(FROST_WASH_ALPHA),
        ]);
        assert!((0.67..=0.70).contains(&top), "top stack alpha {top}");
        // Far corner: both washes have faded out, gradient is at its end stop.
        let bottom = stack(&[alpha(CHROME_BASE_BLUR), alpha(FROST_GRADIENT_END)]);
        assert!(
            (0.50..=0.52).contains(&bottom),
            "bottom stack alpha {bottom}"
        );
    }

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

    #[test]
    fn the_error_wash_keeps_the_chrome_text_readable() {
        // The washed surface is the opaque chrome base with the accent wash
        // and the vermilion wash on top. The chrome ink is #22303b.
        let surface = layer_over(
            0xc23b22,
            alpha(ERROR_WASH_ALPHA),
            layer_over(0x3584e4, alpha(CHROME_WASH_ALPHA), CHROME_BASE_OPAQUE),
        );
        let ratio = contrast(0x22303b, surface);
        assert!(ratio >= 4.5, "chrome contrast {ratio}");
    }

    #[test]
    fn chrome_ink_stays_legible_for_extreme_accents() {
        for (ink, paper) in [
            (0x344351, mix(0xeef8fe, 0, 22)),
            (0x344351, mix(0xffffff, 0, 15)),
            (mix(0x172f42, 0xffffff, 25), 0xfffefc),
            (0x344351, 0xdbe3e9),
            (0x242424, 0xfaf9f6),
        ] {
            assert!(contrast(ink, paper) >= 4.5);
        }
    }
}
