use rterm::{theme, window};
use std::{env, path::PathBuf, process::ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let first = args.next();
    if first.as_deref().is_some_and(|a| a == "--help" || a == "-h") {
        println!("Usage: rterm [DIRECTORY]");
        return ExitCode::SUCCESS;
    }
    let cwd = first
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let Ok(cwd) = cwd.canonicalize() else {
        eprintln!("Cannot resolve the working directory");
        return ExitCode::FAILURE;
    };
    if args.next().is_some() || !cwd.is_dir() {
        eprintln!("Usage: rterm [DIRECTORY]");
        return ExitCode::FAILURE;
    }
    rterm::fonts::configured();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        theme::install(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        window::open(cwd, cx);
    });
    ExitCode::SUCCESS
}
