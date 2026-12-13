use crate::ui;
use gpui_kit::{prelude::*, *};
use std::path::PathBuf;

pub fn open(cwd: PathBuf, cx: &mut App) {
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
        cx.new(|cx| ui::workspace(cwd, window, cx))
    }) {
        eprintln!("Could not open terminal window: {error}");
        if cx.windows().is_empty() {
            std::process::exit(1)
        }
    }
}
