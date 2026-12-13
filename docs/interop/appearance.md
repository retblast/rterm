# Shared appearance API proposal

Use one read-only session D-Bus service for the accent of all desktop
apps in the session. rshell owns the decision. Each client receives the
same opaque sRGB colour and derives its own contrast-safe UI tokens.
The first version covers a single session accent. It has no settings
editor, wallpaper reader or per-output policy.

This is a design for a future integration. No service or client has
been installed. The manual configuration watcher in rterm still works
independently.

## Current boundary

At rshell revision `d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9`,
`src/theme/tokens.rs` selects a resolved wallpaper accent, then the
manual preference, then the merged theme colour. The wallpaper flag in
`shell.json` says whether to use the wallpaper. It does not contain
the resolved colour. The persistent checkout at `8d8af3b` lacks the
manual step in its token selection. Check the target branch before
adopting the producer.

The existing `rshell.sock` in `src/services/command_server.rs` handles
individual command requests. Neither inspected revision exposes a live
accent subscription. The session bus provides owner changes and
multicast signals. rshell already depends on zbus. Keep the command
socket and compositor settings unchanged.

## Data flow

Follow the arrows from the shell's inputs to each app's local theme.

```mermaid
flowchart LR
    A[Preferences and theme] -->|Manual and fallback colours| B[rshell tokens]
    W[Wallpaper runtime] -->|Current image accent| B
    B -->|Committed accent| S[Appearance1 service]
    S -->|Snapshot and updates| C[Shared client in each app]
    F[Read-only config watcher] -->|Fallback while offline| C
    C -->|Accent changes| G[GPUI theme provider]
    G -->|Invalidate affected views| V[Windows and panels]
```

## Version 1 contract

Use the session bus name and interface `org.rshell.Appearance1` at
`/org/rshell/Appearance1`. The [introspection XML](org.rshell.Appearance1.xml)
defines the proposed wire format. Any toolkit can consume it.
`GetSnapshot()` returns three values. The `Changed` signal carries the
same three values in the same order. Every message is a full snapshot.

| Field | D-Bus type | Meaning |
| --- | --- | --- |
| generation | `t` | Unsigned 64-bit counter. Start at 1 on each name acquisition. |
| accent_rgb | `u` | Unsigned 32-bit opaque sRGB in `0x00RRGGBB`. Black is valid. |
| source | `s` | `wallpaper`, `manual` or `theme`. Theme includes built-in defaults. |

For example, generation 42, `0x00009192`, `manual` represents
`#009192`. Clients may ignore unknown source strings. Reject generation
zero or a nonzero top colour byte. Keep the last valid value from the
current owner through a malformed update and request a fresh snapshot.
Do not send wallpaper paths, pixels, window contents or other settings.
The service has no write methods. Session peers can supply untrusted
data. Never treat the signal as authority to open a resource or perform
an action. Add a parallel interface for incompatible future changes.

## Producer in rshell

1. Build the initial snapshot from committed tokens in
   `src/ui/shell/root.rs` before acquiring the well-known name. Export
   the object before announcing ownership. Expose the latest value
   through a short in-memory read. Run bus I/O off the UI thread.
2. Publish after the combined preference and wallpaper update in
   `src/ui/shell/config.rs`. Publish after accepted wallpaper completions
   in `src/ui/shell/wallpaper.rs`, including slideshow transitions.
   Ignore late results from superseded image loads. Route any future
   theme reload through the same publication point.
3. Compare the final RGB and source with the previous pair. On a change,
   increment the generation and replace the cached snapshot before
   signalling. Never emit intermediate preference states. An unchanged
   RGB with a changed source still advances the generation.
4. If bus ownership fails, continue normal shell rendering. Retry with
   bounded backoff. Never displace another live owner.

## Client shared by rterm, rcodE and future applications

Put the protocol types and subscription state in a small toolkit-neutral
Rust crate. Ship the XML beside it for other languages. Keep the GPUI
adapter in the shared UI library. Use one connection and one provider
per app process. A new window reads the cached theme synchronously.

1. Start the existing read-only file watcher and retain its latest valid
   fallback. Use manual, theme and built-in colours in that order. Never
   guess a wallpaper colour. Keep this path current while online.
2. Subscribe to name ownership and appearance changes before requesting
   the current owner. Reconcile any ownership changes that race the
   lookup. Address the snapshot call to that unique owner and avoid
   auto-starting rshell. Use a one-second timeout.
3. Track a local connection epoch, the unique owner and its highest
   generation. Accept a full signal during the initial call. Discard
   older or duplicate generations and replies from prior owners or
   connections. A generation gap needs no replay.
4. While a valid owner is online, use the resolved snapshot directly.
   A late file event must not override it. On owner loss, timeout or
   bus disconnect, publish the warm fallback. Clear the old generation.
   On a new owner, repeat the handshake. Reconnect after a bus failure
   with jittered exponential backoff from 250 ms to 30 seconds. Stay
   subscribed when the bus is healthy but the name is absent.
5. Coalesce pending updates to the newest snapshot. On the GPUI thread,
   recompute chrome tokens from immutable defaults only when RGB changes.
   Preserve terminal palettes, selection, scroll position, focus, PTYs
   and editor state. Stop the worker when the last client drops.

## Rollout and acceptance

| Stage | Owner | Evidence required |
| --- | --- | --- |
| Contract | Shared client | Validate XML, bindings and a fake producer on a private bus. Test startup races, invalid payloads, skipped generations and stale replies. |
| Producer | rshell | Compare snapshots with the actual selected tokens for manual edits, theme fallback, wallpaper enable and disable, rapid image changes and slideshows. |
| First consumer | rterm | Run two windows and a split. Replace and restart the producer, then restart the private bus. Verify fallback, reconnection, no idle polling and unchanged ANSI pixels and shell PIDs. |
| Adoption | rcodE and other apps | Compare the same generation and RGB across processes. Verify editor selection, paper contrast and independent terminal colours. |

Changes to rshell and the shared libraries require separate approval.
Keep the standalone fallback through rollout. Do not claim live wallpaper
sync until a real producer and at least one consumer pass the session test.
