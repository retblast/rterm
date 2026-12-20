//! A session has one PTY owner. It publishes immutable snapshots and at
//! most one pending change notification, independent of UI frame rate.
mod command;
pub mod graphics;
mod history;
mod pty;
mod search;
mod vt;

pub use command::{CommandEvent, CommandEventKind, CommandState, CommandStatus, duration_text};
pub use graphics::{Graphics, Image, Placement};
pub use history::Direction;
pub use search::{SearchDirection, SearchOptions};
/// Text of the last command output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputText {
    /// The command output, without the prompt or the echoed command.
    pub text: String,
    /// True when the start of the range was pruned from the scrollback.
    /// `text` then holds only the rows that are still retained.
    pub partial: bool,
}

/// Inclusive start row, start column, end row and end column in the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputSelection {
    /// First row, relative to the viewport top.
    pub first: usize,
    /// First column on the first row.
    pub col: usize,
    /// Last row, relative to the viewport top.
    pub last: usize,
    /// Last column on the last row.
    pub end_col: usize,
    /// True when the start of the range was pruned from the scrollback.
    /// The selection then starts at the oldest retained row.
    pub partial: bool,
}

use pty::Pty;
use std::{
    collections::VecDeque,
    env,
    io::{self, Read, Write},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use vt::Vt;

#[derive(Debug, Default, Clone)]
pub struct Cell {
    pub text: String,
    pub fg: u32,
    pub bg: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// The destination of the link that covers this cell.
    ///
    /// The value is an OSC 8 destination or a detected text link. The
    /// terminal refuses a destination with an unsupported scheme, so the
    /// value is always a destination that the pane may open.
    pub link: Option<Arc<str>>,
}

/// Linux foreground process group leader. RSS excludes other group members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: i32,
    pub name: String,
    pub rss_kib: Option<u64>,
}

#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub lines: Vec<Arc<Vec<Cell>>>,
    pub cursor: Option<(usize, usize)>,
    pub cursor_style: u8,
    /// Default text colour for this session.
    pub theme_foreground: u32,
    /// Default paper colour for this session.
    pub theme_background: u32,
    /// Cursor colour for this session.
    pub theme_cursor: u32,
    pub mouse_tracking: bool,
    pub alternate: bool,
    /// Top row of the viewport in scrollback screen coordinates.
    pub scroll_offset: usize,
    pub title: String,
    pub cwd: Option<PathBuf>,
    /// Viewport row, start column and inclusive end column.
    pub hit: Option<(usize, usize, usize)>,
    /// Every visible row of the selected logical match. A match that spans
    /// a soft wrap has one entry per physical row.
    pub hits: Vec<(usize, usize, usize)>,
    /// A rejected search pattern, shown next to the search field.
    pub search_error: Option<String>,
    /// True while a search scan is still reading history.
    pub searching: bool,
    pub exited: bool,
    pub busy: bool,
    pub foreground: Option<Process>,
    pub error: Option<String>,
    /// Latest command lifecycle state for this session.
    pub command: CommandState,
    /// Recent lifecycle transitions, oldest first. Bounded; never holds
    /// command text.
    pub command_events: Arc<[CommandEvent]>,
    /// The images and the placements of the screen.
    pub graphics: Graphics,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Size {
    cols: u16,
    rows: u16,
    width: u16,
    height: u16,
}

/// The colours of one terminal session.
///
/// The foreground, background and cursor colours set the default
/// appearance. The 16 ANSI colours fill the first entries of the
/// 256 colour table. The remaining entries keep the standard xterm
/// cube and grey ramp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// Default text colour as `0xRRGGBB`.
    pub foreground: u32,
    /// Default background colour as `0xRRGGBB`.
    pub background: u32,
    /// Default cursor colour as `0xRRGGBB`.
    pub cursor: u32,
    /// The 16 ANSI colours as `0xRRGGBB`.
    pub ansi: [u32; 16],
}

impl Palette {
    /// Returns the full 256 colour table as RGB triples.
    pub fn to_256(&self) -> [[u8; 3]; 256] {
        let mut table = [[0u8; 3]; 256];
        for (slot, colour) in table.iter_mut().zip(self.ansi.iter()) {
            *slot = rgb_bytes(*colour);
        }
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        for index in 0..216usize {
            let value = index as u8;
            table[16 + index] = [
                LEVELS[usize::from(value / 36)],
                LEVELS[usize::from((value / 6) % 6)],
                LEVELS[usize::from(value % 6)],
            ];
        }
        for index in 0..24usize {
            let level = 8 + 10 * index as u8;
            table[232 + index] = [level, level, level];
        }
        table
    }
}

/// Splits a `0xRRGGBB` colour into its three bytes.
fn rgb_bytes(colour: u32) -> [u8; 3] {
    [
        ((colour >> 16) & 0xff) as u8,
        ((colour >> 8) & 0xff) as u8,
        (colour & 0xff) as u8,
    ]
}

impl Default for Palette {
    /// The dark palette that rterm used before the settings existed.
    fn default() -> Self {
        Self {
            foreground: 0xe4e4e0,
            background: 0x242424,
            cursor: 0xe4e4e0,
            ansi: [
                0x3b4048, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xabb2bf,
                0x5c6370, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xdfe3ea,
            ],
        }
    }
}

/// The look of one terminal session.
///
/// The palette and the scrollback budgets are fixed when the session
/// starts. A later settings change applies to the next session. It
/// never truncates the history of a running session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionOptions {
    /// The session colours.
    pub palette: Palette,
    /// The maximum number of scrollback lines.
    pub scrollback_lines: usize,
    /// The maximum number of scrollback bytes.
    pub scrollback_bytes: usize,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            palette: Palette::default(),
            scrollback_lines: 10_000,
            scrollback_bytes: 32 * 1024 * 1024,
        }
    }
}

impl Size {
    fn new(cols: u16, rows: u16, width: u16, height: u16) -> Self {
        Self {
            cols: cols.clamp(1, 2048),
            rows: rows.clamp(1, 1024),
            width: width.max(1),
            height: height.max(1),
        }
    }
}

enum Input {
    Bytes(Vec<u8>),
    Paste(Vec<u8>),
    Resize(Size),
    Scroll(i32),
    Search(SearchRequest),
    Key(String, String, u8),
    Focus(bool),
    Mouse(u16, u16, u8, u8),
    /// Ask the worker for the text of the last command output.
    CopyOutput(async_channel::Sender<Option<OutputText>>),
    /// Ask the worker to move the viewport to the last command output and
    /// report the selected rows and the first selected column.
    SelectOutput(async_channel::Sender<Option<OutputSelection>>),
    /// Move the viewport to the previous or next prompt.
    JumpPrompt(Direction),
    /// Ask the worker for the complete scrollback as logical lines.
    ExportScrollback(async_channel::Sender<Option<String>>),
}

/// One search request. The worker compiles the pattern and scans in
/// bounded chunks, so a new request can replace an unfinished one.
struct SearchRequest {
    query: String,
    options: SearchOptions,
    direction: SearchDirection,
}

impl Input {
    fn bytes(&self) -> usize {
        match self {
            Self::Bytes(bytes) | Self::Paste(bytes) => bytes.len(),
            Self::Key(name, text, _) => name.len() + text.len(),
            Self::Search(request) => request.query.len(),
            _ => 0,
        }
    }
}

#[derive(Default)]
struct Queue {
    items: VecDeque<Input>,
    bytes: usize,
    overflow: bool,
}

type Shared = Arc<Mutex<Arc<Snapshot>>>;

pub struct Session {
    pub changed: async_channel::Receiver<()>,
    latest: Shared,
    queue: Arc<Mutex<Queue>>,
    wake: io::PipeWriter,
}

impl Session {
    /// Start an interactive shell. Call this on a background executor.
    pub fn spawn(cwd: PathBuf, cols: u16, rows: u16) -> io::Result<Self> {
        Self::spawn_with(cwd, cols, rows, &SessionOptions::default())
    }

    /// Start an interactive shell with explicit session options.
    ///
    /// The options fix the colours and the scrollback budgets for the
    /// new session. Call this on a background executor.
    pub fn spawn_with(
        cwd: PathBuf,
        cols: u16,
        rows: u16,
        options: &SessionOptions,
    ) -> io::Result<Self> {
        let shell = env::var_os("SHELL")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/sh".into());
        let mut command = Command::new(shell);
        command.current_dir(cwd);
        Self::start_with(command, cols, rows, options)
    }

    /// Start an explicit command in a new PTY. The command owns its
    /// working directory and environment overrides. Call this on a
    /// background executor.
    pub fn spawn_command(command: Command, cols: u16, rows: u16) -> io::Result<Self> {
        Self::spawn_command_with(command, cols, rows, &SessionOptions::default())
    }

    /// Start an explicit command with explicit session options.
    ///
    /// Call this on a background executor.
    pub fn spawn_command_with(
        command: Command,
        cols: u16,
        rows: u16,
        options: &SessionOptions,
    ) -> io::Result<Self> {
        Self::start_with(command, cols, rows, options)
    }

    #[cfg(test)]
    fn start(command: Command, cols: u16, rows: u16) -> io::Result<Self> {
        Self::start_with(command, cols, rows, &SessionOptions::default())
    }

    fn start_with(
        command: Command,
        cols: u16,
        rows: u16,
        options: &SessionOptions,
    ) -> io::Result<Self> {
        let size = Size::new(cols, rows, 1, 1);
        let pty = Pty::spawn(command, size)?;
        let (reader, wake) = pty::wake_pipe()?;
        let (notify, changed) = async_channel::bounded(1);
        let latest = Shared::default();
        let queue = Arc::new(Mutex::new(Queue::default()));
        static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);
        let observer = command::Observer::new(NEXT_SESSION.fetch_add(1, Ordering::Relaxed));
        let frame = Snapshot {
            command: observer.state(),
            theme_foreground: options.palette.foreground,
            theme_background: options.palette.background,
            theme_cursor: options.palette.cursor,
            ..Default::default()
        };
        let worker = Worker {
            size,
            reader,
            notify,
            latest: latest.clone(),
            queue: queue.clone(),
            frame,
            pending: VecDeque::new(),
            search: search::Search::default(),
            observer,
            command_events: VecDeque::new(),
            history: history::History::default(),
            options: *options,
        };
        thread::Builder::new()
            .name("rterm-pty".into())
            .spawn(move || worker.run(pty))?;
        Ok(Self {
            changed,
            latest,
            queue,
            wake,
        })
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn send(&self, bytes: Vec<u8>) {
        self.enqueue(Input::Bytes(bytes));
    }

    pub fn paste(&self, text: String) {
        self.enqueue(Input::Paste(text.into_bytes()));
    }

    pub fn key(&self, name: &str, text: Option<&str>, ctrl: bool, alt: bool, shift: bool) {
        let mods = shift as u8 | ((ctrl as u8) << 1) | ((alt as u8) << 2);
        let text = text
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if name == "space" {
                    " ".into()
                } else if name.chars().count() == 1 && !ctrl {
                    if shift {
                        name.to_uppercase()
                    } else {
                        name.to_owned()
                    }
                } else {
                    String::new()
                }
            });
        self.enqueue(Input::Key(name.into(), text, mods));
    }

    /// Use zero-based cell coordinates. Buttons 1..5 are left, right,
    /// middle, wheel up and wheel down. Actions 0..2 are press, release, move.
    pub fn focus(&self, focused: bool) {
        self.enqueue(Input::Focus(focused));
    }

    pub fn mouse(&self, x: u16, y: u16, button: u8, action: u8) {
        self.enqueue(Input::Mouse(x, y, button, action));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        self.resize_pixels(cols, rows, 1, 1);
    }

    pub fn resize_pixels(&self, cols: u16, rows: u16, width: u16, height: u16) {
        self.enqueue(Input::Resize(Size::new(cols, rows, width, height)));
    }

    /// Negative values move toward older output. Zero returns to the bottom.
    pub fn scroll(&self, delta: i32) {
        self.enqueue(Input::Scroll(delta));
    }

    /// Starts or continues a search. A changed query or mode starts a new
    /// scan. The same query walks to the next result. An empty query
    /// clears the highlight.
    pub fn search(&self, query: String, options: SearchOptions, direction: SearchDirection) {
        self.enqueue(Input::Search(SearchRequest {
            query,
            options,
            direction,
        }));
    }

    /// Request the complete scrollback as logical lines. The worker owns
    /// the terminal, so it answers on the returned channel. None means the
    /// formatter failed.
    pub fn export_scrollback(&self) -> async_channel::Receiver<Option<String>> {
        let (reply, receiver) = async_channel::bounded(1);
        self.enqueue(Input::ExportScrollback(reply));
        receiver
    }

    /// Request the text of the last command output. The worker owns the
    /// terminal, so it answers on the returned channel. None means the
    /// output is not retrievable at all: its end was pruned from the
    /// scrollback or the command never produced one. The text is empty
    /// when the command printed nothing.
    pub fn copy_output(&self) -> async_channel::Receiver<Option<OutputText>> {
        let (reply, receiver) = async_channel::bounded(1);
        self.enqueue(Input::CopyOutput(reply));
        receiver
    }

    /// Select the last command output. The worker moves the viewport to the
    /// output and answers with the selected rows and first column. None
    /// means nothing is selectable: its end was pruned from the scrollback,
    /// the command never produced one, or it printed nothing.
    pub fn select_output(&self) -> async_channel::Receiver<Option<OutputSelection>> {
        let (reply, receiver) = async_channel::bounded(1);
        self.enqueue(Input::SelectOutput(reply));
        receiver
    }

    /// Move the viewport to the previous or next prompt.
    pub fn jump_prompt(&self, direction: Direction) {
        self.enqueue(Input::JumpPrompt(direction));
    }

    fn enqueue(&self, input: Input) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(input, Input::Resize(_)) && matches!(queue.items.back(), Some(Input::Resize(_)))
        {
            queue.items.pop_back();
        }
        if queue.items.len() >= 4096 || queue.bytes + input.bytes() > 8 * 1024 * 1024 {
            queue.overflow = true;
        } else {
            queue.bytes += input.bytes();
            queue.items.push_back(input);
        }
        drop(queue);
        // A full pipe already has a pending wake. Closing it signals shutdown.
        while let Err(e) = (&self.wake).write(&[1]) {
            if e.kind() != io::ErrorKind::Interrupted {
                break;
            }
        }
    }
}

struct Worker {
    size: Size,
    reader: io::PipeReader,
    notify: async_channel::Sender<()>,
    latest: Shared,
    queue: Arc<Mutex<Queue>>,
    frame: Snapshot,
    pending: VecDeque<u8>,
    search: search::Search,
    observer: command::Observer,
    command_events: VecDeque<CommandEvent>,
    history: history::History,
    options: SessionOptions,
}

impl Worker {
    /// Fold observed transitions into the frame. Events stay in a bounded
    /// ring in the snapshot so coalesced frames cannot drop rapid
    /// start/finish pairs.
    fn observe(&mut self, events: Vec<CommandEvent>) {
        if events.is_empty() {
            return;
        }
        for event in events {
            self.command_events.push_back(event);
            while self.command_events.len() > 64 {
                self.command_events.pop_front();
            }
        }
        self.frame.command = self.observer.state();
        self.frame.command_events =
            Arc::from(self.command_events.iter().copied().collect::<Vec<_>>());
    }

    fn publish(&self) {
        let frame = Arc::new(self.frame.clone());
        let old = std::mem::replace(
            &mut *self.latest.lock().unwrap_or_else(|e| e.into_inner()),
            frame,
        );
        drop(old);
        let _ = self.notify.try_send(());
    }

    fn run(mut self, pty: Pty) {
        if let Err(e) = self.drive(pty) {
            self.frame.error = Some(e.to_string());
        }
        self.frame.exited = true;
        self.frame.busy = false;
        self.frame.foreground = None;
        self.frame.cursor = None;
        if let Some(event) = self.observer.mark_exited(Instant::now()) {
            self.observe(vec![event]);
        }
        self.publish();
    }

    fn input(&mut self, vt: &mut Vt, pty: Option<&Pty>) -> io::Result<bool> {
        let mut dirty = false;
        while self.pending.len() < 64 * 1024 {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if std::mem::take(&mut queue.overflow) {
                self.frame.error = Some("Input queue full. Input was refused.".into());
                dirty = true;
            }
            let Some(input) = queue.items.pop_front() else {
                break;
            };
            queue.bytes -= input.bytes();
            drop(queue);
            let interrupt = matches!(&input, Input::Key(name, _, mods) if name.eq_ignore_ascii_case("c") && mods & 2 != 0);
            match input {
                Input::Resize(size) => {
                    if self.size != size {
                        let replies = vt.resize(size)?;
                        if let Some(pty) = pty {
                            self.pending.extend(replies.iter().copied());
                            pty.resize(size)?;
                        }
                        self.size = size;
                        // Reflow moves both rows and byte offsets. Rebuild
                        // the results against the new grid.
                        if self.search.after_resize(vt).is_err() {
                            self.search.fail(vt, "Could not read the scrollback.");
                        }
                        dirty = true;
                    }
                }
                Input::Scroll(delta) => {
                    vt.scroll(delta);
                    dirty = true;
                }
                Input::Search(request) => {
                    let result =
                        self.search
                            .start(request.query, request.options, request.direction, vt);
                    if result.is_err() {
                        self.search.fail(vt, "Could not read the scrollback.");
                    }
                    dirty = true;
                }
                Input::ExportScrollback(reply) => {
                    let text = self.scrollback_text(vt);
                    let _ = reply.try_send(text);
                }
                Input::CopyOutput(reply) => {
                    // A formatter error (e.g. an oversized range) must not
                    // terminate the PTY or replace the clipboard.
                    let text = self.history.last_output(vt).unwrap_or_default();
                    let _ = reply.try_send(text);
                }
                Input::SelectOutput(reply) => {
                    let rows = self.history.select_output(vt).unwrap_or_default();
                    let _ = reply.try_send(rows);
                    dirty = true;
                }
                Input::JumpPrompt(direction) => {
                    if self.history.jump(vt, direction)? {
                        dirty = true;
                    }
                }
                _ if pty.is_none() => continue,
                Input::Focus(active) => self.pending.extend(vt.focus(active)?),
                Input::Mouse(x, y, button, action) => {
                    self.pending.extend(vt.mouse(x, y, button, action)?)
                }
                event => {
                    let bytes = match event {
                        Input::Bytes(bytes) => bytes,
                        Input::Key(name, text, mods) => vt.key(&name, &text, mods)?,
                        Input::Paste(bytes) => vt.paste(bytes)?,
                        _ => unreachable!(),
                    };
                    if !bytes.is_empty() {
                        self.search.clear(vt);
                        self.pending.extend(bytes);
                        // Corroboration only. The byte still goes to the
                        // foreground application unchanged.
                        if interrupt {
                            self.observer.note_interrupt();
                        }
                        vt.scroll(0);
                        dirty = true;
                    }
                }
            }
        }
        Ok(dirty)
    }

    /// Formats the complete scrollback for an explicit export. Trailing
    /// blank rows are dropped, and one final newline is kept.
    fn scrollback_text(&mut self, vt: &mut Vt) -> Option<String> {
        let mut buffer = Vec::new();
        let text = vt.scrollback(&mut buffer).ok()?;
        let mut text = text.trim_end_matches(['\n', '\r']).to_owned();
        if !text.is_empty() {
            text.push('\n');
        }
        Some(text)
    }

    // Reap the child before publishing the exit. Keep only the VT and
    // the wake pipe until the last handle to the pane goes away.
    fn finalize(&mut self, mut vt: Vt) -> io::Result<()> {
        self.frame.exited = true;
        self.frame.busy = false;
        self.frame.foreground = None;
        self.pending = VecDeque::new();
        let mut buf = [0; 8192];
        loop {
            while self.search.active() {
                if self.search.step(&mut vt).is_err() {
                    self.search.fail(&mut vt, "Could not read the scrollback.");
                }
            }
            vt.update(&mut self.frame)?;
            if self.search.annotate(&mut vt, &mut self.frame).is_err() {
                self.search.fail(&mut vt, "Could not read the scrollback.");
            }
            self.frame.cursor = None;
            self.publish();
            loop {
                match self.reader.read(&mut buf) {
                    Ok(0) => return Ok(()),
                    Ok(_) if self.input(&mut vt, None)? => break,
                    Ok(_) => {}
                    Err(e) if transient(&e) => continue,
                    Err(e) => return Err(e),
                }
            }
        }
    }

    fn drive(&mut self, mut pty: Pty) -> io::Result<()> {
        let mut vt = Vt::with_options(self.size, &self.options)?;
        let mut dirty = true;
        let mut first_output = true;
        let mut next_frame = Instant::now();
        let mut check_busy = None;
        let mut sample_at = next_frame;
        let mut buf = [0; 8192];
        loop {
            dirty |= self.input(&mut vt, Some(&pty))?;
            if self.search.active() {
                if self.search.step(&mut vt).is_err() {
                    self.search.fail(&mut vt, "Could not read the scrollback.");
                }
                dirty |= !self.search.active();
            }
            let now = Instant::now();
            if now >= sample_at || check_busy.is_some_and(|time| now >= time) {
                let foreground = pty.foreground();
                dirty |= self.frame.foreground != foreground;
                self.frame.foreground = foreground;
                // A profile can change directory without input from the PTY.
                if let Some(cwd) = pty.cwd() {
                    dirty |= self.frame.cwd.as_ref() != Some(&cwd);
                    self.frame.cwd = Some(cwd);
                }
                sample_at = now + Duration::from_secs(2);
            }
            if check_busy.is_some_and(|time| now >= time) {
                dirty |= self.frame.busy != pty.busy();
                check_busy = None;
            }
            if dirty && now >= next_frame {
                vt.update(&mut self.frame)?;
                if self.search.annotate(&mut vt, &mut self.frame).is_err() {
                    self.search.fail(&mut vt, "Could not read the scrollback.");
                }
                let busy = pty.busy();
                if busy != self.frame.busy {
                    self.frame.foreground = pty.foreground();
                    if let Some(cwd) = pty.cwd() {
                        self.frame.cwd = Some(cwd);
                    }
                }
                self.frame.busy = busy;
                self.publish();
                dirty = false;
                next_frame = now + Duration::from_millis(8);
            }
            // Sleep between process samples when the screen is stable. A bounded
            // read burst lets input, cancellation and redraws make progress.
            let timeout = dirty
                .then_some(next_frame)
                .into_iter()
                .chain(check_busy)
                .chain([sample_at])
                .min()
                .map_or(-1, |t| {
                    t.saturating_duration_since(Instant::now()).as_millis() as i32 + 1
                });
            let ready = pty.poll(
                &self.reader,
                self.pending.len() < 9 * 1024 * 1024,
                !self.pending.is_empty(),
                if self.search.active() { 0 } else { timeout },
            )?;
            if ready.wake {
                match self.reader.read(&mut buf) {
                    Ok(0) => return Ok(()),
                    Ok(_) => {}
                    Err(e) if transient(&e) => {}
                    Err(e) => return Err(e),
                }
            }
            let mut done = ready.exited;
            if ready.read || ready.exited {
                for _ in 0..32 {
                    match pty.master.read(&mut buf) {
                        Ok(0) => {
                            done = true;
                            break;
                        }
                        Ok(n) => {
                            // Sample again when the initial prompt arrives. The
                            // startup script may have run after our first sample.
                            if first_output {
                                first_output = false;
                                sample_at = Instant::now();
                            }
                            // The observer reads the same bytes. The VT
                            // still receives them unchanged below. Marker
                            // bytes split the chunk so the cursor can be
                            // captured exactly at each boundary.
                            let events = self.observer.feed(&buf[..n], Instant::now());
                            self.observe(events);
                            let hits = self.observer.take_hits();
                            let mut start = 0;
                            for hit in hits {
                                let end = hit.offset.min(n);
                                if end > start {
                                    self.pending.extend(vt.write(&buf[start..end])?);
                                    start = end;
                                }
                                let cursor = vt.cursor().ok();
                                self.history.on_marker(hit.kind, cursor, &mut vt);
                            }
                            if start < n {
                                self.pending.extend(vt.write(&buf[start..n])?);
                            }
                            dirty = true;
                            if self.pending.len() >= 9 * 1024 * 1024 {
                                break;
                            }
                        }
                        Err(e) if transient(&e) => break,
                        Err(e) if e.raw_os_error() == Some(libc::EIO) => {
                            done = true;
                            break;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
            if done {
                if let Some(event) = self.observer.mark_exited(Instant::now()) {
                    self.observe(vec![event]);
                }
                drop(pty);
                return self.finalize(vt);
            }
            if ready.write {
                match pty.master.write(self.pending.as_slices().0) {
                    Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                    Ok(n) => {
                        self.pending.drain(..n);
                        check_busy = Some(Instant::now() + Duration::from_millis(50));
                    }
                    Err(e) if transient(&e) => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
}

fn transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests;
