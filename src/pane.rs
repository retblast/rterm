//! Embeddable terminal. All session work runs outside the GPUI executor.
mod grid;
mod ime;
use crate::{
    core::{
        CommandStatus, Direction, Palette, SearchDirection, SearchOptions, Session, SessionOptions,
        Snapshot,
    },
    launch::{
        LaunchSpec, LaunchTarget, ResolveContext, ResolvedLaunch, TargetEvidence, TargetLayer,
    },
    settings::{FONT_SIZE_MAX, FONT_SIZE_MIN},
};
use gpui::{prelude::*, *};
use grid::{Geometry, ImageTexture, Position, Selection};
use std::{
    cell::RefCell,
    collections::HashMap,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

// Kit dispatches root actions before key-down listeners. Suppress only those
// bindings where the pane or a popup owns the keys, including embedded panes.
struct TerminalBindings;
impl Global for TerminalBindings {}

/// The look of one pane when it starts.
///
/// The palette and the scrollback budgets belong to the session. A
/// later settings change applies to the next session. It never
/// truncates the history of a running session.
#[derive(Clone, Debug, PartialEq)]
pub struct PanePreferences {
    /// The session colours.
    pub palette: Palette,
    /// The maximum number of scrollback lines.
    pub scrollback_lines: usize,
    /// The maximum number of scrollback bytes.
    pub scrollback_bytes: usize,
    /// The terminal font size in points.
    pub font_size: f32,
    /// The global terminal font alias. The pane resolves it off-thread.
    pub font_family: String,
    /// Use the default directory when the directory of the pane no
    /// longer exists. This keeps a new tab usable after the directory
    /// of the source pane was removed.
    pub directory_fallback: bool,
    /// Use the default shell when a restored profile program no longer
    /// exists. The fallback starts a fresh local session.
    pub launch_fallback: bool,
}

impl Default for PanePreferences {
    fn default() -> Self {
        let options = SessionOptions::default();
        Self {
            palette: options.palette,
            scrollback_lines: options.scrollback_lines,
            scrollback_bytes: options.scrollback_bytes,
            font_size: 15.0,
            font_family: "monospace".into(),
            directory_fallback: false,
            launch_fallback: false,
        }
    }
}

/// An action that waits for the user to confirm it.
///
/// The terminal never opens a link or inserts text from outside the
/// session without a deliberate step. The panel shows the exact
/// destination or the exact text.
#[derive(Clone, Debug)]
enum Pending {
    /// Open a link after the user confirms the destination.
    Link(String),
    /// Insert text after the user reviews it.
    Insert(String),
}

pub struct Pane {
    focus: FocusHandle,
    _focus_listener: Option<Subscription>,
    _blur_listener: Option<Subscription>,
    _activation_listener: Option<Subscription>,
    focused: bool,
    session: Option<Session>,
    snapshot: Option<Arc<Snapshot>>,
    directory: PathBuf,
    launch: Option<ResolvedLaunch>,
    spec: LaunchSpec,
    target: LaunchTarget,
    evidence: TargetEvidence,
    local_uid: Option<u32>,
    error: Option<String>,
    /// The last failure shown in the status strip.
    notice: Option<String>,
    /// The destination of the link under the pointer.
    hover_link: Option<String>,
    /// A confirmation that waits for the user.
    pending: Option<Pending>,
    font: Font,
    font_size: i32,
    base_font_size: i32,
    geometry: Geometry,
    bounds: Option<Bounds<Pixels>>,
    selection: Option<Selection>,
    retain_selection_on_resize: bool,
    dragging: bool,
    reported: Option<MouseButton>,
    preedit: String,
    wheel: f32,
    /// Displayed wheel position during an easing animation.
    wheel_from: f32,
    /// Target wheel position for the current easing animation.
    wheel_target: f32,
    /// When the current wheel easing animation started.
    wheel_started: Option<Instant>,
    /// Last scroll position, for applying eased lines from render.
    last_scroll_position: Point<Pixels>,
    /// Whether the last scroll event used Shift (local scroll).
    last_scroll_shift: bool,
    /// The textures of the images of the session.
    images: RefCell<HashMap<u32, ImageTexture>>,
    /// Cached git branch of the session directory.
    git: crate::git::Watcher,
    /// Whether pane bound transitions snap at once instead of easing.
    reduce_motion: bool,
}

impl Pane {
    fn clamp_font_size(size: f32) -> i32 {
        (size.round() as i32).clamp(FONT_SIZE_MIN.round() as i32, FONT_SIZE_MAX.round() as i32)
    }

    /// Creates a pane with the built-in session preferences.
    pub fn new(spec: LaunchSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_with_preferences(spec, PanePreferences::default(), window, cx)
    }

    /// Creates a pane with explicit session preferences.
    pub fn new_with_preferences(
        spec: LaunchSpec,
        preferences: PanePreferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        if !cx.has_global::<TerminalBindings>() {
            cx.bind_keys([
                KeyBinding::new("tab", NoAction {}, Some("RtermGrid || RtermPopup")),
                KeyBinding::new("shift-tab", NoAction {}, Some("RtermGrid || RtermPopup")),
                KeyBinding::new("ctrl-c", NoAction {}, Some("RtermGrid")),
            ]);
            cx.set_global(TerminalBindings);
        }
        let directory = spec.cwd.clone().unwrap_or_default();
        let target = spec.target.clone();
        let local_uid = crate::launch::effective_uid();
        let initial_evidence = if target.is_local() {
            TargetEvidence::Verified { local_uid }
        } else {
            TargetEvidence::Configured
        };
        let base_font_size = Self::clamp_font_size(spec.font_size.unwrap_or(preferences.font_size));
        // The global font is already resolved. A profile may name a
        // different family, which needs a Fontconfig lookup. That
        // lookup runs on the background executor.
        let font_alias = spec.font_family.clone();
        let global_font_alias = preferences.font_family.clone();
        let default_font = crate::fonts::configured().grid.clone();
        let focus = cx.focus_handle();
        let focus_listener = cx.on_focus(&focus, window, Self::focus_changed);
        let blur_listener = cx.on_blur(&focus, window, Self::focus_changed);
        let activation_listener = cx.observe_window_activation(window, Self::focus_changed);
        let launch_spec = spec.clone();
        let options = SessionOptions {
            palette: preferences.palette,
            scrollback_lines: preferences.scrollback_lines,
            scrollback_bytes: preferences.scrollback_bytes,
        };
        let directory_fallback = preferences.directory_fallback;
        let launch_fallback = preferences.launch_fallback;
        let start = cx.background_spawn({
            let default_font = default_font.clone();
            async move {
                let context = ResolveContext::from_process_env();
                let launch = match launch_spec.resolve(&context) {
                    Ok(launch) => launch,
                    Err(error) => {
                        // The directory of a live pane may be gone. The
                        // fallback starts in the default directory.
                        let mut fallback = launch_spec.clone();
                        fallback.cwd = None;
                        match fallback.resolve(&context) {
                            Ok(launch) if directory_fallback && launch_spec.target.is_local() => {
                                launch
                            }
                            Err(_) if launch_fallback && launch_spec.target.is_local() => {
                                // A restored profile may name a program that
                                // was removed. Start the default shell instead.
                                // Keep a valid saved directory. If that
                                // directory also disappeared, retry from the
                                // default launch directory.
                                let shell = crate::layout::default_shell_fallback(&launch_spec);
                                match shell.resolve(&context) {
                                    Ok(launch) => launch,
                                    Err(_) => {
                                        let shell =
                                            crate::layout::default_shell_fallback(&fallback);
                                        match shell.resolve(&context) {
                                            Ok(launch) => launch,
                                            Err(_) => return Err(error.to_string()),
                                        }
                                    }
                                }
                            }
                            _ => return Err(error.to_string()),
                        }
                    }
                };
                let family = match &font_alias {
                    Some(alias) => crate::fonts::resolve(alias),
                    None if crate::fonts::is_configured() => default_font,
                    None => crate::fonts::resolve(&global_font_alias),
                };
                let evidence = if launch.target.is_local() {
                    TargetEvidence::Verified { local_uid }
                } else {
                    let path_search = launch
                        .env
                        .get(&std::ffi::OsString::from("PATH"))
                        .map(std::ffi::OsString::as_os_str)
                        .or(context.path_search.as_deref());
                    match crate::launch::verify_target(
                        launch.target.layers(),
                        Duration::from_secs(3),
                        path_search,
                        &launch.cwd,
                    ) {
                        crate::launch::TargetVerification::Verified => {
                            TargetEvidence::Verified { local_uid }
                        }
                        crate::launch::TargetVerification::Failed(_) => TargetEvidence::Configured,
                    }
                };
                let session = Session::spawn_command_with(launch.command(), 80, 24, &options)
                    .map_err(|error| error.to_string())?;
                Ok::<_, String>((session, launch, family, evidence))
            }
        });
        cx.spawn(async move |this, cx| {
            let (session, launch, family, evidence) = match start.await {
                Ok(started) => started,
                Err(error) => {
                    let _ = this.update(cx, |pane, cx| {
                        pane.error = Some(error);
                        cx.notify()
                    });
                    return;
                }
            };
            let changed = session.changed.clone();
            if this
                .update(cx, |pane, cx| {
                    pane.geometry.resize(&session);
                    pane.snapshot = Some(session.snapshot());
                    pane.directory = launch.cwd.clone();
                    pane.target = launch.target.clone();
                    pane.evidence = evidence;
                    pane.launch = Some(launch);
                    pane.session = Some(session);
                    pane.font = crate::fonts::grid_font(family);
                    cx.notify()
                })
                .is_err()
            {
                return;
            }
            while changed.recv().await.is_ok() {
                if this
                    .update(cx, |pane, cx| {
                        let next = pane.session.as_ref().map(Session::snapshot);
                        if let (Some(old), Some(new)) = (pane.snapshot.as_ref(), next.as_ref()) {
                            if old.alternate != new.alternate {
                                pane.selection = None;
                            } else if old.scroll_offset != new.scroll_offset {
                                let delta = old.scroll_offset as isize - new.scroll_offset as isize;
                                pane.selection = pane.selection.map(|sel| sel.shift(delta));
                            }
                        }
                        pane.snapshot = next;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            focus,
            _focus_listener: Some(focus_listener),
            _blur_listener: Some(blur_listener),
            _activation_listener: Some(activation_listener),
            focused: false,
            session: None,
            snapshot: None,
            directory,
            launch: None,
            spec,
            target,
            evidence: initial_evidence,
            local_uid,
            error: None,
            notice: None,
            hover_link: None,
            pending: None,
            font: crate::fonts::grid_font(default_font.clone()),
            font_size: base_font_size,
            base_font_size,
            geometry: Geometry::default(),
            bounds: None,
            selection: None,
            reduce_motion: false,
            retain_selection_on_resize: false,
            dragging: false,
            reported: None,
            preedit: String::new(),
            wheel: 0.,
            wheel_from: 0.,
            wheel_target: 0.,
            wheel_started: None,
            last_scroll_position: Point::default(),
            last_scroll_shift: false,
            images: RefCell::new(HashMap::new()),
            git: crate::git::Watcher::new(),
        }
    }

    /// The focus handle of the terminal.
    ///
    /// The quick terminal uses the handle to move the focus after the
    /// window opens again.
    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Release the textures of the images of the session.
    ///
    /// The app owns the textures of the windows. They are released when
    /// the pane goes away, so a closed pane does not keep the pixels of
    /// an image alive.
    pub fn release_images(&mut self, cx: &mut App) {
        let mut images = self.images.borrow_mut();
        for (_, texture) in images.drain() {
            cx.drop_image(texture.image, None);
        }
    }

    fn focus_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.is_focused(window) && window.is_window_active();
        if self.focused != focused {
            self.focused = focused;
            if let Some(session) = &self.session {
                session.focus(focused);
            }
        }
        cx.notify();
    }

    /// Rebinds the pane focus listeners to a new window.
    ///
    /// The pane entity and its terminal session stay alive during a
    /// workspace transfer. Only the window-specific focus subscriptions
    /// need to move with the pane.
    pub(crate) fn rebind_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._focus_listener = None;
        self._blur_listener = None;
        self._activation_listener = None;
        if self.focused {
            self.focused = false;
            if let Some(session) = &self.session {
                session.focus(false);
            }
        }
        self._focus_listener = Some(cx.on_focus(&self.focus, window, Self::focus_changed));
        self._blur_listener = Some(cx.on_blur(&self.focus, window, Self::focus_changed));
        self._activation_listener = Some(cx.observe_window_activation(window, Self::focus_changed));
        // The destination may use a different grid size. Keep the selection
        // for that first layout pass so a live group transfer preserves it.
        self.retain_selection_on_resize = true;
        cx.notify();
    }

    pub fn cwd(&self) -> PathBuf {
        self.snapshot
            .as_ref()
            .and_then(|s| s.cwd.clone())
            .unwrap_or_else(|| self.directory.clone())
    }

    /// Returns the launch profile reference for this pane.
    pub fn profile_name(&self) -> Option<&str> {
        self.spec.profile_name.as_deref()
    }

    /// Returns the configured target for this pane.
    pub fn target(&self) -> &LaunchTarget {
        &self.target
    }

    /// Returns true when the payload runs directly on this host.
    pub fn target_is_local(&self) -> bool {
        self.target.is_local()
    }

    /// Returns the current target evidence.
    ///
    /// A remote or container session that ended no longer has live
    /// evidence. The configured destination remains visible.
    pub fn target_evidence(&self) -> TargetEvidence {
        target_evidence_for(
            &self.target,
            self.evidence,
            self.snapshot
                .as_ref()
                .is_some_and(|frame| frame.exited || frame.error.is_some()),
        )
    }

    /// Returns the effective user ID of the local launcher, when known.
    pub fn local_uid(&self) -> Option<u32> {
        self.local_uid
    }

    /// Returns the identity shown in the status strip.
    pub fn context_label(&self) -> String {
        context_label_for(&self.target, self.target_evidence(), self.local_uid)
    }

    /// Returns the verified context tint for this pane.
    ///
    /// Local root has priority over SSH. SSH has priority over a
    /// container. A configured but unverified target has no context
    /// tint.
    pub fn context_tint(&self) -> Option<u32> {
        context_tint_for(&self.target, self.target_evidence(), self.local_uid)
    }
    /// Returns the branch of the repository that contains the working
    /// directory of the session, when the session is inside one. The
    /// result is cached and refreshed at a low rate.
    pub(crate) fn git_branch(&self) -> Option<crate::git::Branch> {
        if !self.target_is_local() {
            // The cwd comes from the far side of a container or SSH
            // hop. The local filesystem cannot answer for it.
            return None;
        }
        self.git.branch(&self.cwd())
    }

    pub fn title(&self) -> String {
        self.snapshot
            .as_ref()
            .map(|s| s.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let cwd = self.cwd();
                cwd.file_name()
                    .unwrap_or(cwd.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
    }
    pub(crate) fn frame(&self) -> Option<&Snapshot> {
        self.snapshot.as_deref()
    }
    pub fn status(&self) -> String {
        if let Some(error) = &self.notice {
            return error.clone();
        }
        let Some(frame) = &self.snapshot else {
            return self.error.clone().unwrap_or_else(|| "Starting…".into());
        };
        if let Some(error) = &frame.error {
            return error.clone();
        }
        let rows = frame.lines.len();
        let cols = frame.lines.first().map_or(0, |r| r.len());
        format!("{}  ·  {cols} × {rows}", self.cwd().display())
    }
    pub fn exited(&self) -> bool {
        self.error.is_some() || self.snapshot.as_ref().is_some_and(|s| s.exited)
    }
    /// True only when a started shell session ended on its own.
    ///
    /// A launch error keeps its pane open so the footer can show the
    /// reason. Only an ended session closes its pane.
    pub fn session_ended(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.exited)
    }
    pub fn busy(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.busy && !s.exited)
    }
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let (Some(range), Some(frame)) = (self.selection, &self.snapshot) {
            let text = range.text(frame);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
        }
    }
    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
            return;
        };
        // Text with a line break or a control character can act on a
        // program that reads raw input. The user reviews it first.
        if crate::links::dangerous(&text) {
            self.pending = Some(Pending::Insert(text));
            // The review needs the keyboard, so the pane takes the focus.
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.insert_text(text, cx);
    }
    /// Returns the destination of the link under a cell.
    fn link_at(&self, pos: Position) -> Option<&str> {
        let frame = self.snapshot.as_ref()?;
        let row = frame.lines.get(pos.row)?;
        let cell = row.get(pos.col)?;
        cell.link.as_deref()
    }
    /// Waits for the user to confirm a link destination.
    ///
    /// The destination is checked again, because the session output is
    /// untrusted. The panel shows the real destination, not the text that
    /// the program printed.
    fn request_link(&mut self, uri: String, cx: &mut Context<Self>) {
        let allowed = crate::links::destination(&uri).map(str::to_owned);
        let Some(uri) = allowed else {
            self.notice = Some("The link destination is not allowed.".into());
            cx.notify();
            return;
        };
        self.pending = Some(Pending::Link(uri));
        cx.notify();
    }
    /// Runs the confirmation that waits for the user.
    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match pending {
            Pending::Link(uri) => self.open_link(uri, cx),
            Pending::Insert(text) => self.insert_text(text, cx),
        }
        cx.notify();
    }
    /// Opens a link destination with the desktop opener.
    ///
    /// The opener runs outside the UI thread. It receives one argument,
    /// so no shell can run it.
    fn open_link(&mut self, uri: String, cx: &mut Context<Self>) {
        self.notice = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { crate::links::open(&uri) })
                .await;
            let _ = this.update(cx, |pane, cx| {
                pane.notice = result.err().map(|error| error.to_string());
                cx.notify();
            });
        })
        .detach();
    }
    /// Inserts text into the session as a paste.
    ///
    /// The text never reaches the shell as a command. The session encodes
    /// it as a bracketed paste.
    fn insert_text(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.paste(text);
            self.selection = None;
            cx.notify();
        }
    }
    /// Handles files that were dropped on the terminal.
    ///
    /// The paths become literal shell arguments. The text is pasted into
    /// the session, so it never runs as a command. Text with a control
    /// character waits for a review first.
    fn drop_paths(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let local = self.target_is_local();
        let files: Vec<PathBuf> = paths.paths().to_vec();
        let Some(text) = crate::links::drop_text(&files, local) else {
            if !local {
                self.notice = Some("Files cannot be dropped into a remote session.".into());
                cx.notify();
            }
            return;
        };
        if crate::links::dangerous(&text) {
            self.pending = Some(Pending::Insert(text));
            // The review needs the keyboard, so the pane takes the focus.
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        self.insert_text(text, cx);
    }
    pub fn zoom(&mut self, delta: i32, cx: &mut Context<Self>) {
        self.font_size = if delta == 0 {
            self.base_font_size
        } else {
            (self.font_size + delta)
                .clamp(FONT_SIZE_MIN.round() as i32, FONT_SIZE_MAX.round() as i32)
        };
        cx.notify()
    }

    /// Applies a stored font size to a running pane.
    ///
    /// The zoom offset stays. The zoom reset returns to this size.
    pub fn set_font_size(&mut self, size: f32, cx: &mut Context<Self>) {
        // A profile or launch override has a higher precedence than the
        // global font size. It keeps its value when the global setting
        // changes.
        let overridden = self
            .spec
            .font_size
            .or_else(|| self.launch.as_ref().and_then(|launch| launch.font_size));
        if overridden.is_some() {
            return;
        }
        let base = Self::clamp_font_size(size);
        let offset = self.font_size - self.base_font_size;
        self.base_font_size = base;
        self.font_size =
            (base + offset).clamp(FONT_SIZE_MIN.round() as i32, FONT_SIZE_MAX.round() as i32);
        cx.notify()
    }

    /// Sets whether pane bound transitions snap at once instead of easing.
    ///
    /// Applied live from the reduced motion preference.
    pub(crate) fn set_reduce_motion(&mut self, value: bool) {
        self.reduce_motion = value;
    }

    /// Returns the launch specification for a new tab or split next to
    /// this pane. A live directory replaces the stored launch directory.
    pub fn new_tab_spec(&self, live_cwd: Option<&Path>) -> LaunchSpec {
        match &self.launch {
            Some(launch) => launch.new_tab_spec(live_cwd),
            None => self.spec.inherit_for_new_tab(live_cwd),
        }
    }
    /// Starts or continues a search in this pane. A changed query or mode
    /// starts a new scan. The same query walks to the next result.
    pub fn search(
        &mut self,
        query: String,
        options: SearchOptions,
        direction: SearchDirection,
        cx: &mut Context<Self>,
    ) {
        self.selection = None;
        if let Some(session) = &self.session {
            session.search(query, options, direction);
        }
        cx.notify()
    }
    /// Returns the rejected search pattern, if the last pattern did not
    /// compile.
    pub fn search_error(&self) -> Option<String> {
        self.snapshot
            .as_ref()
            .and_then(|frame| frame.search_error.clone())
    }
    /// Exports the scrollback to a private temporary file and opens it in
    /// the editor named by `VISUAL` or `EDITOR`. The file is removed after
    /// the editor exits. The request is explicit; nothing is written until
    /// this method runs.
    pub fn export_scrollback(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let receiver = session.export_scrollback();
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let text = match receiver.recv().await {
                Ok(Some(text)) => text,
                Ok(None) => {
                    let _ = this.update(cx, |pane, cx| {
                        pane.notice = Some("Could not read the scrollback.".into());
                        cx.notify();
                    });
                    return;
                }
                Err(_) => return,
            };
            // The file write and the editor start stay off the GPUI thread.
            let result = cx.background_spawn(async move { export_text(&text) }).await;
            let _ = this.update(cx, |pane, cx| {
                pane.notice = result.err().map(|error| error.to_string());
                cx.notify();
            });
        })
        .detach();
    }
    /// Copy the output of the last command. The worker owns the terminal
    /// and answers with the text. None means the history is gone.
    pub fn copy_output(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let receiver = session.copy_output();
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| match receiver.recv().await {
            Ok(Some(output)) if !output.text.is_empty() => {
                let partial = output.partial;
                let _ = this.update(cx, |pane, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(output.text));
                    if partial {
                        pane.notice = Some("Copied the part still in the scrollback.".into());
                        cx.notify();
                    }
                });
            }
            Ok(Some(_)) => {
                let _ = this.update(cx, |pane, cx| {
                    pane.notice = Some("The last command printed nothing.".into());
                    cx.notify();
                });
            }
            Ok(None) => {
                let _ = this.update(cx, |pane, cx| {
                    pane.notice = Some("The last output is no longer in the scrollback.".into());
                    cx.notify();
                });
            }
            Err(_) => {}
        })
        .detach();
    }
    /// Select the output of the last command. The worker moves the viewport
    /// to the output and answers with the selected rows.
    pub fn select_output(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.session else { return };
        let receiver = session.select_output();
        self.notice = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = receiver.recv().await;
            if let Ok(Some(selection)) = &result {
                let selection = *selection;
                let _ = this.update(cx, |pane, cx| {
                    let cols = pane
                        .snapshot
                        .as_ref()
                        .and_then(|frame| frame.lines.first())
                        .map_or(0, |line| line.len());
                    let rows = pane.snapshot.as_ref().map_or(0, |frame| frame.lines.len());
                    let end_col = if selection.last >= rows {
                        cols
                    } else {
                        selection.end_col
                    };
                    let last = selection.last.min(rows.saturating_sub(1));
                    pane.selection = Some(Selection::new(
                        Position {
                            row: selection.first,
                            col: selection.col.min(cols.saturating_sub(1)),
                        },
                        Position {
                            row: last,
                            col: end_col.min(cols.saturating_sub(1)),
                        },
                    ));
                    if selection.partial {
                        pane.notice = Some("Selected the part still in the scrollback.".into());
                    }
                    cx.notify();
                });
                return;
            }
            if matches!(result, Ok(None)) {
                let _ = this.update(cx, |pane, cx| {
                    pane.notice = Some(
                        "Last output is unavailable — it may have scrolled past the scrollback."
                            .into(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }
    /// Move the viewport to the previous or next prompt.
    pub fn jump_prompt(&mut self, direction: Direction, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.jump_prompt(direction);
        }
        cx.notify()
    }
    /// True when this pane holds the focus of an active window.
    pub fn is_focused(&self) -> bool {
        self.focused
    }
    /// Stable identity of the session behind this pane.
    pub fn session_id(&self) -> Option<u64> {
        self.snapshot.as_ref().map(|frame| frame.command.session)
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let m = k.modifiers;
        if m.platform {
            return;
        }
        // A pending confirmation owns the keys. Nothing reaches the shell
        // until the user accepts or cancels it.
        if self.pending.is_some() {
            match k.key.as_str() {
                "enter" if !m.control && !m.alt => self.confirm(cx),
                "escape" => {
                    self.pending = None;
                    cx.notify();
                }
                _ => {}
            }
            cx.stop_propagation();
            window.prevent_default();
            return;
        }
        if let Some(session) = &self.session {
            if m.shift
                && !m.control
                && !m.alt
                && !self.frame().is_some_and(|f| f.alternate)
                && matches!(k.key.as_str(), "pageup" | "pagedown")
            {
                let rows = self.geometry.rows.max(1) as i32;
                session.scroll(if k.key == "pageup" { -rows } else { rows });
            } else {
                session.key(&k.key, k.key_char.as_deref(), m.control, m.alt, m.shift);
                if self.selection.take().is_some() {
                    cx.notify()
                }
            }
            cx.stop_propagation();
            window.prevent_default();
        }
    }
    fn mouse(&self, pos: Position, button: u8, action: u8, shift: bool) -> bool {
        if !shift
            && self.snapshot.as_ref().is_some_and(|s| s.mouse_tracking)
            && let Some(session) = &self.session
        {
            session.mouse(pos.col as u16, pos.row as u16, button, action);
            true
        } else {
            false
        }
    }
    fn down(&mut self, e: &MouseDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(w, cx);
        let p = self.geometry.position(e.position);
        // A control click opens a link. The application mouse mode does
        // not see that click, because the link action is deliberate.
        let link = if e.button == MouseButton::Left && e.modifiers.control {
            self.link_at(p).map(str::to_owned)
        } else {
            None
        };
        if let Some(uri) = link {
            self.request_link(uri, cx);
            return;
        }
        if self.mouse(p, button(e.button), 0, e.modifiers.shift) {
            self.reported = Some(e.button);
        } else if e.button == MouseButton::Left {
            self.dragging = true;
            self.selection = match (&self.snapshot, e.click_count) {
                (Some(s), 2..) => Selection::expand(s, p, e.click_count >= 3),
                _ => None,
            };
            self.geometry.anchor = p;
        }
        cx.notify()
    }
    fn up(&mut self, e: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if self.reported == Some(e.button) {
            self.reported = None;
            self.mouse(
                self.geometry.position(e.position),
                button(e.button),
                1,
                false,
            );
        }
        self.dragging = false;
    }
    fn motion(&mut self, e: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let p = self.geometry.position(e.position);
        if self.dragging && e.pressed_button == Some(MouseButton::Left) {
            let range = Selection::new(self.geometry.anchor, p);
            if self.selection != Some(range) {
                self.selection = Some(range);
                cx.notify()
            }
        } else {
            self.mouse(p, e.pressed_button.map_or(0, button), 2, e.modifiers.shift);
        }
        // The hint shows the destination of the link under the pointer.
        let hover = self.link_at(p).map(str::to_owned);
        if hover != self.hover_link {
            self.hover_link = hover;
            cx.notify()
        }
    }
    fn scroll(&mut self, e: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.last_scroll_position = e.position;
        self.last_scroll_shift = e.modifiers.shift;
        let height = self.geometry.height.max(1.);
        match e.delta {
            ScrollDelta::Pixels(delta) => {
                // Pixel/trackpad deltas stay direct.
                let lines_delta = f32::from(delta.y) / height;
                self.wheel_target = self.wheel - lines_delta;
                self.wheel_started = None;
                self.wheel = self.wheel_target;
                let lines = (self.wheel.trunc() as i32).clamp(-100, 100);
                if lines == 0 {
                    return;
                }
                self.wheel = self.wheel.fract();
                self.wheel_target = self.wheel;
                self.apply_scroll_at(lines, e.position, e.modifiers.shift, cx);
            }
            ScrollDelta::Lines(delta) => {
                if self.reduce_motion {
                    self.wheel_target = self.wheel - delta.y;
                    self.wheel = self.wheel_target;
                    self.wheel_started = None;
                    let lines = (self.wheel.trunc() as i32).clamp(-100, 100);
                    if lines == 0 {
                        return;
                    }
                    self.wheel = self.wheel.fract();
                    self.wheel_target = self.wheel;
                    self.apply_scroll_at(lines, e.position, e.modifiers.shift, cx);
                } else {
                    // Ease the whole notch over durations.small instead
                    // of scaling each event by ease_out(fraction): that
                    // shrinks the first notch and can stall it. The
                    // animation interpolates from the current displayed
                    // position to the new target, so the total distance
                    // is preserved and whole lines emerge as the eased
                    // position crosses integer boundaries.
                    self.wheel_target -= delta.y;
                    self.wheel_from = self.wheel;
                    self.wheel_started = Some(Instant::now());
                    window.request_animation_frame();
                }
            }
        }
    }

    /// Advance an in-flight wheel easing animation. Returns whole lines
    /// crossed since the last advance.
    fn advance_wheel(&mut self) -> i32 {
        let (step, wheel, wheel_target, wheel_started) = wheel_advance(
            self.wheel,
            self.wheel_from,
            self.wheel_target,
            self.wheel_started,
        );
        self.wheel = wheel;
        self.wheel_target = wheel_target;
        self.wheel_started = wheel_started;
        step
    }

    fn apply_scroll_at(
        &mut self,
        lines: i32,
        position: Point<Pixels>,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let pos = self.geometry.position(position);
        if self.snapshot.as_ref().is_some_and(|s| s.mouse_tracking) && !shift {
            for _ in 0..lines.abs() {
                self.mouse(pos, if lines < 0 { 4 } else { 5 }, 0, false);
            }
            if self.selection.take().is_some() {
                cx.notify();
            }
        } else if let Some(session) = &self.session {
            session.scroll(lines);
            cx.notify();
        }
    }
}

/// Advance wheel state at `started`. Returns the whole lines crossed,
/// the new displayed position and target, and the new start time.
///
/// On completion, normalize `wheel` and `wheel_target` to the fractional
/// remainder so they stay bounded across long scrolling sessions while
/// preserving the sub-line remainder. The emitted step is computed
/// before normalization, so it is unchanged.
fn wheel_advance(
    wheel: f32,
    wheel_from: f32,
    wheel_target: f32,
    wheel_started: Option<Instant>,
) -> (i32, f32, f32, Option<Instant>) {
    let Some(started) = wheel_started else {
        return (0, wheel, wheel_target, None);
    };
    let duration = meniscus_core::theme::Tokens::default()
        .motion
        .durations
        .small;
    let u = (started.elapsed().as_secs_f32() / duration.as_secs_f32()).clamp(0., 1.);
    let previous = wheel;
    let mut wheel = wheel_eased(wheel_from, wheel_target, u);
    let step = (wheel.trunc() - previous.trunc()) as i32;
    let mut wheel_started = Some(started);
    if u >= 1. {
        wheel_started = None;
        wheel = wheel.fract();
        let wheel_target = wheel;
        return (step, wheel, wheel_target, wheel_started);
    }
    (step, wheel, wheel_target, wheel_started)
}

/// Eased wheel position at progress `u` in `[0, 1]` from `from` to `to`.
/// Endpoints are exact, so a full animation always travels the full
/// distance; intermediate values stay within `[from, to]` for `to >= from`
/// (and mirrored for `to < from`) because `ease_out` is monotonic.
fn wheel_eased(from: f32, to: f32, u: f32) -> f32 {
    let u = u.clamp(0., 1.);
    from + (to - from)
        * meniscus_core::theme::Tokens::default()
            .motion
            .ease_out
            .ease(u)
}

fn target_evidence_for(
    target: &LaunchTarget,
    evidence: TargetEvidence,
    exited: bool,
) -> TargetEvidence {
    if !target.is_local() && exited {
        TargetEvidence::Disconnected
    } else {
        evidence
    }
}

fn context_label_for(
    target: &LaunchTarget,
    evidence: TargetEvidence,
    local_uid: Option<u32>,
) -> String {
    let root = local_uid == Some(0);
    if target.is_local() {
        return if root {
            "Local · root".to_owned()
        } else {
            "Local".to_owned()
        };
    }
    let state = match evidence {
        TargetEvidence::Configured => "configured",
        TargetEvidence::Verified { .. } => "live",
        TargetEvidence::Disconnected => "disconnected",
    };
    let label = target.label();
    let label = if root {
        format!("Local root · {label}")
    } else {
        label
    };
    format!("{label} · {state}")
}

fn context_tint_for(
    target: &LaunchTarget,
    evidence: TargetEvidence,
    local_uid: Option<u32>,
) -> Option<u32> {
    if local_uid == Some(0) {
        return Some(0xd08b2e);
    }
    if !matches!(evidence, TargetEvidence::Verified { .. }) {
        return None;
    }
    if target
        .layers()
        .iter()
        .any(|layer| matches!(layer, TargetLayer::Ssh { .. }))
    {
        return Some(0x8b63c7);
    }
    if target
        .layers()
        .iter()
        .any(|layer| matches!(layer, TargetLayer::Container { .. }))
    {
        return Some(0x2f9f91);
    }
    None
}

fn button(b: MouseButton) -> u8 {
    match b {
        MouseButton::Left => 1,
        MouseButton::Right => 2,
        MouseButton::Middle => 3,
        _ => 0,
    }
}

/// Splits an editor command into literal arguments. No shell is involved,
/// so quotes and spaces stay in the argument they belong to.
fn editor_argv(value: &str) -> io::Result<Vec<String>> {
    shlex::split(value)
        .filter(|argv| !argv.is_empty())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "VISUAL or EDITOR is not a valid command line.",
            )
        })
}

/// Creates an owner-only file with a unique name under the temporary
/// directory.
fn private_temp_file() -> io::Result<(PathBuf, std::fs::File)> {
    use std::os::unix::fs::OpenOptionsExt;
    let directory = std::env::temp_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let base = format!("rterm-scrollback-{}-{stamp}", std::process::id());
    for attempt in 0..16 {
        let path = directory.join(format!("{base}-{attempt}.txt"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "Could not create a private temporary file.",
    ))
}

/// Writes the scrollback to a private file and starts the editor. The file
/// is removed when the editor exits, or when it cannot start.
fn export_text(text: &str) -> io::Result<()> {
    let editor = std::env::var("VISUAL")
        .or_else(|_| std::env::var("EDITOR"))
        .map_err(|_| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "Set VISUAL or EDITOR to export the scrollback.",
            )
        })?;
    let argv = editor_argv(&editor)?;
    let (path, mut file) = private_temp_file()?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = std::fs::remove_file(&path);
        return Err(error);
    }
    match std::process::Command::new(&argv[0])
        .args(&argv[1..])
        .arg(&path)
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
                let _ = std::fs::remove_file(&path);
            });
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            Err(error)
        }
    }
}

impl Focusable for Pane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.wheel_started.is_some() {
            let lines = self.advance_wheel();
            if lines != 0 {
                self.apply_scroll_at(lines, self.last_scroll_position, self.last_scroll_shift, cx);
            }
            if self.wheel_started.is_some() {
                window.request_animation_frame();
            }
        }
        let entity = cx.entity();
        // The hint disappears when the pointer leaves the pane.
        if self.hover_link.is_some()
            && let Some(bounds) = self.bounds
            && !bounds.contains(&window.mouse_position())
        {
            self.hover_link = None;
        }
        let label = match self.snapshot.as_deref().map(|frame| frame.command) {
            Some(command) => match command.status {
                CommandStatus::Failure => match command.exit_code {
                    Some(code) => format!("Terminal, command failed, exit {code}"),
                    None => "Terminal, command failed".into(),
                },
                CommandStatus::Running => "Terminal, command running".into(),
                CommandStatus::Interrupted => "Terminal, command interrupted".into(),
                CommandStatus::Exited => "Terminal, exited".into(),
                CommandStatus::Unknown | CommandStatus::Success => "Terminal".into(),
            },
            None => "Terminal".into(),
        };
        let mut grid = div()
            .id("terminal-grid")
            .key_context("RtermGrid")
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .role(Role::Terminal)
            .aria_label(label)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_move(cx.listener(Self::motion))
            .on_scroll(cx.listener(Self::scroll))
            .on_drop::<ExternalPaths>(cx.listener(Self::drop_paths));
        for button in [MouseButton::Left, MouseButton::Right, MouseButton::Middle] {
            grid = grid
                .on_mouse_down(button, cx.listener(Self::down))
                .on_mouse_up(button, cx.listener(Self::up))
                .on_mouse_up_out(button, cx.listener(Self::up));
        }
        // The pointer shows a link as a choice.
        if self.hover_link.is_some() {
            grid = grid.cursor(CursorStyle::PointingHand);
        }
        if let Some(err) = self.error.as_ref() {
            return grid
                .p_4()
                .text_color(rgb(0xe4e4e0))
                .child(format!("Could not start the terminal session. {err}"));
        }
        let mut content = grid.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &entity.read(cx).focus,
                        ElementInputHandler::new(bounds, entity.clone()),
                        cx,
                    );
                    entity.update(cx, |pane, cx| pane.paint(bounds, window, cx));
                },
            )
            .size_full(),
        );
        let overlay_tokens = if cx.has_global::<crate::theme::Theme>() {
            let theme = cx.global::<crate::theme::Theme>();
            crate::theme::meniscus_tokens(
                theme.accent,
                theme.flags.reduced_motion || self.reduce_motion,
                theme.flags.high_contrast,
                theme.flags.reduced_transparency,
                crate::theme::blur_capability(theme.blur),
            )
        } else {
            crate::theme::meniscus_tokens(
                crate::theme::BLUE,
                self.reduce_motion,
                false,
                false,
                crate::theme::blur_capability(false),
            )
        };
        if let Some(pending) = self.pending.clone() {
            content = content.child(pending_panel(&pending, &overlay_tokens));
        } else if let Some(link) = self.hover_link.clone() {
            content = content.child(link_hint(&link, &overlay_tokens));
        }
        content
    }
}

/// The hint that shows the destination of the link under the pointer.
///
/// The destination is shown as it is. A program can print text that
/// looks like a link, so the user reads the real target before opening
/// it.
fn link_hint(uri: &str, tokens: &meniscus_core::theme::Tokens) -> impl IntoElement {
    let pill = meniscus_ui::widget::pill(
        "link-hint",
        uri,
        meniscus_ui::icons::IconName::Link,
        "",
        tokens,
    );
    div()
        .absolute()
        .bottom(px(8.))
        .left(px(10.))
        .right(px(10.))
        .child(pill)
}
/// The panel that waits for the user to confirm an action.
///
/// The panel shows the exact destination or the exact text. A control
/// character appears as text, so the user sees what the terminal does.
fn pending_panel(pending: &Pending, tokens: &meniscus_core::theme::Tokens) -> impl IntoElement {
    let (title, detail, hint) = match pending {
        Pending::Link(uri) => (
            "Open link",
            uri.clone(),
            "Enter opens the link. Escape cancels.",
        ),
        Pending::Insert(text) => (
            "Insert text",
            crate::links::preview(text),
            "Enter inserts the text. Escape cancels.",
        ),
    };
    let inner = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(10.))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(div().text_size(px(12.)).child(detail))
        .child(div().text_size(px(11.)).child(hint));
    div()
        .absolute()
        .bottom(px(12.))
        .left(px(12.))
        .right(px(12.))
        .child(meniscus_ui::panel::frost_panel(
            "pending-panel",
            1.,
            inner,
            tokens,
        ))
}
#[cfg(test)]
mod tests {
    use super::{
        Pane, context_label_for, context_tint_for, editor_argv, private_temp_file,
        target_evidence_for, wheel_advance, wheel_eased,
    };
    use crate::launch::{LaunchTarget, TargetEvidence};
    use std::time::{Duration, Instant};

    #[test]
    fn wheel_easing_preserves_full_notch_distance() {
        // Endpoints are exact for both directions.
        assert_eq!(wheel_eased(0., -3., 0.), 0.);
        assert_eq!(wheel_eased(0., -3., 1.), -3.);
        assert_eq!(wheel_eased(0., 3., 1.), 3.);
        // The first notch does not stall: mid-animation it has moved.
        let mid = wheel_eased(0., -1., 0.5);
        assert!(mid < -0.0 && mid > -1., "mid={mid}");
        // Monotonic and bounded: no overshoot past the target.
        let mut previous = 0.;
        for i in 0..=10 {
            let value = wheel_eased(0., -3., i as f32 / 10.);
            assert!(value <= previous + 1e-6 && value >= -3., "value={value}");
            previous = value;
        }
    }

    #[test]
    fn completed_wheel_animation_keeps_only_fractional_remainder() {
        let elapsed = Some(Instant::now() - Duration::from_secs(10));

        let (step, wheel, wheel_target, wheel_started) = wheel_advance(0., 0., 2.25, elapsed);
        assert_eq!(step, 2);
        assert_eq!(wheel, 0.25);
        assert_eq!(wheel_target, 0.25);
        assert_eq!(wheel_started, None);

        let (step, wheel, wheel_target, wheel_started) = wheel_advance(0., 0., 3., elapsed);
        assert_eq!(step, 3);
        assert_eq!(wheel, 0.);
        assert_eq!(wheel_target, 0.);
        assert_eq!(wheel_started, None);

        let (step, wheel, wheel_target, wheel_started) = wheel_advance(0., 0., -2.25, elapsed);
        assert_eq!(step, -2);
        assert_eq!(wheel, -0.25);
        assert_eq!(wheel_target, -0.25);
        assert_eq!(wheel_started, None);
    }

    #[test]
    fn editor_commands_split_into_literal_arguments() {
        assert_eq!(
            editor_argv("kate --new-session").unwrap(),
            ["kate", "--new-session"]
        );
        assert_eq!(
            editor_argv("\"my editor\" --wait").unwrap(),
            ["my editor", "--wait"]
        );
        assert!(editor_argv("   ").is_err());
        assert!(editor_argv("'unterminated").is_err());
    }

    #[test]
    fn private_export_files_are_owner_only_and_unique() {
        use std::os::unix::fs::PermissionsExt;
        let (first, first_file) = private_temp_file().unwrap();
        let (second, second_file) = private_temp_file().unwrap();
        assert_ne!(first, second);
        let mode = first_file.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(first_file);
        drop(second_file);
        std::fs::remove_file(first).unwrap();
        std::fs::remove_file(second).unwrap();
    }

    #[test]
    fn pane_font_sizes_use_the_settings_limits() {
        assert_eq!(Pane::clamp_font_size(5.9), 6);
        assert_eq!(Pane::clamp_font_size(72.1), 72);
        assert_eq!(Pane::clamp_font_size(15.4), 15);
    }

    #[test]
    fn target_evidence_becomes_stale_when_a_remote_session_ends() {
        let remote = LaunchTarget::ssh("host");
        assert_eq!(
            target_evidence_for(
                &remote,
                TargetEvidence::Verified {
                    local_uid: Some(1000)
                },
                false
            ),
            TargetEvidence::Verified {
                local_uid: Some(1000)
            }
        );
        assert_eq!(
            target_evidence_for(
                &remote,
                TargetEvidence::Verified {
                    local_uid: Some(1000)
                },
                true
            ),
            TargetEvidence::Disconnected
        );
    }

    #[test]
    fn context_labels_keep_configured_and_verified_targets_distinct() {
        let remote = LaunchTarget::ssh("host");
        assert_eq!(
            context_label_for(&remote, TargetEvidence::Configured, Some(1000)),
            "SSH · host · configured"
        );
        assert_eq!(
            context_label_for(
                &remote,
                TargetEvidence::Verified {
                    local_uid: Some(1000)
                },
                Some(1000),
            ),
            "SSH · host · live"
        );
        assert_eq!(
            context_label_for(&remote, TargetEvidence::Disconnected, Some(1000)),
            "SSH · host · disconnected"
        );
        let nested = LaunchTarget::from_name("ssh:host/podman:web").unwrap();
        assert_eq!(
            context_label_for(
                &nested,
                TargetEvidence::Verified {
                    local_uid: Some(1000)
                },
                Some(1000),
            ),
            "SSH · host → Podman · web · live"
        );
    }

    #[test]
    fn root_identity_has_priority_over_remote_context_tints() {
        let remote = LaunchTarget::ssh("host");
        assert_eq!(
            context_tint_for(
                &remote,
                TargetEvidence::Verified { local_uid: Some(0) },
                Some(0),
            ),
            Some(0xd08b2e)
        );
        assert_eq!(
            context_tint_for(
                &remote,
                TargetEvidence::Verified {
                    local_uid: Some(1000)
                },
                Some(1000),
            ),
            Some(0x8b63c7)
        );
        assert_eq!(
            context_label_for(&remote, TargetEvidence::Configured, Some(0)),
            "Local root · SSH · host · configured"
        );
        assert_eq!(
            context_tint_for(&remote, TargetEvidence::Configured, Some(0)),
            Some(0xd08b2e)
        );
    }
}
