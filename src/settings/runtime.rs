//! The non-blocking settings runtime.
//!
//! [`SettingsHandle::start`] spawns one worker thread and returns
//! at once. The worker owns the file watcher, reloads, and writes.
//! GPUI thread work stays off the file system.
//!
//! The worker watches the config parent directory. It also polls
//! the file stamp. Polling covers a missing file, a missing
//! directory, and a replaced directory. Reloads debounce for
//! 75 ms after the last detected change.
//!
//! A failed reload keeps the last good settings. The worker sends
//! [`SettingsChange::Rejected`] with the error and updates
//! [`SettingsHandle::last_error`]. A later good reload clears it.
//!
//! Updates go through an async channel. The worker re-reads the
//! latest file under the store lock for each update. See the
//! store module for the write rules.

use super::{
    SettingsStore, process_env,
    types::{Settings, SettingsError, SettingsUpdate},
};
use notify::{RecursiveMode, Watcher};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

/// How long the worker waits for a quiet file before it reloads.
const DEBOUNCE: Duration = Duration::from_millis(75);

/// How often the worker checks commands, stamps, and watch state.
const TICK: Duration = Duration::from_millis(50);

/// One message from the runtime to the caller.
// The `Settings` payload stays unboxed. Callers receive a plain
// value and do not unwrap a box at every match site.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum SettingsChange {
    /// New effective settings. Environment overrides are applied.
    Updated(Settings),
    /// A file reload failed. Last good settings stay in force.
    Rejected(SettingsError),
}

struct Command {
    update: SettingsUpdate,
    reply: async_channel::Sender<Result<Settings, SettingsError>>,
}

/// State shared by the settings handle and its worker.
#[derive(Clone)]
struct SharedState {
    current: Arc<RwLock<Settings>>,
    last_error: Arc<RwLock<Option<SettingsError>>>,
    stopped: Arc<AtomicBool>,
}

/// Handle to the settings worker.
///
/// Dropping the handle stops the worker and joins its thread.
/// The handle is not cloned. Clone receivers compete for the
/// same queue, so this type keeps one receiver.
pub struct SettingsHandle {
    // Both channel ends sit in `Option`. Drop takes them out
    // before it joins the worker. Closing the command sender
    // ends the worker loop.
    commands: Option<async_channel::Sender<Command>>,
    changes: Option<async_channel::Receiver<SettingsChange>>,
    shared: SharedState,
    worker: Option<JoinHandle<()>>,
}

impl SettingsHandle {
    /// Starts a worker for an explicit store.
    ///
    /// The worker snapshots the `RTERM_FONT`, `RTERM_UI_FONT`,
    /// and `RTERM_STATUS` values at start. Later process
    /// environment changes do not affect this handle.
    pub fn start(store: SettingsStore) -> Self {
        let mut env = HashMap::new();
        for name in ["RTERM_UI_FONT", "RTERM_FONT", "RTERM_STATUS"] {
            if let Some(value) = process_env(name) {
                env.insert(name.to_owned(), value);
            }
        }
        Self::start_inner(store, env)
    }

    /// Starts a worker at the default XDG path, if it resolves.
    pub fn start_default() -> Option<Self> {
        SettingsStore::default_store().map(Self::start)
    }

    pub(crate) fn start_inner(store: SettingsStore, env: HashMap<String, String>) -> Self {
        let initial = Settings::default().with_env_overrides(&|name| env.get(name).cloned());
        let shared = SharedState {
            current: Arc::new(RwLock::new(initial.clone())),
            last_error: Arc::new(RwLock::new(None)),
            stopped: Arc::new(AtomicBool::new(false)),
        };
        let (commands, command_rx) = async_channel::bounded(64);
        let (changes, change_rx) = async_channel::bounded(128);
        let worker_shared = shared.clone();
        let worker = thread::spawn(move || {
            worker_loop(store, env, initial, command_rx, changes, worker_shared);
        });
        Self {
            commands: Some(commands),
            changes: Some(change_rx),
            shared,
            worker: Some(worker),
        }
    }

    /// Returns the last good effective settings.
    pub fn current(&self) -> Settings {
        self.shared
            .current
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Returns the last load or write error, if it is still unfixed.
    pub fn last_error(&self) -> Option<SettingsError> {
        self.shared
            .last_error
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Stops the worker without waiting for it.
    ///
    /// The change channel closes after the worker exits. This lets an
    /// owner release a window without keeping the worker alive through
    /// a pending change read.
    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Release);
    }

    /// Waits for the next change. Returns `None` when the worker stops.
    pub async fn next_change(&self) -> Option<SettingsChange> {
        match &self.changes {
            Some(changes) => changes.recv().await.ok(),
            None => None,
        }
    }

    /// Takes a pending change without waiting.
    pub fn try_next_change(&self) -> Option<SettingsChange> {
        self.changes.as_ref()?.try_recv().ok()
    }

    /// Sends one update and waits for the worker reply.
    ///
    /// The reply is the effective settings after the write, with
    /// environment overrides applied. A failed write replies with the
    /// error. The last good settings stay in force.
    pub async fn update(&self, update: SettingsUpdate) -> Result<Settings, SettingsError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.commands
            .as_ref()
            .ok_or(SettingsError::ChannelClosed)?
            .send(Command {
                update,
                reply: reply_tx,
            })
            .await
            .map_err(|_| SettingsError::ChannelClosed)?;
        reply_rx
            .recv()
            .await
            .map_err(|_| SettingsError::ChannelClosed)?
    }

    /// Blocking form of [`SettingsHandle::update`].
    ///
    /// This blocks the calling thread on a channel. Do not call
    /// it from the GPUI thread. Prefer [`SettingsHandle::update`].
    pub fn update_blocking(&self, update: SettingsUpdate) -> Result<Settings, SettingsError> {
        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.commands
            .as_ref()
            .ok_or(SettingsError::ChannelClosed)?
            .send_blocking(Command {
                update,
                reply: reply_tx,
            })
            .map_err(|_| SettingsError::ChannelClosed)?;
        reply_rx
            .recv_blocking()
            .map_err(|_| SettingsError::ChannelClosed)?
    }
}

impl Drop for SettingsHandle {
    fn drop(&mut self) {
        self.stop();
        // Close both channel ends first. The worker then sees
        // the closed command channel on its next tick and
        // returns. A full change queue cannot block the join.
        self.commands.take();
        self.changes.take();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[derive(Clone, PartialEq)]
struct Stamp {
    len: Option<u64>,
    modified: Option<SystemTime>,
    mode: Option<u32>,
}

fn stamp_of(path: &Path) -> Stamp {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(metadata) => Stamp {
            len: Some(metadata.len()),
            modified: metadata.modified().ok(),
            mode: Some(metadata.permissions().mode() & 0o7777),
        },
        Err(_) => Stamp {
            len: None,
            modified: None,
            mode: None,
        },
    }
}

fn watched_dir_for(path: &Path) -> Option<PathBuf> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    parent
        .ancestors()
        .find(|candidate| candidate.is_dir())
        .map(Path::to_path_buf)
}

fn subscribe(
    path: &Path,
    wake: mpsc::SyncSender<()>,
) -> Option<(notify::RecommendedWatcher, PathBuf)> {
    let watched = watched_dir_for(path)?;
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !event.kind.is_access()
        {
            let _ = wake.try_send(());
        }
    })
    .ok()?;
    watcher.watch(&watched, RecursiveMode::NonRecursive).ok()?;
    Some((watcher, watched))
}

struct WorkerState {
    last_good: Settings,
    reported_error: Option<SettingsError>,
}

impl WorkerState {
    fn publish(
        &mut self,
        settings: Settings,
        current: &Arc<RwLock<Settings>>,
        last_error: &Arc<RwLock<Option<SettingsError>>>,
        changes: &async_channel::Sender<SettingsChange>,
        force: bool,
    ) -> bool {
        let changed = force || settings != self.last_good;
        self.last_good = settings.clone();
        *current.write().unwrap_or_else(|p| p.into_inner()) = settings.clone();
        *last_error.write().unwrap_or_else(|p| p.into_inner()) = None;
        self.reported_error = None;
        if changed {
            // Keep the newest snapshots. A stalled observer must not block writes.
            if changes
                .force_send(SettingsChange::Updated(settings))
                .is_err()
            {
                return false;
            }
        }
        true
    }

    /// Records an error and returns true when it is new.
    fn record_error(
        &mut self,
        error: SettingsError,
        last_error: &Arc<RwLock<Option<SettingsError>>>,
    ) -> bool {
        let is_new = self.reported_error.as_ref() != Some(&error);
        *last_error.write().unwrap_or_else(|p| p.into_inner()) = Some(error.clone());
        self.reported_error = Some(error);
        is_new
    }

    fn reject(
        &mut self,
        error: SettingsError,
        last_error: &Arc<RwLock<Option<SettingsError>>>,
        changes: &async_channel::Sender<SettingsChange>,
    ) -> bool {
        if !self.record_error(error.clone(), last_error) {
            return true;
        }
        changes.force_send(SettingsChange::Rejected(error)).is_ok()
    }
}

fn worker_loop(
    store: SettingsStore,
    env: HashMap<String, String>,
    initial: Settings,
    commands: async_channel::Receiver<Command>,
    changes: async_channel::Sender<SettingsChange>,
    shared: SharedState,
) {
    let current = shared.current;
    let last_error = shared.last_error;
    let stopped = shared.stopped;
    let env_lookup = move |name: &str| env.get(name).cloned();
    let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
    // Keep one sender alive so the wake channel never disconnects.
    let _wake_keepalive = wake_tx.clone();
    let mut watcher = subscribe(store.path(), wake_tx.clone());
    let mut state = WorkerState {
        last_good: initial,
        reported_error: None,
    };

    // First load. A missing file gives defaults. An invalid file
    // reports the error after the defaults become current.
    match store.load_with_env(&env_lookup) {
        Ok(settings) => {
            if !state.publish(settings, &current, &last_error, &changes, true) {
                return;
            }
        }
        Err(error) => {
            if !state.reject(error, &last_error, &changes) {
                return;
            }
        }
    }

    let mut seen_stamp = stamp_of(store.path());
    let mut reload_at: Option<Instant> = None;

    loop {
        if stopped.load(Ordering::Acquire) {
            return;
        }
        // Commands first. A write updates the stamp below, so the
        // watcher reload after our own rename sees no change.
        let mut closed = false;
        loop {
            match commands.try_recv() {
                Ok(command) => {
                    let result = store.apply_update_with_env(&command.update, &env_lookup);
                    let alive = match &result {
                        Ok(settings) => {
                            let _ = command.reply.send_blocking(Ok(settings.clone()));
                            state.publish(settings.clone(), &current, &last_error, &changes, false)
                        }
                        Err(error) => {
                            let _ = command.reply.send_blocking(Err(error.clone()));
                            // The caller receives the write error in the
                            // update reply. Do not also report it as a
                            // file reload failure.
                            *last_error.write().unwrap_or_else(|p| p.into_inner()) =
                                Some(error.clone());
                            true
                        }
                    };
                    if !alive {
                        return;
                    }
                    seen_stamp = stamp_of(store.path());
                    reload_at = None;
                }
                Err(async_channel::TryRecvError::Empty) => break,
                Err(async_channel::TryRecvError::Closed) => {
                    closed = true;
                    break;
                }
            }
        }
        if closed {
            return;
        }

        match wake_rx.recv_timeout(TICK) {
            Ok(()) => {
                while wake_rx.try_recv().is_ok() {}
                reload_at = Some(Instant::now() + DEBOUNCE);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // The keepalive sender prevents this. Treat it as
                // a tick so polling still drives reloads.
            }
        }

        // Rebuild the watch when the directory appears, vanishes,
        // or is replaced. Events on the nearest existing ancestor
        // plus the stamp poll cover creation.
        let desired = watched_dir_for(store.path());
        let current_watch = watcher.as_ref().map(|(_, watched)| watched.clone());
        if desired != current_watch {
            if desired.is_some() {
                watcher = subscribe(store.path(), wake_tx.clone());
            } else {
                watcher = None;
            }
        }

        let stamp = stamp_of(store.path());
        if stamp != seen_stamp {
            seen_stamp = stamp;
            reload_at = Some(Instant::now() + DEBOUNCE);
        }

        if reload_at.is_some_and(|at| Instant::now() >= at) {
            reload_at = None;
            match store.load_with_env(&env_lookup) {
                Ok(settings) => {
                    if !state.publish(settings, &current, &last_error, &changes, false) {
                        return;
                    }
                }
                Err(error) => {
                    if !state.reject(error, &last_error, &changes) {
                        return;
                    }
                }
            }
            seen_stamp = stamp_of(store.path());
        }
    }
}
