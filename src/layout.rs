//! Versioned workspace layout state.
//!
//! The state file contains window sizes, tab order, split geometry, focus,
//! profile names, and local working directories. It never contains terminal
//! output, command text, process identifiers, environment values, or
//! credentials. Restored panes always start new local sessions.

use crate::launch::{LaunchProfiles, LaunchSpec, LaunchTarget};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// The current on-disk schema version.
pub const LAYOUT_VERSION: i64 = 1;

const MAX_WINDOWS: usize = 16;
const MAX_GROUPS: usize = 64;
const MAX_PANES: usize = 128;
const MAX_NODES: usize = 255;
const MAX_PROFILE_CHARS: usize = 64;
pub(crate) const MIN_WINDOW_WIDTH: u32 = 238;
pub(crate) const MIN_WINDOW_HEIGHT: u32 = 170;
pub(crate) const MAX_WINDOW_DIMENSION: u32 = 16_384;
const SAVE_DEBOUNCE: Duration = Duration::from_millis(200);

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The split direction stored in a layout file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// Side-by-side panes.
    Columns,
    /// Stacked panes.
    Rows,
}

/// One node in a preorder split tree.
///
/// Leaf and branch indices are local to one group. A leaf points to one
/// entry in [`GroupState::panes`].
#[derive(Clone, Debug, PartialEq)]
pub enum TreeNode {
    /// One pane.
    Leaf {
        /// The pane index within the group.
        pane: usize,
    },
    /// Two child nodes.
    Branch {
        /// The split direction.
        axis: SplitAxis,
        /// The first child's share of the available space.
        ratio: f32,
        /// The first child node index.
        first: usize,
        /// The second child node index.
        second: usize,
    },
}

/// The safe launch reference for one restored pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaneState {
    /// The profile name, if the pane used one.
    pub profile: Option<String>,
    /// The last local working directory.
    pub cwd: Option<PathBuf>,
}

/// One restored notebook group.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupState {
    /// The focused pane index within this group.
    pub focused: usize,
    /// The pane states in split-tree leaf order.
    pub panes: Vec<PaneState>,
    /// The split tree in preorder.
    pub nodes: Vec<TreeNode>,
}

/// One restored window.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowState {
    /// The logical window width.
    pub width: u32,
    /// The logical window height.
    pub height: u32,
    /// The active notebook group index.
    pub active_group: usize,
    /// The notebook groups in tab order.
    pub groups: Vec<GroupState>,
}

/// A complete layout file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutState {
    /// The windows in stable creation order.
    pub windows: Vec<WindowState>,
}

/// A layout file error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    /// The state file could not be read or written.
    Io {
        /// The affected path.
        path: PathBuf,
        /// A short error description.
        message: String,
    },
    /// The state file does not match the supported schema.
    Parse {
        /// The affected path.
        path: PathBuf,
        /// A short error description.
        message: String,
    },
}

impl std::fmt::Display for LayoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(
                    f,
                    "cannot access layout state {}: {message}",
                    path.display()
                )
            }
            Self::Parse { path, message } => {
                write!(f, "cannot read layout state {}: {message}", path.display())
            }
        }
    }
}

impl std::error::Error for LayoutError {}

/// File access for one layout state path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutStore {
    path: PathBuf,
}

impl LayoutStore {
    /// Creates a store for an explicit path.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Creates a store at the default XDG state path, if it resolves.
    pub fn default_store() -> Option<Self> {
        default_state_path().map(Self::new)
    }

    /// Returns the state path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads one state file.
    ///
    /// A missing file returns `None`. A malformed or unsupported file
    /// returns an error and leaves the file unchanged.
    pub fn load(&self) -> Result<Option<LayoutState>, LayoutError> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(self.io(&error)),
        };
        parse_state(&text, &self.path).map(Some)
    }

    /// Writes one complete state file atomically.
    pub fn save(&self, state: &LayoutState) -> Result<(), LayoutError> {
        validate_state(state, &self.path)?;
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|error| self.io_at(parent, &error))?;
        }
        let _lock = FileLock::acquire(&self.path)?;
        let text = toml::to_string(&state_to_table(state)).map_err(|error| LayoutError::Parse {
            path: self.path.clone(),
            message: format!("cannot serialize state: {error}"),
        })?;
        write_atomic(&self.path, text.as_bytes()).map_err(|error| LayoutError::Io {
            path: self.path.clone(),
            message: error.to_string(),
        })
    }

    fn io(&self, error: &io::Error) -> LayoutError {
        self.io_at(&self.path, error)
    }

    fn io_at(&self, path: &Path, error: &io::Error) -> LayoutError {
        LayoutError::Io {
            path: path.to_path_buf(),
            message: error.to_string(),
        }
    }
}

/// Resolves the default state path from the environment.
///
/// Order: `RTERM_LAYOUT_STATE`, then `$XDG_STATE_HOME/rterm/layout.toml`
/// for an absolute XDG state directory, then `$HOME/.local/state/rterm/layout.toml`.
pub fn default_state_path() -> Option<PathBuf> {
    if let Some(path) = non_empty_env("RTERM_LAYOUT_STATE") {
        return Some(PathBuf::from(path));
    }
    if let Some(state) = non_empty_env("XDG_STATE_HOME") {
        let state = PathBuf::from(state);
        if state.is_absolute() {
            return Some(state.join("rterm").join("layout.toml"));
        }
    }
    if let Some(home) = non_empty_env("HOME") {
        return Some(
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("rterm")
                .join("layout.toml"),
        );
    }
    None
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

/// Builds a safe local launch specification for one restored pane.
///
/// A missing profile and a remote profile both fall back to a local
/// shell. A valid saved directory overrides the profile directory.
pub(crate) fn restored_spec(pane: &PaneState, profiles: &LaunchProfiles) -> LaunchSpec {
    let profile = pane
        .profile
        .as_deref()
        .and_then(|name| profiles.get(name))
        .filter(|profile| profile.target.is_local());
    let mut spec = profile.map(|profile| profile.to_spec()).unwrap_or_default();
    spec.target = LaunchTarget::Local;
    if let Some(cwd) = pane.cwd.as_ref().filter(|path| path.is_absolute()) {
        spec.cwd = Some(cwd.clone());
    }
    spec
}

/// Builds the local default-shell fallback for one launch.
///
/// This keeps the profile reference, environment, and working directory, but
/// it removes the missing program and its arguments.
pub(crate) fn default_shell_fallback(spec: &LaunchSpec) -> LaunchSpec {
    let mut fallback = spec.clone();
    fallback.program = None;
    fallback.args.clear();
    fallback.target = LaunchTarget::Local;
    fallback
}

enum Command {
    Update(u64, WindowState),
    Remove(u64),
    Flush(async_channel::Sender<Result<(), String>>),
}

struct Inner {
    commands: Option<std::sync::mpsc::Sender<Command>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    last_error: Arc<Mutex<Option<String>>>,
    next_key: AtomicU64,
    shutting_down: AtomicBool,
}

/// A shared, non-blocking layout writer.
///
/// One service owns all windows in the process. The worker merges the
/// latest state for each window and writes one atomic file. File I/O
/// never runs on the GPUI thread.
#[derive(Clone)]
pub struct LayoutService {
    inner: Arc<Inner>,
}

impl LayoutService {
    /// Starts one writer for an explicit store.
    pub fn start(store: LayoutStore) -> Self {
        Self::start_with_windows(store, Vec::new())
    }

    /// Starts one writer with an initial set of restored windows.
    pub fn start_with_windows(store: LayoutStore, windows: Vec<WindowState>) -> Self {
        let initial = windows
            .into_iter()
            .enumerate()
            .map(|(index, state)| (index as u64, state))
            .collect::<BTreeMap<_, _>>();
        let next_key = initial.len() as u64;
        let (commands, receiver) = std::sync::mpsc::channel();
        let last_error = Arc::new(Mutex::new(None));
        let worker_error = last_error.clone();
        let worker = thread::Builder::new()
            .name("rterm-layout".into())
            .spawn(move || worker_loop(store, receiver, worker_error, initial))
            .expect("spawn layout writer");
        Self {
            inner: Arc::new(Inner {
                commands: Some(commands),
                worker: Mutex::new(Some(worker)),
                last_error,
                next_key: AtomicU64::new(next_key),
                shutting_down: AtomicBool::new(false),
            }),
        }
    }

    /// Starts one writer at the default XDG state path, if it resolves.
    pub fn start_default() -> Option<Self> {
        LayoutStore::default_store().map(Self::start)
    }

    /// Allocates a key for one new window.
    pub fn allocate_key(&self) -> u64 {
        self.inner.next_key.fetch_add(1, Ordering::Relaxed)
    }

    /// Records the latest state for one window.
    pub fn update(&self, window: u64, state: WindowState) {
        if let Some(commands) = self.inner.commands.as_ref() {
            commands.send(Command::Update(window, state)).ok();
        }
    }

    /// Removes one closed window from the saved state.
    pub fn remove(&self, window: u64) {
        if let Some(commands) = self.inner.commands.as_ref() {
            commands.send(Command::Remove(window)).ok();
        }
    }

    /// Marks the application as shutting down.
    ///
    /// The last window remains in the saved state so a later start can
    /// restore it. Windows closed before shutdown are removed normally.
    pub fn begin_shutdown(&self) {
        self.inner.shutting_down.store(true, Ordering::Release);
    }

    /// Returns true after [`LayoutService::begin_shutdown`] was called.
    pub fn is_shutting_down(&self) -> bool {
        self.inner.shutting_down.load(Ordering::Acquire)
    }

    /// Returns the last write error.
    pub fn last_error(&self) -> Option<String> {
        self.inner
            .last_error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Flushes the current state without blocking the caller.
    pub async fn flush(&self) -> Result<(), String> {
        let (reply, receiver) = async_channel::bounded(1);
        let Some(commands) = self.inner.commands.as_ref() else {
            return Err("layout writer is closed".into());
        };
        commands
            .send(Command::Flush(reply))
            .map_err(|_| "layout writer is closed".to_owned())?;
        receiver
            .recv()
            .await
            .map_err(|_| "layout writer stopped".to_owned())?
    }

    /// Flushes the current state and waits for the write result.
    ///
    /// Call this from a worker or test thread, not from the GPUI thread.
    pub fn flush_blocking(&self) -> Result<(), String> {
        let (reply, receiver) = async_channel::bounded(1);
        let Some(commands) = self.inner.commands.as_ref() else {
            return Err("layout writer is closed".into());
        };
        commands
            .send(Command::Flush(reply))
            .map_err(|_| "layout writer is closed".to_owned())?;
        receiver
            .recv_blocking()
            .map_err(|_| "layout writer stopped".to_owned())?
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.commands.take();
        if let Some(worker) = self
            .worker
            .get_mut()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = worker.join();
        }
    }
}

fn worker_loop(
    store: LayoutStore,
    commands: std::sync::mpsc::Receiver<Command>,
    last_error: Arc<Mutex<Option<String>>>,
    mut windows: BTreeMap<u64, WindowState>,
) {
    let mut dirty = false;
    loop {
        match commands.recv_timeout(SAVE_DEBOUNCE) {
            Ok(Command::Update(window, state)) => {
                windows.insert(window, state);
                dirty = true;
            }
            Ok(Command::Remove(window)) => {
                windows.remove(&window);
                dirty = true;
            }
            Ok(Command::Flush(reply)) => {
                let result = write_windows(&store, &windows);
                record_write_result(&last_error, &result);
                if result.is_ok() {
                    dirty = false;
                }
                let _ = reply.send_blocking(result);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if dirty {
                    let result = write_windows(&store, &windows);
                    record_write_result(&last_error, &result);
                    if result.is_ok() {
                        dirty = false;
                    }
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if dirty {
                    let _ = write_windows(&store, &windows);
                }
                return;
            }
        }
    }
}

fn record_write_result(last_error: &Arc<Mutex<Option<String>>>, result: &Result<(), String>) {
    let mut last_error = last_error.lock().unwrap_or_else(|error| error.into_inner());
    match result {
        Ok(()) => *last_error = None,
        Err(error) => *last_error = Some(error.clone()),
    }
}

fn write_windows(store: &LayoutStore, windows: &BTreeMap<u64, WindowState>) -> Result<(), String> {
    let state = LayoutState {
        windows: windows.values().cloned().collect(),
    };
    store.save(&state).map_err(|error| error.to_string())
}

fn state_to_table(state: &LayoutState) -> toml::Table {
    let mut root = toml::Table::new();
    root.insert("version".into(), toml::Value::Integer(LAYOUT_VERSION));
    let windows = state
        .windows
        .iter()
        .map(|window| {
            let mut table = toml::Table::new();
            table.insert(
                "width".into(),
                toml::Value::Integer(i64::from(window.width)),
            );
            table.insert(
                "height".into(),
                toml::Value::Integer(i64::from(window.height)),
            );
            table.insert(
                "active_group".into(),
                toml::Value::Integer(window.active_group as i64),
            );
            let groups = window.groups.iter().map(group_to_table).collect();
            table.insert("groups".into(), toml::Value::Array(groups));
            toml::Value::Table(table)
        })
        .collect();
    root.insert("windows".into(), toml::Value::Array(windows));
    root
}

fn group_to_table(group: &GroupState) -> toml::Value {
    let mut table = toml::Table::new();
    table.insert("focused".into(), toml::Value::Integer(group.focused as i64));
    let panes = group
        .panes
        .iter()
        .map(|pane| {
            let mut pane_table = toml::Table::new();
            if let Some(profile) = pane.profile.as_ref() {
                pane_table.insert("profile".into(), toml::Value::String(profile.clone()));
            }
            if let Some(cwd) = pane.cwd.as_ref() {
                pane_table.insert("cwd".into(), toml::Value::String(encode_path(cwd)));
            }
            toml::Value::Table(pane_table)
        })
        .collect();
    table.insert("panes".into(), toml::Value::Array(panes));
    let nodes = group.nodes.iter().map(node_to_table).collect();
    table.insert("nodes".into(), toml::Value::Array(nodes));
    toml::Value::Table(table)
}

fn node_to_table(node: &TreeNode) -> toml::Value {
    let mut table = toml::Table::new();
    match node {
        TreeNode::Leaf { pane } => {
            table.insert("kind".into(), toml::Value::String("leaf".into()));
            table.insert("pane".into(), toml::Value::Integer(*pane as i64));
        }
        TreeNode::Branch {
            axis,
            ratio,
            first,
            second,
        } => {
            table.insert("kind".into(), toml::Value::String("branch".into()));
            table.insert(
                "axis".into(),
                toml::Value::String(
                    match axis {
                        SplitAxis::Columns => "columns",
                        SplitAxis::Rows => "rows",
                    }
                    .into(),
                ),
            );
            table.insert("ratio".into(), toml::Value::Float(*ratio as f64));
            table.insert("first".into(), toml::Value::Integer(*first as i64));
            table.insert("second".into(), toml::Value::Integer(*second as i64));
        }
    }
    toml::Value::Table(table)
}

fn parse_state(text: &str, path: &Path) -> Result<LayoutState, LayoutError> {
    let root: toml::Table = text
        .parse::<toml::Table>()
        .map_err(|error| LayoutError::Parse {
            path: path.to_path_buf(),
            message: error.to_string(),
        })?;
    let version = root
        .get("version")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| parse_error(path, "missing version"))?;
    if version != LAYOUT_VERSION {
        return Err(parse_error(path, "unsupported version"));
    }
    let windows = root
        .get("windows")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| parse_error(path, "missing windows"))?;
    let mut state = LayoutState {
        windows: Vec::with_capacity(windows.len()),
    };
    for window in windows {
        state.windows.push(parse_window(window, path)?);
    }
    validate_state(&state, path)?;
    Ok(state)
}

fn parse_window(value: &toml::Value, path: &Path) -> Result<WindowState, LayoutError> {
    let table = value
        .as_table()
        .ok_or_else(|| parse_error(path, "window is not a table"))?;
    let width = table
        .get("width")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| parse_error(path, "window width is missing"))?;
    let height = table
        .get("height")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| parse_error(path, "window height is missing"))?;
    let active_group = table
        .get("active_group")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| parse_error(path, "active group is missing"))?;
    let groups = table
        .get("groups")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| parse_error(path, "window groups are missing"))?;
    let mut parsed = Vec::with_capacity(groups.len());
    for group in groups {
        parsed.push(parse_group(group, path)?);
    }
    Ok(WindowState {
        width: u32::try_from(width).unwrap_or(0),
        height: u32::try_from(height).unwrap_or(0),
        active_group: usize::try_from(active_group).unwrap_or(usize::MAX),
        groups: parsed,
    })
}

fn parse_group(value: &toml::Value, path: &Path) -> Result<GroupState, LayoutError> {
    let table = value
        .as_table()
        .ok_or_else(|| parse_error(path, "group is not a table"))?;
    let focused = table
        .get("focused")
        .and_then(toml::Value::as_integer)
        .ok_or_else(|| parse_error(path, "group focus is missing"))?;
    let panes = table
        .get("panes")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| parse_error(path, "group panes are missing"))?;
    let mut parsed_panes = Vec::with_capacity(panes.len());
    for pane in panes {
        let pane_table = pane
            .as_table()
            .ok_or_else(|| parse_error(path, "pane is not a table"))?;
        let profile = pane_table
            .get("profile")
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        let cwd = pane_table
            .get("cwd")
            .and_then(toml::Value::as_str)
            .map(|value| decode_path(value, path))
            .transpose()?;
        parsed_panes.push(PaneState { profile, cwd });
    }
    let nodes = table
        .get("nodes")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| parse_error(path, "group nodes are missing"))?;
    let mut parsed_nodes = Vec::with_capacity(nodes.len());
    for node in nodes {
        parsed_nodes.push(parse_node(node, path)?);
    }
    Ok(GroupState {
        focused: usize::try_from(focused).unwrap_or(usize::MAX),
        panes: parsed_panes,
        nodes: parsed_nodes,
    })
}

fn parse_node(value: &toml::Value, path: &Path) -> Result<TreeNode, LayoutError> {
    let table = value
        .as_table()
        .ok_or_else(|| parse_error(path, "node is not a table"))?;
    match table.get("kind").and_then(toml::Value::as_str) {
        Some("leaf") => {
            let pane = table
                .get("pane")
                .and_then(toml::Value::as_integer)
                .ok_or_else(|| parse_error(path, "leaf pane is missing"))?;
            Ok(TreeNode::Leaf {
                pane: usize::try_from(pane).unwrap_or(usize::MAX),
            })
        }
        Some("branch") => {
            let axis = match table.get("axis").and_then(toml::Value::as_str) {
                Some("columns") => SplitAxis::Columns,
                Some("rows") => SplitAxis::Rows,
                _ => return Err(parse_error(path, "branch axis is invalid")),
            };
            let ratio = table
                .get("ratio")
                .and_then(toml::Value::as_float)
                .ok_or_else(|| parse_error(path, "branch ratio is missing"))?;
            let first = table
                .get("first")
                .and_then(toml::Value::as_integer)
                .ok_or_else(|| parse_error(path, "branch first child is missing"))?;
            let second = table
                .get("second")
                .and_then(toml::Value::as_integer)
                .ok_or_else(|| parse_error(path, "branch second child is missing"))?;
            Ok(TreeNode::Branch {
                axis,
                ratio: ratio as f32,
                first: usize::try_from(first).unwrap_or(usize::MAX),
                second: usize::try_from(second).unwrap_or(usize::MAX),
            })
        }
        _ => Err(parse_error(path, "node kind is invalid")),
    }
}

fn validate_state(state: &LayoutState, path: &Path) -> Result<(), LayoutError> {
    if state.windows.len() > MAX_WINDOWS {
        return Err(parse_error(path, "too many windows"));
    }
    for window in &state.windows {
        if !(MIN_WINDOW_WIDTH..=MAX_WINDOW_DIMENSION).contains(&window.width)
            || !(MIN_WINDOW_HEIGHT..=MAX_WINDOW_DIMENSION).contains(&window.height)
        {
            return Err(parse_error(path, "window dimensions are invalid"));
        }
        if window.groups.is_empty() || window.groups.len() > MAX_GROUPS {
            return Err(parse_error(path, "window group count is invalid"));
        }
        if window.active_group >= window.groups.len() {
            return Err(parse_error(path, "active group is invalid"));
        }
        for group in &window.groups {
            validate_group(group, path)?;
        }
    }
    Ok(())
}

fn validate_group(group: &GroupState, path: &Path) -> Result<(), LayoutError> {
    if group.panes.is_empty() || group.panes.len() > MAX_PANES {
        return Err(parse_error(path, "group pane count is invalid"));
    }
    if group.focused >= group.panes.len() {
        return Err(parse_error(path, "group focus is invalid"));
    }
    for pane in &group.panes {
        if let Some(profile) = pane.profile.as_ref()
            && (profile.is_empty()
                || profile.chars().count() > MAX_PROFILE_CHARS
                || profile.chars().any(char::is_control))
        {
            return Err(parse_error(path, "profile reference is invalid"));
        }
        if let Some(cwd) = pane.cwd.as_ref()
            && (!cwd.is_absolute() || cwd.as_os_str().is_empty())
        {
            return Err(parse_error(path, "working directory is invalid"));
        }
    }
    if group.nodes.is_empty() || group.nodes.len() > MAX_NODES {
        return Err(parse_error(path, "group node count is invalid"));
    }
    let mut marks = vec![0u8; group.nodes.len()];
    let mut pane_marks = vec![false; group.panes.len()];
    let mut leaves = Vec::new();
    visit_node(0, group, &mut marks, &mut pane_marks, &mut leaves, path)?;
    if marks.iter().any(|mark| *mark != 2) {
        return Err(parse_error(path, "split tree contains an unreachable node"));
    }
    if leaves.len() != group.panes.len() {
        return Err(parse_error(path, "split tree does not match its panes"));
    }
    for (expected, pane) in leaves.iter().enumerate() {
        if *pane != expected {
            return Err(parse_error(path, "split tree leaf order is invalid"));
        }
    }
    Ok(())
}

fn visit_node(
    index: usize,
    group: &GroupState,
    marks: &mut [u8],
    pane_marks: &mut [bool],
    leaves: &mut Vec<usize>,
    path: &Path,
) -> Result<(), LayoutError> {
    let node = group
        .nodes
        .get(index)
        .ok_or_else(|| parse_error(path, "split node index is invalid"))?;
    match marks[index] {
        1 => return Err(parse_error(path, "split tree contains a cycle")),
        2 => return Err(parse_error(path, "split tree shares a child")),
        _ => {}
    }
    marks[index] = 1;
    match node {
        TreeNode::Leaf { pane } => {
            if *pane >= group.panes.len() {
                return Err(parse_error(path, "leaf pane index is invalid"));
            }
            if pane_marks[*pane] {
                return Err(parse_error(path, "split tree repeats a pane"));
            }
            pane_marks[*pane] = true;
            leaves.push(*pane);
        }
        TreeNode::Branch {
            ratio,
            first,
            second,
            ..
        } => {
            if !ratio.is_finite() || !(0.05..=0.95).contains(ratio) {
                return Err(parse_error(path, "branch ratio is invalid"));
            }
            visit_node(*first, group, marks, pane_marks, leaves, path)?;
            visit_node(*second, group, marks, pane_marks, leaves, path)?;
        }
    }
    marks[index] = 2;
    Ok(())
}

fn parse_error(path: &Path, message: &str) -> LayoutError {
    LayoutError::Parse {
        path: path.to_path_buf(),
        message: message.to_owned(),
    }
}

fn encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut encoded = String::from("hex:");
    for byte in path.as_os_str().as_bytes() {
        use std::fmt::Write;
        let _ = write!(encoded, "{byte:02x}");
    }
    encoded
}

fn decode_path(value: &str, path: &Path) -> Result<PathBuf, LayoutError> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = value
        .strip_prefix("hex:")
        .ok_or_else(|| parse_error(path, "working directory encoding is invalid"))?;
    if bytes.len() % 2 != 0 {
        return Err(parse_error(path, "working directory encoding is invalid"));
    }
    let mut decoded = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.as_bytes().as_chunks::<2>().0 {
        let text = std::str::from_utf8(pair)
            .map_err(|_| parse_error(path, "working directory encoding is invalid"))?;
        let byte = u8::from_str_radix(text, 16)
            .map_err(|_| parse_error(path, "working directory encoding is invalid"))?;
        decoded.push(byte);
    }
    Ok(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
}

struct FileLock {
    file: File,
}

impl FileLock {
    fn acquire(path: &Path) -> Result<Self, LayoutError> {
        let lock_path = lock_path_for(path);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|error| LayoutError::Io {
                path: lock_path.clone(),
                message: error.to_string(),
            })?;
        loop {
            let result =
                unsafe { libc::flock(std::os::unix::io::AsRawFd::as_raw_fd(&file), libc::LOCK_EX) };
            if result == 0 {
                return Ok(Self { file });
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(LayoutError::Io {
                    path: lock_path,
                    message: error.to_string(),
                });
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(
                std::os::unix::io::AsRawFd::as_raw_fd(&self.file),
                libc::LOCK_UN,
            );
        }
    }
}

fn lock_path_for(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".lock");
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(name),
        _ => PathBuf::from(name),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_with(path, bytes, |temp, destination| {
        fs::rename(temp, destination)
    })
}

fn write_atomic_with(
    path: &Path,
    bytes: &[u8],
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let existing_mode = match fs::metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "layout state path is a directory",
                ));
            }
            let mode = metadata.permissions().mode() & 0o7777;
            if mode & 0o200 == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "layout state file is not writable",
                ));
            }
            Some(mode)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "layout.toml".into());
    let mut temp_path = PathBuf::new();
    let mut temp_file = None;
    for _ in 0..100 {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        temp_path = parent.join(format!(".{file_name}.tmp-{}-{counter}", std::process::id()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp_path)
        {
            Ok(file) => {
                temp_file = Some(file);
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    let Some(mut temp_file) = temp_file else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot create layout temp file",
        ));
    };
    let cleanup = |error: io::Error| {
        let _ = fs::remove_file(&temp_path);
        error
    };
    if let Err(error) = temp_file.write_all(bytes) {
        return Err(cleanup(error));
    }
    if let Some(mode) = existing_mode
        && let Err(error) = temp_file.set_permissions(fs::Permissions::from_mode(mode))
    {
        return Err(cleanup(error));
    }
    if let Err(error) = temp_file.sync_all() {
        return Err(cleanup(error));
    }
    drop(temp_file);
    if let Err(error) = rename(&temp_path, path) {
        return Err(cleanup(error));
    }
    if let Ok(directory) = File::open(&parent) {
        let _ = directory.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launch::{LaunchProfiles, ResolveContext};
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            let counter = TEST_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "rterm-layout-test-{}-{counter}-{label}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn state() -> LayoutState {
        LayoutState {
            windows: vec![WindowState {
                width: 900,
                height: 600,
                active_group: 0,
                groups: vec![GroupState {
                    focused: 1,
                    panes: vec![
                        PaneState {
                            profile: Some("work".into()),
                            cwd: Some(PathBuf::from("/tmp")),
                        },
                        PaneState::default(),
                    ],
                    nodes: vec![
                        TreeNode::Branch {
                            axis: SplitAxis::Columns,
                            ratio: 0.7,
                            first: 1,
                            second: 2,
                        },
                        TreeNode::Leaf { pane: 0 },
                        TreeNode::Leaf { pane: 1 },
                    ],
                }],
            }],
        }
    }

    #[test]
    fn a_state_file_round_trips_without_session_data() {
        let dir = TestDir::new("round-trip");
        let path = dir.0.join("layout.toml");
        let store = LayoutStore::new(&path);
        store.save(&state()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(store.load().unwrap().unwrap(), state());
        assert!(!text.contains("environment"));
        assert!(!text.contains("command"));
        assert!(!text.contains("pid"));
        assert!(!text.contains("output"));
    }

    #[test]
    fn a_missing_state_file_is_not_an_error() {
        let dir = TestDir::new("missing");
        let store = LayoutStore::new(dir.0.join("layout.toml"));
        assert_eq!(store.load().unwrap(), None);
    }

    #[test]
    fn an_unsupported_version_is_rejected() {
        let dir = TestDir::new("version");
        let path = dir.0.join("layout.toml");
        fs::write(&path, "version = 99\nwindows = []\n").unwrap();
        let store = LayoutStore::new(path);
        assert!(matches!(store.load(), Err(LayoutError::Parse { .. })));
    }

    #[test]
    fn one_writer_merges_and_removes_concurrent_windows() {
        let dir = TestDir::new("windows");
        let path = dir.0.join("layout.toml");
        let service = LayoutService::start(LayoutStore::new(&path));
        let mut first = state();
        let mut second = state();
        second.windows[0].active_group = 0;
        second.windows[0].groups[0].panes[0].profile = Some("second".into());
        service.update(1, first.windows.remove(0));
        service.update(2, second.windows.remove(0));
        service.flush_blocking().unwrap();
        let loaded = LayoutStore::new(&path).load().unwrap().unwrap();
        assert_eq!(loaded.windows.len(), 2);
        assert_eq!(
            loaded.windows[1].groups[0].panes[0].profile.as_deref(),
            Some("second")
        );
        service.remove(1);
        service.flush_blocking().unwrap();
        let loaded = LayoutStore::new(path).load().unwrap().unwrap();
        assert_eq!(loaded.windows.len(), 1);
    }

    #[test]
    fn invalid_split_trees_are_rejected() {
        let dir = TestDir::new("tree");
        let path = dir.0.join("layout.toml");
        let store = LayoutStore::new(path);

        let mut shared = state();
        shared.windows[0].groups[0].nodes = vec![
            TreeNode::Branch {
                axis: SplitAxis::Columns,
                ratio: 0.5,
                first: 1,
                second: 1,
            },
            TreeNode::Leaf { pane: 0 },
        ];
        assert!(store.save(&shared).is_err());

        let mut unreachable = state();
        unreachable.windows[0].groups[0]
            .nodes
            .push(TreeNode::Leaf { pane: 0 });
        assert!(store.save(&unreachable).is_err());

        let mut repeated = state();
        repeated.windows[0].groups[0].nodes = vec![
            TreeNode::Branch {
                axis: SplitAxis::Columns,
                ratio: 0.5,
                first: 1,
                second: 2,
            },
            TreeNode::Leaf { pane: 0 },
            TreeNode::Leaf { pane: 0 },
        ];
        assert!(store.save(&repeated).is_err());

        let mut cycle = state();
        cycle.windows[0].groups[0].nodes = vec![
            TreeNode::Branch {
                axis: SplitAxis::Columns,
                ratio: 0.5,
                first: 0,
                second: 1,
            },
            TreeNode::Leaf { pane: 0 },
        ];
        assert!(store.save(&cycle).is_err());
    }

    #[test]
    fn a_deleted_or_remote_profile_falls_back_to_a_local_shell() {
        let table: toml::Table = r#"
[profiles.remote]
target = "ssh:example.invalid"
[profiles.local]
program = "/bin/sh"
"#
        .parse()
        .unwrap();
        let profiles = LaunchProfiles::from_table(&table).unwrap();
        let deleted = PaneState {
            profile: Some("missing".into()),
            cwd: None,
        };
        let remote = PaneState {
            profile: Some("remote".into()),
            cwd: None,
        };
        let local = PaneState {
            profile: Some("local".into()),
            cwd: None,
        };
        assert!(restored_spec(&deleted, &profiles).target.is_local());
        assert!(restored_spec(&remote, &profiles).target.is_local());
        assert_eq!(
            restored_spec(&local, &profiles).program,
            Some(std::ffi::OsString::from("/bin/sh"))
        );
    }

    #[test]
    fn a_missing_profile_binary_uses_the_default_shell_fallback() {
        let spec = LaunchSpec {
            profile_name: Some("broken".into()),
            program: Some("/rterm-no-such-program".into()),
            args: vec!["-l".into()],
            cwd: Some(PathBuf::from("/tmp")),
            ..LaunchSpec::default()
        };
        let fallback = default_shell_fallback(&spec);
        assert_eq!(fallback.program, None);
        assert!(fallback.args.is_empty());
        assert_eq!(fallback.cwd, Some(PathBuf::from("/tmp")));
        assert!(fallback.target.is_local());
        let mut context = ResolveContext::new("/");
        context.default_shell = Some(std::ffi::OsString::from("/bin/sh"));
        let resolved = fallback.resolve(&context).unwrap();
        assert_eq!(resolved.program, std::ffi::OsString::from("/bin/sh"));
        assert_eq!(resolved.cwd, PathBuf::from("/tmp"));
    }

    #[test]
    fn a_non_utf8_directory_round_trips() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let dir = TestDir::new("path");
        let path = dir.0.join("layout.toml");
        let mut state = state();
        let cwd = PathBuf::from(OsString::from_vec(b"/tmp/invalid-\xff".to_vec()));
        state.windows[0].groups[0].panes[0].cwd = Some(cwd.clone());
        let store = LayoutStore::new(&path);
        store.save(&state).unwrap();
        assert_eq!(
            store.load().unwrap().unwrap().windows[0].groups[0].panes[0].cwd,
            Some(cwd)
        );
    }

    #[test]
    fn a_failed_atomic_write_keeps_the_previous_file() {
        let dir = TestDir::new("atomic");
        let path = dir.0.join("layout.toml");
        fs::write(&path, b"previous").unwrap();
        let error = write_atomic_with(&path, b"replacement", |_, _| {
            Err(io::Error::other("injected rename failure"))
        })
        .unwrap_err();
        assert!(error.to_string().contains("injected rename failure"));
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        let temporaries = fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(temporaries, 0);
    }
}
