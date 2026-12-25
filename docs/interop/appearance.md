# Shared appearance integration

rterm consumes the Meniscus appearance service for its chrome accent.
The service is read-only. One provider publishes a complete appearance
snapshot for the session. Each client validates the snapshot and applies
the accent independently. Terminal ANSI and truecolour output never use
this accent.

## Contract

The contract lives in `meniscus-core` at
`c7239a664d6bca5895fd0e26b33e47e5c2367a0b`, in
`core/src/appearance.rs`. The service uses the session bus name and
interface `org.meniscus.Appearance1` at `/org/meniscus/Appearance1`.
It has two members.

- `GetSnapshot() -> s` returns the current JSON snapshot.
- `Changed(s)` signals a full replacement snapshot.

The JSON object is versioned. The reader uses version `1`.

| Field | Type | Meaning |
| --- | --- | --- |
| `version` | number | Schema version. Reject values other than `1`. |
| `generation` | number | Provider generation. Accept only a strictly newer value while connected. |
| `accent` | string, optional | Opaque or translucent sRGB in `#RRGGBB` or `#RRGGBBAA` form. |
| `reducedMotion` | boolean | Provider requests reduced motion. |
| `highContrast` | boolean | Provider requests high contrast. |
| `reducedTransparency` | boolean | Provider requests reduced transparency. |
| `powerSaver` | boolean | Provider requests power saving. |

For example:

```json
{
  "version": 1,
  "generation": 42,
  "accent": "#009192",
  "reducedMotion": false,
  "highContrast": false,
  "reducedTransparency": false,
  "powerSaver": false
}
```

The provider is `rcomp` (`src/preferences/bus.rs`), which builds
snapshots from rshell settings, Meniscus policy and the preference
overlay. The old `org.rshell.Appearance1` proposal and its XML file are
superseded.

Treat every payload as untrusted. Ignore invalid JSON, wrong versions,
stale generations, duplicate generations and non-opaque accents. The
service has no write methods and authorises no application action.

## Client

`meniscus-client` owns the D-Bus connection on a background thread.
`AppearanceClient::spawn` subscribes to `Changed`, calls
`GetSnapshot`, validates payloads with `AppearanceState` and retries
with backoff from 250 ms to 30 s. The client keeps only the latest
pending snapshot.

`src/theme/appearance.rs` is a small adapter over that client. It keeps
the rshell file watcher alive as the standalone fallback. The effective
accent follows this order.

1. The accepted snapshot accent, when the snapshot has an opaque accent.
2. The latest valid colour from `rshell/shell.json` and
   `rshell/tokens.toml`.
3. The built-in blue.

A late file change stays warm while a snapshot accent is active. A
snapshot with no accent falls back to the latest file colour. Snapshot
accessibility flags do not override rterm's own settings in this
version; the preferences window remains the source for high contrast,
reduced motion and reduced transparency.

```mermaid
flowchart LR
    A[rshell config files] -->|Warm fallback accent| C[rterm accent adapter]
    S[org.meniscus.Appearance1] -->|JSON snapshot| M[meniscus-client]
    M -->|Accepted snapshot| C
    C -->|Accent u32| T[GPUI theme provider]
    T -->|Chrome tokens| W[Windows and popups]
```

The adapters and token mapping are tested without a session bus. The
shared client owns protocol validation and retry logic in its own test
suite.

## Known limits

At the pinned Meniscus revision, `AppearanceClient` publishes accepted
snapshots only. It does not emit an owner-change or disconnect event.
rterm therefore keeps the last accepted snapshot when the provider
disappears, matching `AppearanceState::mark_disconnected`, which keeps
the last valid snapshot. A provider restart on the same bus is observed
again when the client reconnects after a D-Bus stream error. Test live
provider replacement against a real provider before claiming otherwise.
