//! The quick terminal.
//!
//! The quick terminal is one pane in a window of its own. The command
//! line action `rterm --toggle` shows the window, hides it, or starts the
//! process that owns it. One session lives across the hide and show, so
//! the shell keeps its state.
//!
//! The owner of the quick terminal holds a lock file and a socket in the
//! runtime directory of the user. Another process sends a request to the
//! owner instead of opening a second window. The compositor owns the
//! placement of the window: rterm asks for a size inside the usable area
//! of the display and never changes a compositor setting.

use crate::{
    launch::LaunchSpec,
    pane::{Pane, PanePreferences},
    theme::Theme,
};
use gpui::{prelude::*, *};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::fs::OpenOptionsExt,
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

/// The part of the display that the quick terminal uses.
const HEIGHT_RATIO: f32 = 0.42;
/// The smallest height of the quick terminal, in logical pixels.
const MIN_HEIGHT: f32 = 180.;
/// The largest height of the quick terminal, in logical pixels.
const MAX_HEIGHT: f32 = 720.;
/// The smallest width of the quick terminal, in logical pixels.
const MIN_WIDTH: f32 = 320.;
/// The time of the opening movement, in seconds.
const OPEN: f32 = 0.16;
/// The time that a request waits for the socket of the owner.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The pause between two attempts to reach the socket of the owner.
const CONNECT_PAUSE: Duration = Duration::from_millis(20);

/// A request for the quick terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Show the quick terminal. The owner uses this for its first
    /// window. A request that arrives while the owner is still starting
    /// uses it too, so it cannot hide the window that is coming up.
    Show,
    /// Show the quick terminal when it is hidden. Hide it when it is
    /// visible.
    Toggle,
}

impl Request {
    /// The byte of the request on the socket.
    fn byte(self) -> u8 {
        match self {
            Self::Show => b's',
            Self::Toggle => b't',
        }
    }
}

/// The result of the command line action.
pub enum Action {
    /// Another process owns the quick terminal and handled the request.
    Handled,
    /// This process owns the quick terminal.
    Owned(Owner),
}

/// The files of the quick terminal in the runtime directory.
struct Paths {
    /// The lock file. The owner holds an exclusive lock on it.
    lock: PathBuf,
    /// The socket of the owner.
    socket: PathBuf,
}

impl Paths {
    /// The files of the quick terminal for the current user.
    fn new() -> io::Result<Self> {
        let dir = runtime_dir()?;
        Ok(Self {
            lock: dir.join("quick.lock"),
            socket: dir.join("quick.sock"),
        })
    }
}

/// The directory of the runtime files of the user.
///
/// The runtime directory of the session is preferred. A private
/// directory below the temporary directory is the fallback. Only the
/// user can reach the directory.
fn runtime_dir() -> io::Result<PathBuf> {
    if let Some(base) = std::env::var_os("XDG_RUNTIME_DIR")
        && !base.is_empty()
    {
        let dir = PathBuf::from(base).join("rterm");
        std::fs::create_dir_all(&dir)?;
        // Only the owner of the session reaches the directory.
        set_mode(&dir, 0o700)?;
        return Ok(dir);
    }
    let uid = crate::launch::effective_uid().unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("rterm-{uid}"));
    std::fs::create_dir_all(&dir)?;
    set_mode(&dir, 0o700)?;
    Ok(dir)
}

/// Sets the mode of a path.
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Takes the exclusive lock of the file.
///
/// The lock ends when the file is closed or the process ends. The
/// result is false when another process holds the lock.
fn try_lock(file: &File) -> io::Result<bool> {
    // SAFETY: The file descriptor stays open for the call.
    let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if result == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(code) if code == libc::EWOULDBLOCK || code == libc::EAGAIN => Ok(false),
        _ => Err(error),
    }
}

/// The owner of the quick terminal.
///
/// The owner holds the lock and the socket. The requests of the other
/// processes arrive through the channel.
pub struct Owner {
    /// The lock file. The lock lives as long as the process.
    _lock: File,
    /// The socket file. It is removed when the owner is dropped.
    socket: PathBuf,
    /// The sender of the requests. The owner uses it to ask itself for
    /// the first window.
    sender: async_channel::Sender<Request>,
    /// The requests that arrived from the other processes.
    requests: async_channel::Receiver<Request>,
}

impl Owner {
    /// Binds the socket of the quick terminal and starts the reader.
    fn bind(lock: File, paths: Paths) -> io::Result<Self> {
        // A socket file can stay behind when a process ends. The lock
        // says that no other process owns the quick terminal, so the
        // file is stale.
        let _ = std::fs::remove_file(&paths.socket);
        let listener = UnixListener::bind(&paths.socket)?;
        // Only the owner of the socket may ask for the window.
        set_mode(&paths.socket, 0o600)?;
        let (sender, requests) = async_channel::bounded(1);
        let reader = sender.clone();
        thread::spawn(move || listen(listener, reader));
        Ok(Self {
            _lock: lock,
            socket: paths.socket,
            sender,
            requests,
        })
    }

    /// The requests that arrived from the other processes.
    pub fn requests(&self) -> async_channel::Receiver<Request> {
        self.requests.clone()
    }

    /// Asks the owner itself for a request.
    ///
    /// The queue holds one request. A request that waits already opens
    /// the window, so the new request is dropped in that case.
    pub fn request(&self, request: Request) {
        let _ = self.sender.try_send(request);
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Reads the requests of the other processes.
///
/// The thread ends when the socket closes or when the process ends.
fn listen(listener: UnixListener, sender: async_channel::Sender<Request>) {
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut buffer = [0u8; 1];
        if stream.read_exact(&mut buffer).is_err() {
            continue;
        }
        let request = match buffer[0] {
            b's' => Request::Show,
            _ => Request::Toggle,
        };
        // The channel holds one request. A second request waits for the
        // reader.
        let _ = sender.send_blocking(request);
    }
}

/// Sends a request to the owner of the quick terminal.
fn send(path: &Path, request: Request) -> io::Result<()> {
    let mut stream = UnixStream::connect(path)?;
    stream.write_all(&[request.byte()])?;
    stream.flush()
}

/// Waits until the socket of the owner accepts a connection.
///
/// The owner binds the socket after it takes the lock. A request that
/// arrives in that gap must wait for the socket.
fn wait_for_socket(path: &Path, timeout: Duration) -> io::Result<()> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if UnixStream::connect(path).is_ok() {
            return Ok(());
        }
        thread::sleep(CONNECT_PAUSE);
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "the quick terminal did not answer",
    ))
}

/// Runs the command line action of the quick terminal.
///
/// The action asks a running quick terminal to show or hide. When no
/// instance owns the quick terminal, this process becomes the owner.
pub fn request() -> io::Result<Action> {
    let paths = Paths::new()?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(&paths.lock)?;
    // A lock file that came from an older run may have a wider mode.
    let _ = set_mode(&paths.lock, 0o600);
    if try_lock(&lock)? {
        return Ok(Action::Owned(Owner::bind(lock, paths)?));
    }
    // Another process owns the quick terminal. The request toggles the
    // window of that process.
    if send(&paths.socket, Request::Toggle).is_ok() {
        return Ok(Action::Handled);
    }
    // The owner holds the lock but has not bound the socket yet. Wait
    // for the socket, then ask for the window without hiding it.
    if wait_for_socket(&paths.socket, CONNECT_TIMEOUT).is_ok() {
        send(&paths.socket, Request::Show)?;
        return Ok(Action::Handled);
    }
    // The owner ended before it answered. The lock is free now, so
    // this process takes it and owns the quick terminal.
    if try_lock(&lock)? {
        return Ok(Action::Owned(Owner::bind(lock, paths)?));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "the quick terminal did not answer",
    ))
}

/// The quick terminal of the application.
///
/// The global keeps the session of the quick terminal. The window can
/// close and open again without ending the session.
pub struct Quick {
    /// The pane of the quick terminal. The pane owns the session, so it
    /// outlives the window.
    pane: Option<Entity<Pane>>,
    /// The window of the quick terminal and its root view.
    window: Option<(AnyWindowHandle, Entity<QuickView>)>,
    /// The launch of the session.
    spec: LaunchSpec,
    /// The preferences of the session.
    preferences: PanePreferences,
    /// The window that had the focus before the quick terminal opened.
    previous: Option<AnyWindowHandle>,
    /// The window that hides itself. The process stays alive, so the next
    /// request can show the window again. The identifier keeps a late
    /// close of an older window from the window that is open now.
    hiding: Option<WindowId>,
    /// The size of the window before it hid and the display area that gave
    /// it. The next show requests this size, so the layout that the
    /// compositor chose does not resize the session between the request and
    /// the new window. A different display area starts a new size.
    remembered: Option<RememberedSize>,
    /// True when the movement of the window must be instant.
    reduced: bool,
    /// Whether high-contrast chrome is requested.
    high_contrast: bool,
    /// Whether reduced transparency is requested.
    reduced_transparency: bool,
}

impl Global for Quick {}

impl Quick {
    /// Creates the quick terminal.
    pub fn new(
        spec: LaunchSpec,
        preferences: PanePreferences,
        reduced: bool,
        high_contrast: bool,
        reduced_transparency: bool,
    ) -> Self {
        Self {
            pane: None,
            window: None,
            spec,
            preferences,
            previous: None,
            hiding: None,
            remembered: None,
            reduced,
            high_contrast,
            reduced_transparency,
        }
    }

    /// Shows the quick terminal.
    ///
    /// The window opens with the session that the quick terminal keeps.
    /// The focus moves to the terminal.
    pub fn show(&mut self, cx: &mut App) {
        if self.window.is_some() {
            self.focus(cx);
            return;
        }
        // The window that has the focus gets it back when the quick
        // terminal hides. A window that hides itself is not a previous
        // window, so a late close cannot take the focus back to it.
        let active = cx.active_window();
        if let Some(handle) = active
            && Some(handle.window_id()) != self.hiding
        {
            self.previous = Some(handle);
        }
        let pane = self.pane.clone();
        let spec = self.spec.clone();
        let preferences = self.preferences.clone();
        let reduced = self.reduced;
        let high_contrast = self.high_contrast;
        let reduced_transparency = self.reduced_transparency;
        let options = window_options(cx, self.remembered);
        let opened = cx.open_window_sync(options, move |window, cx| {
            let pane = match pane {
                Some(pane) => {
                    // The pane keeps its session and its focus handle.
                    // The listeners of the focus follow the new window.
                    pane.update(cx, |pane, cx| pane.rebind_window(window, cx));
                    pane
                }
                None => cx.new(|cx| Pane::new_with_preferences(spec, preferences, window, cx)),
            };
            cx.new(|_cx| QuickView::new(pane, reduced, high_contrast, reduced_transparency))
        });
        match opened {
            Ok(handle) => {
                if let Ok(view) = handle.entity(cx) {
                    self.pane = Some(view.read(cx).pane().clone());
                    self.window = Some((*handle, view));
                    self.focus(cx);
                }
            }
            Err(error) => {
                eprintln!("rterm: cannot open the quick terminal: {error}");
                // The process has no window to show. It ends, so the
                // next request can start a fresh one.
                cx.quit();
            }
        }
    }

    /// Hides the quick terminal.
    ///
    /// The window closes. The session keeps running, so the next request
    /// shows the same shell. The result is the window to remove. The
    /// caller removes it after the global is released, so the close
    /// observer can read the global.
    fn hide(&mut self) -> Option<AnyWindowHandle> {
        let (handle, _) = self.window.take()?;
        // The window closes on purpose. The process stays alive.
        self.hiding = Some(handle.window_id());
        Some(handle)
    }

    /// Shows the quick terminal when it is hidden. Hides it when it is
    /// visible.
    ///
    /// The result is the window to remove when the terminal hides.
    fn toggle(&mut self, cx: &mut App) -> Option<AnyWindowHandle> {
        if self.window.is_some() {
            self.hide()
        } else {
            self.show(cx);
            None
        }
    }

    /// Moves the focus to the terminal of the quick terminal.
    fn focus(&self, cx: &mut App) {
        let Some(pane) = self.pane.clone() else {
            return;
        };
        let Some((handle, _)) = self.window.clone() else {
            return;
        };
        let focus = pane.read(cx).focus_handle();
        let _ = handle.update(cx, |_, window, cx| {
            focus.focus(window, cx);
        });
    }

    /// Handles the close of a window of the quick terminal.
    ///
    /// The window identifier separates the window that hides itself from a
    /// late close of an older window and from a close by the user. The
    /// result is true when the process stays alive. A close from the user
    /// ends the process. A late close of an older window leaves the open
    /// window and its focus unchanged.
    pub fn closed(cx: &mut App, window_id: WindowId) -> bool {
        if !cx.has_global::<Quick>() {
            return false;
        }
        let (alive, previous) = {
            let quick = cx.global_mut::<Quick>();
            if quick.hiding == Some(window_id) {
                quick.hiding = None;
                // A new window may own the focus by the time this close
                // arrives. It must not lose the focus to the old window.
                let current = quick.window.as_ref().map(|(handle, _)| handle.window_id());
                let previous = if current.is_some_and(|current| current != window_id) {
                    None
                } else {
                    quick.previous.take()
                };
                (true, previous)
            } else if quick
                .window
                .as_ref()
                .is_some_and(|(handle, _)| handle.window_id() == window_id)
            {
                quick.window = None;
                quick.previous = None;
                (false, None)
            } else {
                (true, None)
            }
        };
        // The window is gone. The focus goes back to the window that had
        // it before the quick terminal opened.
        if let Some(previous) = previous {
            let _ = previous.update(cx, |_, window, _| window.activate_window());
        }
        alive
    }
}

/// Handles a request of another process.
pub fn handle(request: Request, cx: &mut App) {
    if !cx.has_global::<Quick>() {
        return;
    }
    let close = cx.update_global::<Quick, _>(|quick, cx| match request {
        Request::Show => {
            quick.show(cx);
            None
        }
        Request::Toggle => quick.toggle(cx),
    });
    // Remove the window after the global is released. The close observer
    // reads the global, and a lease would hide it.
    if let Some(handle) = close {
        // Remember the size that the compositor gave the window. The next
        // show requests it, so a tiling or a window rule keeps the session
        // at one size instead of resizing it twice on every show.
        let remembered = handle
            .update(cx, |_, window, cx| {
                let size = window.bounds().size;
                window.display(cx).map(|display| RememberedSize {
                    area: display.visible_bounds(),
                    size,
                })
            })
            .ok()
            .flatten();
        if let Some(remembered) = remembered
            && cx.has_global::<Quick>()
        {
            cx.global_mut::<Quick>().remembered = Some(remembered);
        }
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
}

/// Starts the quick terminal of the process.
///
/// The process owns the quick terminal. Every request of another process
/// shows or hides the window. The process stays alive without a window,
/// so the session survives the hide.
pub fn start(
    owner: Owner,
    spec: LaunchSpec,
    preferences: PanePreferences,
    reduced: bool,
    high_contrast: bool,
    reduced_transparency: bool,
    cx: &mut App,
) {
    cx.set_global(Quick::new(
        spec,
        preferences,
        reduced,
        high_contrast,
        reduced_transparency,
    ));
    let requests = owner.requests();
    // The first request asks for the window. It waits in the same queue
    // as the requests of the other processes, so the order of the
    // presses decides the order of the actions.
    owner.request(Request::Show);
    cx.spawn(async move |cx| {
        // The owner stays alive as long as the process runs. The socket
        // and the lock end with it.
        let _owner = owner;
        while let Ok(request) = requests.recv().await {
            cx.update(|cx| handle(request, cx));
        }
    })
    .detach();
}

/// The root view of the quick terminal window.
///
/// The view draws the pane and moves it down while the window opens.
/// The movement is instant when the motion is reduced.
pub struct QuickView {
    /// The pane of the quick terminal.
    pane: Entity<Pane>,
    /// Whether motion is reduced for this window.
    reduced: bool,
    /// Whether high-contrast chrome is requested.
    high_contrast: bool,
    /// Whether reduced transparency is requested.
    reduced_transparency: bool,
    /// The time the window opened.
    opened: Option<Instant>,
}

impl QuickView {
    /// Creates the root view of the quick terminal.
    fn new(
        pane: Entity<Pane>,
        reduced: bool,
        high_contrast: bool,
        reduced_transparency: bool,
    ) -> Self {
        let opened = if reduced { None } else { Some(Instant::now()) };
        Self {
            pane,
            reduced,
            high_contrast,
            reduced_transparency,
            opened,
        }
    }

    /// The pane of the quick terminal.
    pub fn pane(&self) -> &Entity<Pane> {
        &self.pane
    }
}

impl Render for QuickView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The pane moves down while the window opens. The size of the
        // pane never changes, so the session keeps its size.
        let offset = match self.opened {
            Some(started) => {
                let elapsed = started.elapsed().as_secs_f32() / OPEN;
                if elapsed >= 1. {
                    self.opened = None;
                    0.
                } else {
                    let height = f32::from(window.viewport_size().height);
                    -(1. - elapsed) * height
                }
            }
            None => 0.,
        };
        if self.opened.is_some() {
            window.request_animation_frame();
        }
        let theme = cx.global::<Theme>();
        let mut flags = theme.flags;
        flags.reduced_motion |= self.reduced;
        flags.high_contrast |= self.high_contrast;
        flags.reduced_transparency |= self.reduced_transparency;
        let tokens = crate::theme::meniscus_tokens_with_flags(
            theme.accent,
            flags,
            crate::theme::blur_capability(theme.blur),
        );
        meniscus_ui::compositor::configure_window(window, &tokens, true);
        let content = div().relative().size_full().overflow_hidden().child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(offset))
                .h_full()
                .child(self.pane.clone()),
        );
        meniscus_ui::panel::window_shell("quick-terminal", content, &tokens).into_any_element()
    }
}

/// The size of a hidden quick terminal window.
///
/// The compositor owns the size of the window. The next show asks for the
/// same size, so the session keeps its grid and the shell gets no resize
/// signal while the window comes back.
#[derive(Clone, Copy)]
struct RememberedSize {
    /// The usable area of the display that gave the window its size.
    area: Bounds<Pixels>,
    /// The size that the compositor gave the window.
    size: Size<Pixels>,
}

/// The options of the quick terminal window.
///
/// The window asks for the full width of the usable area of the display
/// and a part of its height. The compositor owns the placement: it can
/// move the window or shrink it.
fn window_options(cx: &mut App, remembered: Option<RememberedSize>) -> WindowOptions {
    WindowOptions {
        app_id: Some("rterm".into()),
        titlebar: None,
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
        window_bounds: Some(WindowBounds::Windowed(quick_bounds(cx, remembered))),
        ..Default::default()
    }
}

/// The bounds of the quick terminal window.
///
/// The window uses the usable area of the display. The usable area
/// leaves out the panels of the compositor. The window asks for the top
/// of that area.
fn quick_bounds(cx: &mut App, remembered: Option<RememberedSize>) -> Bounds<Pixels> {
    let Some(area) = display_bounds(cx) else {
        return Bounds::new(
            point(px(0.), px(0.)),
            remembered
                .map(|remembered| remembered.size)
                .unwrap_or_else(|| size(px(960.), px(420.))),
        );
    };
    let requested = match remembered {
        // The same display area keeps the size that the compositor chose.
        Some(remembered) if remembered.area.size == area.size => remembered.size,
        // Another display area starts a new size.
        _ => size(area.size.width, px(height(f32::from(area.size.height)))),
    };
    Bounds::new(area.origin, requested)
}

/// The usable area of the display that the quick terminal opens on.
///
/// The platform names a primary display on some systems. Wayland does
/// not name one, so the display of the active window is used there, or
/// the first connected display when no window has the focus.
fn display_bounds(cx: &mut App) -> Option<Bounds<Pixels>> {
    if let Some(display) = cx.primary_display() {
        return Some(display.visible_bounds());
    }
    if let Some(handle) = cx.active_window()
        && let Ok(Some(display)) = handle.update(cx, |_, window, cx| window.display(cx))
    {
        return Some(display.visible_bounds());
    }
    cx.displays()
        .first()
        .map(|display| display.visible_bounds())
}

/// The height of the quick terminal for a usable area.
///
/// The window takes a part of the height of the display. The height
/// never leaves the usable area.
fn height(area: f32) -> f32 {
    (area * HEIGHT_RATIO).clamp(MIN_HEIGHT.min(area), MAX_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::{MAX_HEIGHT, Request, height};

    #[test]
    fn the_request_bytes_are_distinct() {
        assert_ne!(Request::Show.byte(), Request::Toggle.byte());
    }

    #[test]
    fn the_height_stays_inside_the_usable_area() {
        // A small display keeps its own height.
        assert_eq!(height(120.), 120.);
        // A large display uses a part of its height.
        assert_eq!(height(1000.), 420.);
        // The height never grows past the limit.
        assert_eq!(height(4000.), MAX_HEIGHT);
        for area in [120., 400., 800., 1600., 4000.] {
            assert!(height(area) <= area);
            assert!(height(area) > 0.);
        }
    }
}
