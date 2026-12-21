//! Session-bus consumer for the `org.meniscus.Appearance1` accent service.
//!
//! The file watcher remains the offline fallback. While a bus owner has
//! supplied a valid snapshot, that snapshot wins and the fallback is only
//! kept warm. The service is never activated: snapshot calls use the
//! owner's unique name and carry the no-auto-start flag.
use async_io::Timer;
use futures_lite::{future, stream::StreamExt};
use meniscus_core::appearance::{
    APPEARANCE_INTERFACE, APPEARANCE_PATH, APPEARANCE_SCHEMA_VERSION, AppearanceSnapshot,
};
use std::{
    future::Future,
    pin::Pin,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zbus::{
    Connection, MatchRule, MessageStream, Proxy,
    fdo::DBusProxy,
    message::{Message, Type},
    proxy::{CacheProperties, MethodFlags},
};

const BUS_NAME: &str = APPEARANCE_INTERFACE;
const PATH: &str = APPEARANCE_PATH;
const INTERFACE: &str = APPEARANCE_INTERFACE;
const DBUS_BUS_PATH: &str = "/org/freedesktop/DBus";
const DBUS_BUS_INTERFACE: &str = "org.freedesktop.DBus";
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(1);
const OWNER_LOOKUP_TIMEOUT: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const BACKOFF_MIN_MS: u64 = 250;
const BACKOFF_MAX_MS: u64 = 30_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Snapshot {
    generation: u64,
    /// Optional RGB accent override (`0x00RRGGBB`) from the bus.
    /// `None` means no override, so the local fallback accent stays active.
    accent: Option<u32>,
}

impl Snapshot {
    fn parse(payload: &str) -> Option<Self> {
        let parsed: AppearanceSnapshot = serde_json::from_str(payload).ok()?;
        // Generation zero is reserved and schema version must match.
        if parsed.version != APPEARANCE_SCHEMA_VERSION || parsed.generation == 0 {
            return None;
        }
        let accent = parsed
            .accent
            .map(|c| (u32::from(c.red) << 16) | (u32::from(c.green) << 8) | u32::from(c.blue));
        Some(Self {
            generation: parsed.generation,
            accent,
        })
    }
}

/// Jittered exponential backoff: 250 ms doubling to a 30 s cap, plus up to
/// one quarter of the exponential value as jitter. `jitter` is in `[0, 1]`.
fn reconnect_delay(attempt: u32, jitter: f64) -> Duration {
    let mut exponential = BACKOFF_MIN_MS;
    for _ in 0..attempt {
        exponential = (exponential * 2).min(BACKOFF_MAX_MS);
        if exponential >= BACKOFF_MAX_MS {
            break;
        }
    }
    let jitter = jitter.clamp(0.0, 1.0);
    let extra = (exponential as f64 * jitter / 4.0) as u64;
    Duration::from_millis((exponential + extra).min(BACKOFF_MAX_MS))
}

fn jitter() -> f64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (nanos % 1024) as f64 / 1024.0
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingSnapshot {
    epoch: u64,
    request: u64,
    owner: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Effect {
    Publish(u32),
    FetchOwner {
        epoch: u64,
        lookup: u64,
    },
    FetchSnapshot {
        epoch: u64,
        request: u64,
        owner: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    Connected {
        epoch: u64,
    },
    Disconnected {
        epoch: u64,
    },
    OwnerResolved {
        epoch: u64,
        lookup: u64,
        owner: Option<String>,
    },
    OwnerChanged {
        epoch: u64,
        name: String,
        old_owner: Option<String>,
        new_owner: Option<String>,
    },
    Signal {
        epoch: u64,
        sender: String,
        snapshot: Option<Snapshot>,
    },
    SnapshotReply {
        epoch: u64,
        request: u64,
        owner: String,
        snapshot: Option<Snapshot>,
    },
    Fallback(u32),
}

/// Pure owner/generation tracking. The bus loop feeds it plain events in
/// whatever order the bus produced them; it decides which values are stale
/// and what the worker must do next.
#[derive(Debug)]
struct Tracker {
    epoch: u64,
    fallback: u32,
    published: u32,
    owner: Option<String>,
    highest_generation: Option<u64>,
    active: Option<u32>,
    pending_lookup: Option<u64>,
    next_lookup: u64,
    pending_snapshot: Option<PendingSnapshot>,
    next_request: u64,
}

impl Tracker {
    fn new(fallback: u32) -> Self {
        Self {
            epoch: 0,
            fallback,
            published: fallback,
            owner: None,
            highest_generation: None,
            active: None,
            pending_lookup: None,
            next_lookup: 0,
            pending_snapshot: None,
            next_request: 0,
        }
    }

    fn epoch(&self) -> u64 {
        self.epoch
    }

    fn effective(&self) -> u32 {
        self.active.unwrap_or(self.fallback)
    }

    fn publish_if_changed(&self, effects: &mut Vec<Effect>) {
        // `handle` syncs `published` from the effects before returning.
        let effective = self.effective();
        if effective != self.published {
            effects.push(Effect::Publish(effective));
        }
    }

    fn fetch_snapshot(&mut self, effects: &mut Vec<Effect>) {
        if self.pending_snapshot.is_some() {
            return;
        }
        let Some(owner) = self.owner.clone() else {
            return;
        };
        let request = self.next_request;
        self.next_request += 1;
        self.pending_snapshot = Some(PendingSnapshot {
            epoch: self.epoch,
            request,
            owner: owner.clone(),
        });
        effects.push(Effect::FetchSnapshot {
            epoch: self.epoch,
            request,
            owner,
        });
    }

    fn accept(&mut self, snapshot: Snapshot, effects: &mut Vec<Effect>) {
        if let Some(highest) = self.highest_generation
            && snapshot.generation <= highest
        {
            return;
        }
        self.highest_generation = Some(snapshot.generation);
        self.active = snapshot.accent;
        self.publish_if_changed(effects);
    }

    fn adopt_owner(&mut self, new_owner: Option<String>, effects: &mut Vec<Effect>) {
        if self.owner == new_owner {
            return;
        }
        self.owner = new_owner;
        self.highest_generation = None;
        self.active = None;
        self.pending_snapshot = None;
        self.pending_lookup = None;
        self.publish_if_changed(effects);
        if self.owner.is_some() {
            self.fetch_snapshot(effects);
        }
    }

    fn handle(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event {
            Event::Fallback(accent) => {
                self.fallback = accent;
                self.publish_if_changed(&mut effects);
            }
            Event::Connected { epoch } => {
                self.epoch = epoch;
                self.owner = None;
                self.highest_generation = None;
                self.active = None;
                self.pending_snapshot = None;
                let lookup = self.next_lookup;
                self.next_lookup += 1;
                self.pending_lookup = Some(lookup);
                self.publish_if_changed(&mut effects);
                effects.push(Effect::FetchOwner { epoch, lookup });
            }
            Event::Disconnected { epoch } => {
                if epoch != self.epoch {
                    return effects;
                }
                self.owner = None;
                self.highest_generation = None;
                self.active = None;
                self.pending_snapshot = None;
                self.pending_lookup = None;
                self.publish_if_changed(&mut effects);
            }
            Event::OwnerResolved {
                epoch,
                lookup,
                owner,
            } => {
                if epoch != self.epoch || self.pending_lookup != Some(lookup) {
                    return effects;
                }
                self.pending_lookup = None;
                self.adopt_owner(owner, &mut effects);
            }
            Event::OwnerChanged {
                epoch,
                name,
                old_owner: _,
                new_owner,
            } => {
                if epoch != self.epoch || name != BUS_NAME {
                    return effects;
                }
                // Duplicate notifications for the owner we already track
                // must not reset the generation or drop a pending call.
                if self.owner != new_owner {
                    self.adopt_owner(new_owner, &mut effects);
                }
            }
            Event::Signal {
                epoch,
                sender,
                snapshot,
            } => {
                if epoch != self.epoch || self.owner.as_deref() != Some(sender.as_str()) {
                    return effects;
                }
                match snapshot {
                    Some(snapshot) => self.accept(snapshot, &mut effects),
                    // Keep the last valid value from this owner and ask for
                    // a fresh snapshot, unless one is already in flight.
                    None => self.fetch_snapshot(&mut effects),
                }
            }
            Event::SnapshotReply {
                epoch,
                request,
                owner,
                snapshot,
            } => {
                let Some(pending) = self.pending_snapshot.clone() else {
                    return effects;
                };
                if pending.epoch != epoch
                    || pending.request != request
                    || pending.owner != owner
                    || self.owner.as_deref() != Some(owner.as_str())
                {
                    return effects;
                }
                self.pending_snapshot = None;
                if let Some(snapshot) = snapshot {
                    self.accept(snapshot, &mut effects);
                }
                // Errors, timeouts and malformed replies keep any active
                // value from this owner; the effective value is unchanged.
            }
        }
        for effect in &effects {
            if let Effect::Publish(accent) = effect {
                self.published = *accent;
            }
        }
        effects
    }
}

fn parse_changed(message: &Message) -> Option<(String, Option<Snapshot>)> {
    let header = message.header();
    if header.message_type() != Type::Signal
        || header.path().map(|p| p.as_str()) != Some(PATH)
        || header.interface().map(|i| i.as_str()) != Some(INTERFACE)
        || header.member().map(|m| m.as_str()) != Some("Changed")
    {
        return None;
    }
    let sender = header.sender()?.as_str().to_owned();
    let snapshot = message
        .body()
        .deserialize::<String>()
        .ok()
        .and_then(|payload| Snapshot::parse(&payload));
    Some((sender, snapshot))
}

fn parse_owner_changed(message: &Message) -> Option<(String, Option<String>, Option<String>)> {
    let header = message.header();
    if header.message_type() != Type::Signal
        || header.path().map(|p| p.as_str()) != Some(DBUS_BUS_PATH)
        || header.interface().map(|i| i.as_str()) != Some(DBUS_BUS_INTERFACE)
        || header.member().map(|m| m.as_str()) != Some("NameOwnerChanged")
    {
        return None;
    }
    let (name, old_owner, new_owner) = message
        .body()
        .deserialize::<(String, String, String)>()
        .ok()?;
    let owned = |value: String| if value.is_empty() { None } else { Some(value) };
    Some((name, owned(old_owner), owned(new_owner)))
}

async fn subscribe(conn: &Connection) -> Result<(MessageStream, MessageStream), ()> {
    let subscribe = async {
        let changed_rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(BUS_NAME)?
            .path(PATH)?
            .interface(INTERFACE)?
            .member("Changed")?
            .build();
        let changed = MessageStream::for_match_rule(changed_rule, conn, Some(64)).await?;
        let owner_rule = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(DBUS_BUS_INTERFACE)?
            .path(DBUS_BUS_PATH)?
            .interface(DBUS_BUS_INTERFACE)?
            .member("NameOwnerChanged")?
            .add_arg(BUS_NAME)?
            .build();
        let owner = MessageStream::for_match_rule(owner_rule, conn, Some(64)).await?;
        Ok::<_, zbus::Error>((changed, owner))
    };
    subscribe.await.map_err(|_: zbus::Error| ())
}

async fn lookup_owner(conn: &Connection) -> Result<Option<String>, ()> {
    let proxy = DBusProxy::builder(conn)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|_: zbus::Error| ())?;
    let name = zbus::names::BusName::try_from(BUS_NAME).map_err(|_: zbus::names::Error| ())?;
    match proxy.get_name_owner(name).await {
        Ok(owner) => Ok(Some(owner.as_str().to_owned())),
        Err(zbus::fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(_) => Err(()),
    }
}

async fn fetch_snapshot(conn: Connection, owner: &str) -> Option<Snapshot> {
    let proxy: Proxy<'_> = zbus::proxy::Builder::new(&conn)
        .destination(owner)
        .ok()?
        .path(PATH)
        .ok()?
        .interface(INTERFACE)
        .ok()?
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .ok()?;
    enum Race {
        Done(Result<Option<String>, zbus::Error>),
        Timeout,
    }
    let call = async move {
        Race::Done(
            proxy
                .call_with_flags("GetSnapshot", MethodFlags::NoAutoStart.into(), &())
                .await,
        )
    };
    let timer = async {
        Timer::after(SNAPSHOT_TIMEOUT).await;
        Race::Timeout
    };
    match future::race(call, timer).await {
        Race::Done(Ok(Some(payload))) => Snapshot::parse(&payload),
        _ => None,
    }
}

fn spawn_snapshot(
    conn: Connection,
    tx: async_channel::Sender<Event>,
    epoch: u64,
    request: u64,
    owner: String,
) {
    thread::spawn(move || {
        let snapshot = async_io::block_on(fetch_snapshot(conn, &owner));
        let _ = tx.send_blocking(Event::SnapshotReply {
            epoch,
            request,
            owner,
            snapshot,
        });
    });
}

async fn connect(address: &Option<String>) -> Option<Connection> {
    let builder = match address {
        Some(address) => zbus::connection::Builder::address(address.as_str()),
        None => zbus::connection::Builder::session(),
    };
    let builder = builder.ok()?.method_timeout(SNAPSHOT_TIMEOUT);
    enum Race {
        Done(Option<Connection>),
        Timeout,
    }
    let build = async move { Race::Done(builder.build().await.ok()) };
    let timer = async {
        Timer::after(CONNECT_TIMEOUT).await;
        Race::Timeout
    };
    match future::race(build, timer).await {
        Race::Done(conn) => conn,
        Race::Timeout => None,
    }
}

struct ConnectOutcome {
    epoch: u64,
    conn: Option<Connection>,
}

fn spawn_connect(tx: async_channel::Sender<ConnectOutcome>, address: Option<String>, epoch: u64) {
    thread::spawn(move || {
        let conn = async_io::block_on(connect(&address));
        let _ = tx.send_blocking(ConnectOutcome { epoch, conn });
    });
}

enum HandshakeResult {
    Ready {
        changed: Box<MessageStream>,
        owner: Box<MessageStream>,
        owner_name: Option<String>,
    },
    Failed,
}

struct HandshakeOutcome {
    epoch: u64,
    lookup: u64,
    result: HandshakeResult,
}

async fn handshake(conn: Connection, epoch: u64, lookup: u64) -> HandshakeOutcome {
    let finish = |result| HandshakeOutcome {
        epoch,
        lookup,
        result,
    };
    enum SubscribeRace {
        Done(Box<Result<(MessageStream, MessageStream), ()>>),
        Timeout,
    }
    let subscribe_conn = conn.clone();
    let subscribe_call =
        async move { SubscribeRace::Done(Box::new(subscribe(&subscribe_conn).await)) };
    let subscribe_timer = async {
        Timer::after(OWNER_LOOKUP_TIMEOUT).await;
        SubscribeRace::Timeout
    };
    let (changed, owner_stream) = match future::race(subscribe_call, subscribe_timer).await {
        SubscribeRace::Done(boxed) => match *boxed {
            Ok(streams) => streams,
            Err(()) => return finish(HandshakeResult::Failed),
        },
        SubscribeRace::Timeout => return finish(HandshakeResult::Failed),
    };
    enum Race {
        Done(Result<Option<String>, ()>),
        Timeout,
    }
    let lookup_call = lookup_owner(&conn);
    let call = async move { Race::Done(lookup_call.await) };
    let timer = async {
        Timer::after(OWNER_LOOKUP_TIMEOUT).await;
        Race::Timeout
    };
    let owner_name = match future::race(call, timer).await {
        Race::Done(Ok(owner_name)) => owner_name,
        _ => return finish(HandshakeResult::Failed),
    };
    finish(HandshakeResult::Ready {
        changed: Box::new(changed),
        owner: Box::new(owner_stream),
        owner_name,
    })
}

fn spawn_handshake(
    conn: Connection,
    tx: async_channel::Sender<HandshakeOutcome>,
    epoch: u64,
    lookup: u64,
) {
    thread::spawn(move || {
        let outcome = async_io::block_on(handshake(conn, epoch, lookup));
        let _ = tx.send_blocking(outcome);
    });
}

enum Wake {
    Backoff,
    Fallback(u32),
    FallbackClosed,
    Snapshot(Event),
    Connect(ConnectOutcome),
    Handshake(Box<HandshakeOutcome>),
    Changed {
        epoch: u64,
        message: Option<Result<Message, zbus::Error>>,
    },
    OwnerChanged {
        epoch: u64,
        message: Option<Result<Message, zbus::Error>>,
    },
    Closed {
        epoch: u64,
    },
    Pending,
}

fn backoff_future(delay: Duration) -> Pin<Box<dyn Future<Output = Wake> + Send>> {
    Box::pin(async move {
        Timer::after(delay).await;
        Wake::Backoff
    })
}

/// Apply tracker effects. Returns `true` when the published channel is
/// closed and the worker must stop, plus any owner lookup to start.
async fn apply_effects(
    effects: Vec<Effect>,
    publish_tx: &async_channel::Sender<u32>,
    conn: &Option<Connection>,
    snapshot_tx: &async_channel::Sender<Event>,
) -> (bool, Option<(u64, u64)>) {
    let mut fetch_owner = None;
    for effect in effects {
        match effect {
            Effect::Publish(accent) => {
                if publish_tx.send(accent).await.is_err() {
                    return (true, fetch_owner);
                }
            }
            Effect::FetchOwner { epoch, lookup } => {
                fetch_owner = Some((epoch, lookup));
            }
            Effect::FetchSnapshot {
                epoch,
                request,
                owner,
            } => {
                if let Some(conn) = conn {
                    spawn_snapshot(conn.clone(), snapshot_tx.clone(), epoch, request, owner);
                }
            }
        }
    }
    (false, fetch_owner)
}

pub(super) fn start(
    fallback_rx: async_channel::Receiver<u32>,
    publish_tx: async_channel::Sender<u32>,
) {
    thread::spawn(move || run_with_address(None, fallback_rx, publish_tx));
}

fn run_with_address(
    address: Option<String>,
    fallback_rx: async_channel::Receiver<u32>,
    publish_tx: async_channel::Sender<u32>,
) {
    async_io::block_on(async move {
        run(address, fallback_rx, publish_tx).await;
    });
}

async fn run(
    address: Option<String>,
    fallback_rx: async_channel::Receiver<u32>,
    publish_tx: async_channel::Sender<u32>,
) {
    let mut tracker = Tracker::new(super::BLUE);
    let mut fallback_rx = Some(fallback_rx);
    let (snapshot_tx, snapshot_rx) = async_channel::unbounded::<Event>();
    let (connect_tx, connect_rx) = async_channel::unbounded::<ConnectOutcome>();
    let (handshake_tx, handshake_rx) = async_channel::unbounded::<HandshakeOutcome>();

    let mut next_epoch = 0u64;
    let mut connecting_epoch;
    let mut connecting = true;
    next_epoch += 1;
    connecting_epoch = next_epoch;
    spawn_connect(connect_tx.clone(), address.clone(), connecting_epoch);

    let mut active_epoch: Option<u64> = None;
    let mut conn: Option<Connection> = None;
    let mut changed_stream: Option<MessageStream> = None;
    let mut owner_stream: Option<MessageStream> = None;
    let mut handshake_pending = false;
    let mut backoff: Option<Pin<Box<dyn Future<Output = Wake> + Send>>> = None;
    let mut attempt = 0u32;

    loop {
        let wake = {
            let changed = async {
                match changed_stream.as_mut() {
                    Some(stream) => Wake::Changed {
                        epoch: active_epoch.unwrap_or(0),
                        message: stream.next().await,
                    },
                    None => future::pending().await,
                }
            };
            let owner_changed = async {
                match owner_stream.as_mut() {
                    Some(stream) => Wake::OwnerChanged {
                        epoch: active_epoch.unwrap_or(0),
                        message: stream.next().await,
                    },
                    None => future::pending().await,
                }
            };
            let closed = async {
                match conn.as_ref() {
                    Some(conn) => {
                        conn.closed().await;
                        Wake::Closed {
                            epoch: active_epoch.unwrap_or(0),
                        }
                    }
                    None => future::pending().await,
                }
            };
            let backoff_wake = async {
                match backoff.as_mut() {
                    Some(timer) => timer.as_mut().await,
                    None => future::pending().await,
                }
            };
            let fallback = async {
                match fallback_rx.as_ref() {
                    Some(rx) => match rx.recv().await {
                        Ok(accent) => Wake::Fallback(accent),
                        Err(_) => Wake::FallbackClosed,
                    },
                    None => future::pending().await,
                }
            };
            let streams = future::race(changed, owner_changed);
            let connected = future::race(closed, backoff_wake);
            let io = future::race(
                async {
                    match snapshot_rx.recv().await {
                        Ok(event) => Wake::Snapshot(event),
                        Err(_) => Wake::Pending,
                    }
                },
                fallback,
            );
            let outcomes = future::race(
                async {
                    match connect_rx.recv().await {
                        Ok(outcome) => Wake::Connect(outcome),
                        Err(_) => Wake::Pending,
                    }
                },
                async {
                    match handshake_rx.recv().await {
                        Ok(outcome) => Wake::Handshake(Box::new(outcome)),
                        Err(_) => Wake::Pending,
                    }
                },
            );
            future::race(future::race(streams, connected), future::race(io, outcomes)).await
        };

        match wake {
            Wake::Pending => {}
            Wake::FallbackClosed => {
                fallback_rx = None;
            }
            Wake::Fallback(accent) => {
                let effects = tracker.handle(Event::Fallback(accent));
                if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                    .await
                    .0
                {
                    return;
                }
            }
            Wake::Snapshot(event) => {
                let effects = tracker.handle(event);
                if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                    .await
                    .0
                {
                    return;
                }
            }
            Wake::Connect(outcome) => {
                if !connecting || outcome.epoch != connecting_epoch {
                    continue;
                }
                connecting = false;
                match outcome.conn {
                    Some(new_conn) => {
                        active_epoch = Some(outcome.epoch);
                        conn = Some(new_conn);
                        let effects = tracker.handle(Event::Connected {
                            epoch: outcome.epoch,
                        });
                        let (stop, fetch_owner) =
                            apply_effects(effects, &publish_tx, &conn, &snapshot_tx).await;
                        if stop {
                            return;
                        }
                        if let (Some((epoch, lookup)), Some(conn)) = (fetch_owner, conn.clone()) {
                            handshake_pending = true;
                            spawn_handshake(conn, handshake_tx.clone(), epoch, lookup);
                        }
                    }
                    None => {
                        let effects = tracker.handle(Event::Disconnected {
                            epoch: tracker.epoch(),
                        });
                        changed_stream = None;
                        owner_stream = None;
                        conn = None;
                        active_epoch = None;
                        handshake_pending = false;
                        backoff = Some(backoff_future(reconnect_delay(attempt, jitter())));
                        attempt += 1;
                        if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                            .await
                            .0
                        {
                            return;
                        }
                    }
                }
            }
            Wake::Handshake(outcome) => {
                if !handshake_pending || active_epoch != Some(outcome.epoch) {
                    continue;
                }
                handshake_pending = false;
                match outcome.result {
                    HandshakeResult::Ready {
                        changed,
                        owner,
                        owner_name,
                    } => {
                        attempt = 0;
                        changed_stream = Some(*changed);
                        owner_stream = Some(*owner);
                        let effects = tracker.handle(Event::OwnerResolved {
                            epoch: outcome.epoch,
                            lookup: outcome.lookup,
                            owner: owner_name,
                        });
                        if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                            .await
                            .0
                        {
                            return;
                        }
                    }
                    HandshakeResult::Failed => {
                        let effects = tracker.handle(Event::Disconnected {
                            epoch: outcome.epoch,
                        });
                        changed_stream = None;
                        owner_stream = None;
                        conn = None;
                        active_epoch = None;
                        backoff = Some(backoff_future(reconnect_delay(attempt, jitter())));
                        attempt += 1;
                        if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                            .await
                            .0
                        {
                            return;
                        }
                    }
                }
            }
            Wake::Backoff => {
                backoff = None;
                next_epoch += 1;
                connecting_epoch = next_epoch;
                connecting = true;
                spawn_connect(connect_tx.clone(), address.clone(), connecting_epoch);
            }
            Wake::Changed { epoch, message } => {
                if active_epoch != Some(epoch) {
                    continue;
                }
                match message {
                    Some(Ok(message)) => {
                        if let Some((sender, snapshot)) = parse_changed(&message) {
                            let effects = tracker.handle(Event::Signal {
                                epoch,
                                sender,
                                snapshot,
                            });
                            if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                                .await
                                .0
                            {
                                return;
                            }
                        }
                    }
                    _ => {
                        let effects = tracker.handle(Event::Disconnected { epoch });
                        changed_stream = None;
                        owner_stream = None;
                        conn = None;
                        active_epoch = None;
                        handshake_pending = false;
                        backoff = Some(backoff_future(reconnect_delay(attempt, jitter())));
                        attempt += 1;
                        if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                            .await
                            .0
                        {
                            return;
                        }
                    }
                }
            }
            Wake::OwnerChanged { epoch, message } => {
                if active_epoch != Some(epoch) {
                    continue;
                }
                match message {
                    Some(Ok(message)) => {
                        if let Some((name, old_owner, new_owner)) = parse_owner_changed(&message) {
                            let effects = tracker.handle(Event::OwnerChanged {
                                epoch,
                                name,
                                old_owner,
                                new_owner,
                            });
                            if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                                .await
                                .0
                            {
                                return;
                            }
                        }
                    }
                    _ => {
                        let effects = tracker.handle(Event::Disconnected { epoch });
                        changed_stream = None;
                        owner_stream = None;
                        conn = None;
                        active_epoch = None;
                        handshake_pending = false;
                        backoff = Some(backoff_future(reconnect_delay(attempt, jitter())));
                        attempt += 1;
                        if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                            .await
                            .0
                        {
                            return;
                        }
                    }
                }
            }
            Wake::Closed { epoch } => {
                if active_epoch != Some(epoch) {
                    continue;
                }
                let effects = tracker.handle(Event::Disconnected { epoch });
                changed_stream = None;
                owner_stream = None;
                conn = None;
                active_epoch = None;
                handshake_pending = false;
                backoff = Some(backoff_future(reconnect_delay(attempt, jitter())));
                attempt += 1;
                if apply_effects(effects, &publish_tx, &conn, &snapshot_tx)
                    .await
                    .0
                {
                    return;
                }
            }
        }
        if publish_tx.is_closed() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(generation: u64, accent: u32) -> Snapshot {
        Snapshot {
            generation,
            accent: Some(accent),
        }
    }

    fn snapshot_json(version: u32, generation: u64, accent: Option<u32>) -> String {
        let mut value = serde_json::json!({
            "version": version,
            "generation": generation,
            "reducedMotion": false,
            "highContrast": false,
            "reducedTransparency": false,
            "powerSaver": false,
        });
        if let Some(rgb) = accent {
            value["accent"] = serde_json::json!(format!("#{rgb:06x}"));
        }
        value.to_string()
    }

    #[test]
    fn snapshot_validation() {
        assert_eq!(
            Snapshot::parse(&snapshot_json(
                APPEARANCE_SCHEMA_VERSION,
                0,
                Some(0x0011_2233)
            )),
            None
        );
        assert_eq!(
            Snapshot::parse(&snapshot_json(
                APPEARANCE_SCHEMA_VERSION + 1,
                1,
                Some(0x0011_2233)
            )),
            None
        );
        assert_eq!(Snapshot::parse("not json"), None);
        assert_eq!(
            Snapshot::parse(&snapshot_json(
                APPEARANCE_SCHEMA_VERSION,
                1,
                Some(0x0000_0000)
            )),
            Some(Snapshot {
                generation: 1,
                accent: Some(0),
            })
        );
        assert_eq!(
            Snapshot::parse(&snapshot_json(APPEARANCE_SCHEMA_VERSION, 9, None)),
            Some(Snapshot {
                generation: 9,
                accent: None,
            })
        );
    }

    #[test]
    fn reconnect_delay_bounds() {
        assert_eq!(reconnect_delay(0, 0.0), Duration::from_millis(250));
        assert_eq!(reconnect_delay(3, 0.0), Duration::from_millis(2000));
        assert_eq!(reconnect_delay(100, 0.0), Duration::from_millis(30_000));
        assert_eq!(reconnect_delay(100, 1.0), Duration::from_millis(30_000));
        for attempt in 0..12 {
            let delay = reconnect_delay(attempt, 1.0);
            assert!(delay >= Duration::from_millis(250));
            assert!(delay <= Duration::from_millis(30_500));
        }
    }

    #[test]
    fn fallback_then_bus_then_warm_fallback() {
        let mut tracker = Tracker::new(0x111111);
        assert_eq!(
            tracker.handle(Event::Fallback(0x222222)),
            vec![Effect::Publish(0x222222)]
        );
        assert_eq!(
            tracker.handle(Event::Connected { epoch: 1 }),
            vec![Effect::FetchOwner {
                epoch: 1,
                lookup: 0
            }]
        );
        assert_eq!(
            tracker.handle(Event::OwnerResolved {
                epoch: 1,
                lookup: 0,
                owner: Some(":1.10".into()),
            }),
            vec![Effect::FetchSnapshot {
                epoch: 1,
                request: 0,
                owner: ":1.10".into(),
            }]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 0,
                owner: ":1.10".into(),
                snapshot: Some(snapshot(5, 0x00ab_cdef)),
            }),
            vec![Effect::Publish(0x00ab_cdef)]
        );
        // A late file change must not override the live owner.
        assert_eq!(tracker.handle(Event::Fallback(0x333333)), vec![]);
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(6, 0x0001_0203)),
            }),
            vec![Effect::Publish(0x0001_0203)]
        );
        assert_eq!(
            tracker.handle(Event::OwnerChanged {
                epoch: 1,
                name: BUS_NAME.into(),
                old_owner: Some(":1.10".into()),
                new_owner: None,
            }),
            vec![Effect::Publish(0x333333)]
        );
    }

    #[test]
    fn signal_before_reply_wins_over_stale_reply() {
        let mut tracker = Tracker::new(0x111111);
        tracker.handle(Event::Connected { epoch: 1 });
        tracker.handle(Event::OwnerResolved {
            epoch: 1,
            lookup: 0,
            owner: Some(":1.10".into()),
        });
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(7, 0x00aa_aaaa)),
            }),
            vec![Effect::Publish(0x00aa_aaaa)]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 0,
                owner: ":1.10".into(),
                snapshot: Some(snapshot(6, 0x00bb_bbbb)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Disconnected { epoch: 1 }),
            vec![Effect::Publish(0x111111)]
        );
    }

    #[test]
    fn former_owner_replies_and_duplicate_changes_are_ignored() {
        let mut tracker = Tracker::new(0x111111);
        tracker.handle(Event::Connected { epoch: 1 });
        tracker.handle(Event::OwnerResolved {
            epoch: 1,
            lookup: 0,
            owner: Some(":1.10".into()),
        });
        tracker.handle(Event::SnapshotReply {
            epoch: 1,
            request: 0,
            owner: ":1.10".into(),
            snapshot: Some(snapshot(9, 0x0012_3456)),
        });
        // Duplicate owner notification keeps generation 9.
        assert_eq!(
            tracker.handle(Event::OwnerChanged {
                epoch: 1,
                name: BUS_NAME.into(),
                old_owner: Some(":1.9".into()),
                new_owner: Some(":1.10".into()),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(9, 0x0022_2222)),
            }),
            vec![]
        );
        // Replacement resets the per-owner generation.
        assert_eq!(
            tracker.handle(Event::OwnerChanged {
                epoch: 1,
                name: BUS_NAME.into(),
                old_owner: Some(":1.10".into()),
                new_owner: Some(":1.20".into()),
            }),
            vec![
                Effect::Publish(0x111111),
                Effect::FetchSnapshot {
                    epoch: 1,
                    request: 1,
                    owner: ":1.20".into(),
                },
            ]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 0,
                owner: ":1.10".into(),
                snapshot: Some(snapshot(99, 0x0099_9999)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(100, 0x0099_9999)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 1,
                owner: ":1.20".into(),
                snapshot: Some(snapshot(1, 0x0044_4444)),
            }),
            vec![Effect::Publish(0x0044_4444)]
        );
    }

    #[test]
    fn malformed_signal_refetches_and_reply_failure_keeps_active() {
        let mut tracker = Tracker::new(0x111111);
        tracker.handle(Event::Connected { epoch: 1 });
        tracker.handle(Event::OwnerResolved {
            epoch: 1,
            lookup: 0,
            owner: Some(":1.10".into()),
        });
        tracker.handle(Event::SnapshotReply {
            epoch: 1,
            request: 0,
            owner: ":1.10".into(),
            snapshot: Some(snapshot(3, 0x00aa_aa01)),
        });
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: None,
            }),
            vec![Effect::FetchSnapshot {
                epoch: 1,
                request: 1,
                owner: ":1.10".into(),
            }]
        );
        // Already pending: do not pile up another call.
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: None,
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 1,
                owner: ":1.10".into(),
                snapshot: None,
            }),
            vec![]
        );
        // Generation 3 still belongs to the kept active value, 4 advances.
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(3, 0x00bb_bb02)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(4, 0x00cc_cc03)),
            }),
            vec![Effect::Publish(0x00cc_cc03)]
        );
    }

    #[test]
    fn source_only_change_advances_generation_without_publishing() {
        let mut tracker = Tracker::new(0x111111);
        tracker.handle(Event::Connected { epoch: 1 });
        tracker.handle(Event::OwnerResolved {
            epoch: 1,
            lookup: 0,
            owner: Some(":1.10".into()),
        });
        tracker.handle(Event::SnapshotReply {
            epoch: 1,
            request: 0,
            owner: ":1.10".into(),
            snapshot: Some(snapshot(3, 0x00aa_aa01)),
        });
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(4, 0x00aa_aa01)),
            }),
            vec![]
        );
        // Generation 4 is now the accepted watermark for this owner.
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(4, 0x00bb_bb02)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(5, 0x00bb_bb02)),
            }),
            vec![Effect::Publish(0x00bb_bb02)]
        );
    }

    #[test]
    fn stale_epoch_and_stale_lookup_are_ignored() {
        let mut tracker = Tracker::new(0x111111);
        tracker.handle(Event::Connected { epoch: 1 });
        tracker.handle(Event::OwnerResolved {
            epoch: 1,
            lookup: 0,
            owner: Some(":1.10".into()),
        });
        tracker.handle(Event::SnapshotReply {
            epoch: 1,
            request: 0,
            owner: ":1.10".into(),
            snapshot: Some(snapshot(9, 0x0099_9999)),
        });
        assert_eq!(
            tracker.handle(Event::Disconnected { epoch: 1 }),
            vec![Effect::Publish(0x111111)]
        );
        assert_eq!(
            tracker.handle(Event::Signal {
                epoch: 1,
                sender: ":1.10".into(),
                snapshot: Some(snapshot(10, 0x0010_1010)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::Connected { epoch: 2 }),
            vec![Effect::FetchOwner {
                epoch: 2,
                lookup: 1
            }]
        );
        assert_eq!(
            tracker.handle(Event::OwnerResolved {
                epoch: 2,
                lookup: 0,
                owner: Some(":1.10".into()),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::OwnerResolved {
                epoch: 2,
                lookup: 1,
                owner: Some(":1.10".into()),
            }),
            vec![Effect::FetchSnapshot {
                epoch: 2,
                request: 1,
                owner: ":1.10".into(),
            }]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 1,
                request: 1,
                owner: ":1.10".into(),
                snapshot: Some(snapshot(50, 0x0050_5050)),
            }),
            vec![]
        );
        assert_eq!(
            tracker.handle(Event::SnapshotReply {
                epoch: 2,
                request: 1,
                owner: ":1.10".into(),
                snapshot: Some(snapshot(1, 0x0001_0101)),
            }),
            vec![Effect::Publish(0x0001_0101)]
        );
    }

    #[test]
    fn parse_changed_message() {
        let valid_payload = snapshot_json(APPEARANCE_SCHEMA_VERSION, 7, Some(0));
        let message = Message::signal(PATH, INTERFACE, "Changed")
            .unwrap()
            .sender(":1.42")
            .unwrap()
            .build(&valid_payload)
            .unwrap();
        assert_eq!(
            parse_changed(&message),
            Some((
                ":1.42".to_owned(),
                Some(Snapshot {
                    generation: 7,
                    accent: Some(0),
                })
            ))
        );
        let invalid_payload = snapshot_json(APPEARANCE_SCHEMA_VERSION + 1, 7, Some(0));
        let invalid = Message::signal(PATH, INTERFACE, "Changed")
            .unwrap()
            .sender(":1.42")
            .unwrap()
            .build(&invalid_payload)
            .unwrap();
        assert_eq!(parse_changed(&invalid), Some((":1.42".to_owned(), None)));
        let wrong = Message::signal(PATH, INTERFACE, "Other")
            .unwrap()
            .sender(":1.42")
            .unwrap()
            .build(&valid_payload)
            .unwrap();
        assert_eq!(parse_changed(&wrong), None);
    }

    #[test]
    fn parse_owner_changed_message() {
        let message = Message::signal(DBUS_BUS_PATH, DBUS_BUS_INTERFACE, "NameOwnerChanged")
            .unwrap()
            .sender("org.freedesktop.DBus")
            .unwrap()
            .build(&(BUS_NAME.to_owned(), ":1.10".to_owned(), String::new()))
            .unwrap();
        assert_eq!(
            parse_owner_changed(&message),
            Some((BUS_NAME.to_owned(), Some(":1.10".to_owned()), None))
        );
    }

    struct BusGuard(std::process::Child);

    impl Drop for BusGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn spawn_private_bus(path: &std::path::Path) -> (String, BusGuard) {
        use std::io::{BufRead, BufReader};
        let address = format!("unix:path={}", path.display());
        // A build sandbox has no system session.conf. This bus serves
        // only the test clients and never activates desktop services.
        let config = path.with_extension("conf");
        std::fs::write(
            &config,
            r#"<busconfig>
                <type>session</type>
                <listen>unix:tmpdir=/tmp</listen>
                <policy context="default">
                    <allow send_destination="*"/>
                    <allow receive_sender="*"/>
                    <allow own="*"/>
                </policy>
            </busconfig>"#,
        )
        .unwrap();
        let mut guard = BusGuard(
            std::process::Command::new("dbus-daemon")
                .args([
                    &format!("--config-file={}", config.display()),
                    "--nofork",
                    &format!("--address={address}"),
                    "--print-address=1",
                ])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .expect("private bus requires dbus-daemon"),
        );
        let mut ready = String::new();
        BufReader::new(guard.0.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        std::fs::remove_file(config).unwrap();
        assert!(ready.trim().starts_with(&address), "bus address {ready:?}");
        // Omit the GUID so the client can reconnect after a daemon restart.
        (address, guard)
    }

    enum ProducerCommand {
        Publish(Snapshot),
        Shutdown,
    }

    fn spawn_producer(
        address: String,
        initial: Snapshot,
        reply_delay: Duration,
    ) -> async_channel::Sender<ProducerCommand> {
        let (tx, rx) = async_channel::bounded(8);
        thread::spawn(move || {
            async_io::block_on(async move {
                let Ok(builder) = zbus::connection::Builder::address(address.as_str()) else {
                    return;
                };
                let Ok(conn) = builder.build().await else {
                    return;
                };
                if conn.request_name(BUS_NAME).await.is_err() {
                    return;
                }
                let mut stream = MessageStream::from(&conn);
                let mut state = initial;
                loop {
                    enum ProducerWake {
                        Message(Option<Result<Message, zbus::Error>>),
                        Command(ProducerCommand),
                        End,
                    }
                    let message_wake = async { ProducerWake::Message(stream.next().await) };
                    let command_wake = async {
                        match rx.recv().await {
                            Ok(command) => ProducerWake::Command(command),
                            Err(_) => ProducerWake::End,
                        }
                    };
                    match future::race(message_wake, command_wake).await {
                        ProducerWake::End => break,
                        ProducerWake::Command(ProducerCommand::Shutdown) => break,
                        ProducerWake::Command(ProducerCommand::Publish(published)) => {
                            state = published;
                            let body = snapshot_json(
                                APPEARANCE_SCHEMA_VERSION,
                                state.generation,
                                state.accent,
                            );
                            let _ = conn
                                .emit_signal(None::<&str>, PATH, INTERFACE, "Changed", &body)
                                .await;
                        }
                        ProducerWake::Message(Some(Ok(message))) => {
                            let header = message.header();
                            if header.message_type() == Type::MethodCall
                                && header.member().map(|m| m.as_str()) == Some("GetSnapshot")
                            {
                                let captured = state.clone();
                                let reply_conn = conn.clone();
                                thread::spawn(move || {
                                    async_io::block_on(async move {
                                        if !reply_delay.is_zero() {
                                            Timer::after(reply_delay).await;
                                        }
                                        let body = snapshot_json(
                                            APPEARANCE_SCHEMA_VERSION,
                                            captured.generation,
                                            captured.accent,
                                        );
                                        let call_header = message.header();
                                        let _ = reply_conn.reply(&call_header, &body).await;
                                    });
                                });
                            }
                        }
                        ProducerWake::Message(_) => {}
                    }
                }
            });
        });
        tx
    }

    fn next_effective(rx: &async_channel::Receiver<u32>) -> u32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            match rx.try_recv() {
                Ok(accent) => return accent,
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(std::time::Instant::now() < deadline, "no effective accent");
                    thread::sleep(Duration::from_millis(10));
                }
                Err(async_channel::TryRecvError::Closed) => panic!("effective channel closed"),
            }
        }
    }

    fn assert_no_effective(rx: &async_channel::Receiver<u32>, span: Duration) {
        let deadline = std::time::Instant::now() + span;
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(accent) => panic!("unexpected effective accent {accent:#08x}"),
                Err(async_channel::TryRecvError::Empty) => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(async_channel::TryRecvError::Closed) => {
                    panic!("effective channel closed")
                }
            }
        }
    }

    #[test]
    fn private_bus_signal_before_reply_restart_and_bus_loss() {
        let socket_path = std::env::temp_dir().join(format!(
            "rterm-appearance-bus-{}-{}.sock",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_file(&socket_path);
        let (address, guard) = spawn_private_bus(&socket_path);
        let (fallback_tx, fallback_rx) = async_channel::bounded(8);
        let (effective_tx, effective_rx) = async_channel::bounded(8);
        let worker_address = address.clone();
        thread::spawn(move || {
            run_with_address(Some(worker_address), fallback_rx, effective_tx);
        });
        fallback_tx.send_blocking(0x0011_1111).unwrap();
        assert_eq!(next_effective(&effective_rx), 0x0011_1111);

        let producer = spawn_producer(
            address.clone(),
            snapshot(1, 0x00aa_aaaa),
            Duration::from_millis(700),
        );
        thread::sleep(Duration::from_millis(250));
        producer
            .send_blocking(ProducerCommand::Publish(snapshot(2, 0x00bb_bbbb)))
            .unwrap();
        assert_eq!(next_effective(&effective_rx), 0x00bb_bbbb);
        // The delayed generation-1 reply must not replace generation 2.
        thread::sleep(Duration::from_millis(900));
        assert_no_effective(&effective_rx, Duration::from_millis(300));

        // While the owner is online a new fallback is kept warm only.
        fallback_tx.send_blocking(0x0033_3333).unwrap();
        assert_no_effective(&effective_rx, Duration::from_millis(400));
        producer.send_blocking(ProducerCommand::Shutdown).unwrap();
        assert_eq!(next_effective(&effective_rx), 0x0033_3333);

        // A replacement owner restarts at generation 1 and still wins.
        let _replacement =
            spawn_producer(address.clone(), snapshot(1, 0x0044_4444), Duration::ZERO);
        assert_eq!(next_effective(&effective_rx), 0x0044_4444);

        drop(guard);
        assert_eq!(next_effective(&effective_rx), 0x0033_3333);

        // Restart the bus at the same socket path. The consumer must
        // reconnect with a fresh epoch and accept the new owner's
        // generation-1 snapshot.
        let (_restarted_address, restarted_guard) = spawn_private_bus(&socket_path);
        let _restarted_producer =
            spawn_producer(address.clone(), snapshot(1, 0x0055_5555), Duration::ZERO);
        assert_eq!(next_effective(&effective_rx), 0x0055_5555);
        drop(restarted_guard);
        let _ = std::fs::remove_file(&socket_path);
    }
}
