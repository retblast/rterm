# rterm 0.1 verification

The native captures in this directory come from the packaged application
with an isolated home directory and shell. The red rectangle in several
images is an explicit truecolour test from the shell. The program does
not print it on startup.

## Native results

The test used headless Sway, a private session bus and a virtual keyboard
and pointer. The application ran through `nix run .# --` with the shell's
library and font overrides removed. The two runs used Mesa software
Vulkan and Intel Iris Xe graphics (ADL GT2, Mesa 26.2.6). Process maps
confirmed the respective Vulkan libraries. The Intel process opened the
GPU render node. Sway used Pixman for software and GLES2 for hardware.

| Measure | Software | Intel |
| --- | ---: | ---: |
| CPU ticks in a 3 s idle sample | 0 | 0 |
| Median Return to screenshot, 7 trials | 70.9 ms | 41.7 ms |
| Shell time to write 100,000 numbered lines | 139 ms | 76 ms |
| Distinct visual markers observed, up to 20 Hz | 30/30 | 30/30 |

Idle samples use the process user and system tick counters. A zero
difference is below the sampling resolution. The latency measurement
includes virtual input, shell execution, rendering, compositor work and
screen capture. It subtracts the explicit keyboard setup delay. Treat
it as an upper bound. The marker test sampled the screen 123 times in
each run. It can detect lost visible states at this rate. It does not
measure display presentation deadlines or dropped frames at higher
refresh rates.

Bash ran in the requested directory. The PTY changed from 144 × 38 to
72 × 16 cells in the middle of typing a command. Vim saved the expected
file. Mouse selection followed by clipboard copy and paste executed the
selected test function. The close prompt preserved a running job. Ctrl+C
interrupted it. The script also checked the final visual marker, distinct
shell PIDs, split closure, a new tab, two-window accent changes, invalid
config and reset. A separate fish run checked working directory and cursor
editing with startup files disabled.

A repeat on Intel interrupted a continuous writer with Ctrl+C, resumed
the prompt, started another writer and confirmed closing the busy split.
Both writer PIDs and the peer shell PID disappeared. F6 and Enter
opened a new tab. The run checked the search highlight and the retained
truecolour pixels after an accent change. The repeat measured 40.7 ms
median input to capture and 160 ms for the numbered output.

## Screenshots

| State | Native evidence |
| --- | --- |
| Shell and grid | [Initial window](native/shell.png), [resize](native/resize.png), [Vim](native/editor.png) |
| Input | [Selection](native/selection.png), [search](native/search.png), [busy close](native/confirm.png), [continuous output](native/busy-split.png) |
| Controls | [Press](native/press.png), [held drag](native/held.png), [release](native/release.png), [menu](native/menu.png) |
| Sessions | [Columns](native/split.png), [divider drag](native/drag.png), [rows](native/rows.png), [narrow](native/narrow.png) |
| Colour | [Truecolour](native/colour.png), [manual accent](native/accent.png), [two windows](native/windows.png) |

The pointer pressed the menu near its upper left and moved toward its
lower right. The harness waited 80 ms before each held capture and
240 ms after release, in addition to input dispatch and capture time.
The grid pixels were identical across the two held states. Release
opened the menu. The only change in the unobscured grid crop was the
7 × 19 pixel cursor interior. The divider moved from x = 679 to about
x = 809.

| Scale | First tab and sheet x | First | Middle | Last |
| --- | ---: | --- | --- | --- |
| 1 | 11 | [First](native/first-3.png) | [Middle](native/middle-3.png) | [Last](native/last-3.png) |
| 4/3 | 15 | [First](native/first-4.png) | [Middle](native/middle-4.png) | [Last](native/last-4.png) |
| 5/3 | 18 | [First](native/first-5.png) | [Middle](native/middle-5.png) | [Last](native/last-5.png) |
| 2 | 22 | [First](native/first-6.png) | [Middle](native/middle-6.png) | [Last](native/last-6.png) |

The x coordinates are physical pixels. The nominal viewport was
1360 × 928 logical pixels. Sway rounds fractional output sizes.
A 76 × 6 logical pixel band through each active join was uniformly
`#242424` in all 12 images. The magnified 4/3 captures show the straight
first edge and the two concave joins on later tabs.

## Browser and build checks

Firefox opened the supplied offline bundle at 1360 × 928. Views 01, 06,
09 and 10 show the menu, embedded pane, standalone terminal and empty
project. The native window omits the fixture toolbar, wallpaper and fake
status. Its opaque chrome looks lighter than the browser's glass over
wallpaper. Font fallback, real session titles and the live status strip
also change spacing. The browser and native controls use different
renderers. The drift script checks seven shared CSS and JavaScript
blocks and five renderer files against the rshell pin.

The [build guide](../usage.md) lists the commands. Shell entry, rustfmt,
Clippy with denied warnings, 22 Rust tests, flake checks, package build,
the headless target and the packaged smoke runs passed. The embedding
example compiled as a library. The first hover test exposed a duplicate
style registration. The corrected build passed the pointer tests.
The Intel driver could not configure a Pixman-only display surface.
The hardware check now uses a GLES2 compositor and an explicit render
node.

A private virtual KWin 6.8.3 session advertised background effects.
The packaged client sent a blur region request. This checks protocol
use only. It does not measure the visible blur radius.

The synthetic Wayland input method sent [preedit text](native/preedit.png)
and then [committed Japanese text](native/committed.png). The test
checks the underline across four cells and the exact UTF-8 line that
Bash wrote to a private file. It does not exercise a candidate window.

## Coverage limits

- No live wallpaper producer was available. The tests use injected
  colours for wallpaper precedence and real file events for manual edits.
- The embedded editor variant has no live rcodE integration. Sidebar
  toggles and split restoration inside rcodE remain unverified.
- Native tests used a disposable compositor. They do not establish
  accuracy for every Hyprland scaling policy, screen reader, input
  method, font or keyboard layout.
- The Sway runs used the opaque fallback. No automatic desktop
  accessibility preference sync was tested.
- No long-duration soak or daily application compatibility survey was
  performed. Keep a second terminal available during initial use.
