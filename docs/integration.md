# Embed a terminal

Create the pane once in a GPUI view constructor. Store the returned entity
in that view. Reuse it in each render. Each call to `Pane::new` starts a
separate shell. The host owns the surrounding sheet and shortcut policy.

```rust
use gpui_kit::{App, AppContext, Entity, Window};
use rterm::{launch::LaunchSpec, pane::Pane};
use std::path::PathBuf;

fn terminal(cwd: PathBuf, window: &mut Window, cx: &mut App) -> Entity<Pane> {
    let spec = LaunchSpec {
        cwd: Some(cwd),
        ..LaunchSpec::local()
    };
    cx.new(|cx| Pane::new(spec, window, cx))
}
```

`Pane::new` uses the built-in session preferences. A host that owns
durable settings can call `Pane::new_with_preferences` and pass the
palette, scrollback budgets, font settings and directory fallback.

Set `LaunchSpec::target` to select a container or SSH context. Use
`LaunchTarget::from_name` for values such as `podman:web` or
`ssh:host/podman:web`. `Pane::target` returns the configured target and
`Pane::target_evidence` returns its current evidence. The host can use
these values for an accessible context label.

Place the entity in a flex container that fills the available space.
Set its background to `#242424`. Give the parent a minimum height and
width of zero so the grid can shrink. Clone the entity handle to place it
in the element tree. Use its GPUI focus handle for keyboard navigation.
Inspect `Pane::busy` before dropping the last handle. The host should ask
before it destroys a busy session. Pane creation needs no standalone
window and no global theme registration.

Use `ui::notebook::NotebookSurface::Editor` for a strip that owns editor
paper. Use `Terminal` for a strip that owns a charcoal sheet. Pass
`Strip` to `tabs` with an ordered visible range and distinct selection
and close controls. Place `sheet()` below the strip. An embedded pane
does not change the owning variant.

## Ownership and events

Read the arrows from input to output. Each pane has one worker.

```mermaid
flowchart LR
    UI[GPUI pane] -->|Bounded input queue and wake pipe| W[Session worker]
    W -->|Encoded input and replies| P[PTY master]
    P -->|Output bytes| W
    W -->|VT bytes and measured size| V[Ghostty terminal]
    V -->|Damaged cells and replies| W
    W -->|Immutable snapshot and one pending wake| UI
```

`src/core/pty.rs` allocates the master and slave. The child starts a
session, acquires its controlling terminal and becomes the foreground
process group. A Linux pidfd reports exit. The worker polls the PTY,
pidfd and wake pipe. It sleeps when idle. Dropping the last session
handle closes the wake pipe. The worker reaps the child. An exited
session can still scroll, search and resize until the pane closes.

`src/core/vt.c` includes the public headers. The worker owns one opaque
adapter through `src/core/vt.rs`. The adapter uses Ghostty's default
allocator and pairs each successful allocation with its free function.
It owns the text scratch buffer. Rust copies the title and cell text
before the next operation can invalidate them. The PTY reply callback
borrows a bounded Rust buffer only during a synchronous VT write or
resize. It copies bytes without calling the terminal again. A resize
returns the in-band size report when the application enabled mode
2048. The worker appends every reply to the PTY queue. The adapter
releases encoders, iterators and render state before freeing the
terminal and callback context. No C pointers reach GPUI.

Snapshot rows use shared ownership. The worker replaces damaged rows
and coalesces notifications. GPUI can skip intermediate snapshots
without skipping VT parsing. Input is bounded at 4096 queued operations
and 8 MiB. An oversized request or queue saturation reports an error
instead of blocking the UI. The worker pauses PTY reads if the outgoing
buffer fills. A reply overflow in one call terminates the session with
an error.
Scrollback has a 32 MiB budget and a 10,000-row limit. Ghostty allocates
history in pages, so the available row count can vary.

## Accent source

`theme::install` installs one global provider for the standalone app.
The watcher subscribes before reading the initial state. It reads
`rshell/shell.json` and `rshell/tokens.toml` under the XDG config
directory. It falls back to `$HOME/.config`. It never writes these
files. Invalid edits keep the last valid result. An explicit manual
colour takes precedence over the theme and the built-in blue.
The VT palette is independent of the provider.

At rshell revision `d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9`,
`sync_wallpaper_accent` sets in-process tokens and can update compositor
borders. No public resolved wallpaper colour producer was found.
The [shared appearance proposal](interop/appearance.md) specifies a
read-only session bus service for the final resolved accent. It covers
startup, update ordering, owner changes and offline operation. It requires
a separate rshell change. The current client uses files and has no live
wallpaper subscription.

## Shared controls

The local meniscus-gpui checkout at `d7afbb7` has a label-only button.
The paper field and segmented selector were uncommitted. The checkout
had no remote to pin. rterm uses the same GPUI Kit version as rshell and
the same [projective renderer](../vendor/SOURCES.md). The local control
builders in `src/ui/controls.rs` are shared within rterm.
The port in `src/ui/controls/meniscus.rs` adapts the ghost button,
hover fade, moving reflection, pressure transform and focus treatment
from rshell's pinned controls, materials and Meniscus modules.
The search field uses the same local control layer. This is a source
copy. Check it against the pinned revision when updating either side.

For adoption by both clients, move the generic child projection layer
in `src/ui/projection.rs`, the pressure sampler and the reflection painter
into meniscus-gpui. Give its button an arbitrary child slot. Keep the
native hit target separate from the painted subtree. Export shared
material, focus, reduced motion and contrast tokens. Have rshell replace
its private ghost builders and have rterm replace its wrappers in the
same dependency upgrade. Compare both clients against the offline
reference before removing the old builders. This repository does not
change either consumer's external checkout.
