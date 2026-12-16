# rterm 0.1 verification

The native captures in this directory come from the packaged application
with an isolated home directory and shell. The red rectangle in several
images is an explicit truecolour test from the shell. The program does
not print it on startup.

## Native blur on Hyprland

Compare the packaged client with [compositor blur enabled](native/hyprland-blur.png)
and [compositor blur disabled](native/hyprland-no-blur.png). Both captures
use nested Hyprland 0.57.2 at 1360 × 928, a private bus, an isolated home
and the Intel Vulkan driver. Headless Sway hosted the nested compositor.
A Wayland version adapter limited the nested compositor's parent connection
to the advertised protocol versions. The client connected directly to
Hyprland and sent `set_blur_region` in both runs.

The vertical stripes behind the footer soften when Hyprland enables blur
with size 8 and three passes. With blur disabled, their edges remain sharp.
An advertised protocol cannot guarantee that the compositor enables the
effect. The terminal paper stays opaque in both runs. The popup uses its
own masked 25-sample GPU filter over the terminal's rendered cells. This
filter approximates the browser blur and omits the CSS saturation boost.

Run the separate repeatable popup check in the private Sway fixture with
a new capture directory. The fixture paints red and cyan bands in Bash.

```sh
app=$(nix build .# --no-link --print-out-paths)
nix develop .#smoke -c python3 scripts/smoke.py --frost /tmp/rterm-frost "$app/bin/rterm"
```

The green channel at the four test points changed from 0, 0, 255, 255
to 229, 232, 237, 240 under the menu on software Vulkan. The Intel run
measured 229, 232, 236, 240. The test also checks opaque fills
for high contrast and reduced transparency. It captures the menu across
a divider and at 1×, 4/3×, 5/3× and 2× for visual review.
Resizing can reflow the painted rows, so the numeric check runs before
changing the output scale.

The full smoke and keyboard suites passed on both renderers. Earlier
runs under load sent keys before the preferences panel or split selection
appeared. The fixture now waits for the relevant frame and still checks
the receiving shell PID. Both final runs showed all 30 markers at up to
20 Hz. Median key injection to screenshot was 57.7 ms on Intel and
91.4 ms on software Vulkan. This includes capture time.

The renderer check reverses [the local extension](../../scripts/reference-renderer.patch)
in a temporary tree before comparing five files with the rshell pin.
Regenerate the patch from the pinned sources when changing the extension.

## Earlier native results

The test used headless Sway, a private session bus and a virtual keyboard
and pointer. The application ran through `nix run .# --` with the shell's
library override removed. The smoke shell supplied its font configuration. The two runs used Mesa software
Vulkan and Intel Iris Xe graphics (ADL GT2, Mesa 26.2.6). Process maps
confirmed the respective Vulkan libraries. The Intel process opened the
GPU render node. Sway used Pixman for software and GLES2 for hardware.

| Measure | Software | Intel |
| --- | ---: | ---: |
| CPU ticks in a 3 s idle sample | 0 | 0 |
| Median Return to screenshot, 7 trials | 73.0 ms | 43.0 ms |
| Shell time to write 100,000 numbered lines | 227 ms | 248 ms |
| Distinct visual markers observed, up to 20 Hz | 30/30 | 30/30 |

Idle samples use the process user and system tick counters. A zero
difference is below the sampling resolution. The latency measurement
includes virtual input, shell execution, rendering, compositor work and
screen capture. It subtracts the explicit keyboard setup delay. Treat
it as an upper bound. The marker test sampled the screen 128 times with
software rendering and 126 times on Intel. It can detect lost visible states at this rate. It does not
measure display presentation deadlines or dropped frames at higher
refresh rates.

Bash ran in the requested directory. The PTY changed from 147 × 39 to
75 × 18 cells in the middle of typing a command. Vim saved the expected
file. Mouse selection followed by clipboard copy and paste executed the
selected test function. The close prompt preserved a running job. Ctrl+C
interrupted it. The script also checked the final visual marker, distinct
shell PIDs, split closure, a new tab, two-window accent changes, invalid
config and reset. A separate fish run checked working directory and cursor
editing with startup files disabled.

The Intel test interrupted a continuous writer with Ctrl+C, resumed
the prompt, started another writer and confirmed closing the busy split.
Both writer PIDs and the peer shell PID disappeared. F6 and Enter
opened a new tab. The run checked the search highlight and the retained
truecolour pixels after an accent change.

The test launched rterm with `NO_COLOR=1`. The interactive shell ran
[htop](native/htop.png) with a nonexistent PID filter and hidden meters
to keep host process data out of the capture. The test detected the
green header and cyan function bar. [Preferences](native/preferences.png)
shows the memory field switched off. The test also switched it back on.

A separate private Fontconfig fixture compared tab and prompt pixels
with aliases and explicit family names. Both matched. Changing both
alias targets changed both crops. The new geometry fits 147 × 39 cells
at 1360 × 928 with the smoke fonts. The 40 px status strip matches the
rcodE reference and uses one more grid row than the 24 px strip.

## Keyboard routing

The packaged Intel run used a private Wayland keyboard and a raw PTY.
The byte comparison covered Tab, Shift+Tab, Ctrl+I, Ctrl+M, Ctrl+[,
Ctrl+C, Ctrl+Space, Alt+B, arrows, paging, keypad Enter and editing keys.
F6, F10 and shifted paging reached the alternate screen. Vim saved a
literal tab and left insert mode on Ctrl+[. F10 closed htop.

Bash completed a command after toolbar, menu and search interactions.
The test checked both split pane PIDs after completion. Fish completed
a file name. The IME and full split and window runs also passed.

## Split groups

The private pointer selected each button in a [grouped tab](native/group.png).
The test checked the shell PID for each selection and after Ctrl+Tab
returned to the group. It checked that both buttons shared the top edge.
Holding Alt expanded the tab to show the [group close button](native/group-expanded.png).
The Intel run sampled 0, 4, 9, 13, 18 and 22 dark pixels across a
22 px strip of the 30 px extension. Releasing Alt hid the button.

The left pane ran a foreground job while the right pane had focus.
Cancelling the [close prompt](native/group-confirm.png) preserved both
shells and the job. Confirming it removed all three PIDs. The
[neighboring tab](native/group-closed.png) still answered with its original PID.
Both software and hardware runs passed these checks.

## Saved layout restore

The B09 native check used a private home, `XDG_STATE_HOME`, session bus, and
headless Sway compositor. It created a split, a second notebook group, and a
second window. It closed one window and confirmed that only that window was
removed from the shared state. It then ended the application with `SIGKILL`
and started `rterm --restore` against the same state file.

The restored run created four fresh shell processes with disjoint process
identifiers. Their working directories matched the saved local directory.
The state file retained the profile references, split geometry, focus, and
window order. It did not contain the profile environment value or the text
of a command run before the restart. The restored shells did not replay that
command. The text-only result was:

```text
Fresh multi-window restore, profile references and local cwd passed
```

The Rust suite covers state round trips, invalid and cyclic split trees,
shared leaves, unreachable nodes, invalid ratios and indices, concurrent
window updates, removed windows, non-UTF-8 working directories, profile
fallbacks, missing profile binaries, unsupported versions, and injected
atomic rename failures.

The final B09 gate passed rustfmt, strict Clippy, 214 unit tests, 7 CLI
tests, the path-based flake checks, and the package build. One earlier full
test run reached a timing-sensitive settings test with a stale expected
font size. Five focused reruns and the final full run passed that test.

## Search and export

The B10 gate passed rustfmt, strict Clippy with denied warnings, 225
library tests, 7 CLI tests, the path-based flake checks, and the package
build. The added tests cover an invalid expression, a pruned history, a
match that spans a soft wrap with wide characters, a match after a resize,
a large history, the logical-line export, the literal editor arguments,
and the owner-only temporary file.

The native smoke run searched a 100000 line history in the live
application. The run typed `98432`, and the capture showed the matched
row highlighted in the grid. The run then stopped at a later check.

That later check was a stale harness expectation. `Ctrl+Shift+D` and
`Ctrl+Shift+E` each create a new split branch, as documented in the
usage guide. The harness ran its peer marker in the second pane, created
a third pane, and then asserted that the second pane stopped when the
third pane closed. The product stopped the third pane, which is correct.
The same run failed at the previous commit `24cc808`, so the failure
predates B10. The harness now records the shell of the pane it closes,
asserts that this shell stops, and asserts that the peer pane keeps its
own shell.

## Harness defect

The split group phase of the harness still uses fixed tab strip
coordinates from the earlier single pair layout. It fails after the
close check above. The current strip holds two groups, one inactive with
two panes and one active with one pane. The harness must read the pane
button positions from the strip instead of using fixed coordinates. This
is a test defect, not a product defect. The product group close already
removes every shell in the group, and the harness proves that with the
group close check.

## Links and drops

The B11 change has no build or native evidence yet. The code review covers
the OSC 8 destination read, the plain text detection, the scheme rules,
the shell quoting, the drop path and the confirmation panel.

The planned gate is rustfmt, strict Clippy with denied warnings, the
workspace tests, the path-based flake checks, the package build, and the
native smoke run.

The added tests cover the allowed schemes, the refused schemes, a
malformed destination, a detected text link, the trailing punctuation of
a link, the literal quoting of a path, a quote inside a path, the
refusal of a drop in a remote session, the danger check, and the
control character preview. The core test writes an OSC 8 sequence and
reads the destination of the cells. These tests have not run yet.

The open questions are the desktop opener, which the package now finds
through `xdg-utils`, and the native pointer path, which the smoke run
does not cover yet.

The OSC 8 read costs one viewport grid lookup per cell of a row that
holds a hyperlink. A row without a hyperlink skips the lookup through
the row flag. The lookup uses the fast viewport path of the pinned
Ghostty library, but a row that covers the whole screen with one link
still pays one lookup per cell. The native run does not measure this
yet.

## Typography

The B12 change has no build or native evidence yet. The code review covers
the feature rules, the fallback list, the settings round trip and the
fixed-cell shaping.

The planned gate is rustfmt, strict Clippy with denied warnings, the
workspace tests, the path-based flake checks, the package build, and the
native smoke run.

The added tests cover the ligature rules, the user features that win
over the ligature setting, the settings round trip of the new font
keys, and the refusal of an invalid feature tag. These tests have not
run yet.

The shaper change lives in the vendored GPUI. It gives every ASCII
character its own cell when a run is shaped with a fixed cell width, so
a ligature keeps the cells of the characters it replaces. The local
patch is kept in `scripts/reference-shaper.patch`, and
`scripts/reference.py` reverses it and compares the result with the
pinned rshell bytes. That check passes with six vendor files.

The cursor, the selection and the hit test use the cells, so they stay
correct with ligatures, wide characters and combining marks. The native
run does not compare the glyph positions yet, so the visual result is
unproven.

## Graphics

The B13 change has no build or native evidence yet. The code review covers
the limits of the protocol, the transfer media, the PNG decoder, the
placement geometry and the texture cache.

The planned gate is rustfmt, strict Clippy with denied warnings, the
workspace tests, the path-based flake checks, the package build, and the
native smoke run.

The Kitty graphics API of the pinned Ghostty library was read before the
feature was enabled. The library supports the protocol at build time. The
adapter sets a storage limit of 64 MiB for the decoded images of a
session and a transfer limit of 4 MiB for one buffered escape sequence.
The file, temporary file and shared memory media stay disabled, so a
program cannot read a file of the host through the terminal. The decoder
of the library produces red, green, blue and alpha pixels, and the
adapter copies them into a buffer of the library.

The PNG decoder lives in the Rust side. It decodes into a thread-local
buffer, the adapter copies the pixels into a buffer of the library, and
the buffer is released at once. The decoder refuses an image that is
larger than 4096 pixels per side or larger than 32 MiB of pixels.

The added tests cover the stored pixels of a direct transfer, the decoded
pixels of a PNG, a payload that is not base64, a payload with the wrong
length, a transfer that uses the file medium, a transfer that is larger
than the limit, a deleted image, a replaced image, an image that scrolls
out of the viewport, a resize, and the separate storage of the alternate
screen. The unit tests of the pure rules cover the limits, the pixel
formats, the crop of an image and the destination rectangle. These tests
have not run yet.

The placement geometry comes from the render information of the library,
so the position, the grid size and the source rectangle follow a scroll
or a resize. The pane keeps one texture per image and releases it when
the image leaves the screen or when the pane closes. The texture is
uploaded as blue, green, red and alpha bytes, which is the order the
atlas of the renderer expects. The native run does not show an image
yet, so the visual result is unproven.

The pane paints the images in the same three layers as the renderer of
the library. An image with a z-index below the lower limit sits under
the cell backgrounds, an image with a negative z-index sits over the
backgrounds and under the text, and an image with a z-index of zero or
more sits over the text. The cursor is painted after every image, so an
image never hides it. The placements of a layer are painted from the
lowest z-index to the highest.

## Quick terminal

The B14 change has no build or native evidence yet. The code review covers
the command line action, the single owner lock, the socket protocol, the
session reuse, the focus return, the placement request and the reduced
motion rule.

The planned gate is rustfmt, strict Clippy with denied warnings, the
workspace tests, the path-based flake checks, the package build, and the
native smoke run under a disposable compositor with a private session bus.

The added tests cover the parsing of the action, the refusal of a
combination with a launch option, the request bytes, and the height rule
of the window. The smoke harness has a `--quick` mode that starts the
client with the action, hides the window with a second request, and shows
it again with a third one. It checks that the owner process and its shell
stay alive across the hide and that the session is the same one after the
show. These tests have not run yet.

The first request takes an exclusive lock on a file in the runtime
directory and binds a socket next to it. The files are owner-only. Later
requests connect to that socket and send one byte. The owner keeps the
session in a pane that outlives the window, so the shell keeps its state
across a hide. A hide closes the window and leaves the process alive
because the quit mode is explicit. A close from the user ends the
process. The first request waits in the same queue as the requests of the
other processes, so the order of the presses decides the order of the
actions.

The window asks for the usable area of the display and a part of its
height. The compositor owns the placement, and rterm never writes a
compositor setting. The native run has to confirm that a panel rule in
Hyprland still moves or resizes the window, that the session keeps its
size across a hide and a show, and that the shell process stays the same.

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
Release opened the menu. The split test then dragged the divider
and switched orientation.

| Scale | First tab and sheet x | First | Middle | Last |
| --- | ---: | --- | --- | --- |
| 1 | 5 | [First](native/first-3.png) | [Middle](native/middle-3.png) | [Last](native/last-3.png) |
| 4/3 | 7 | [First](native/first-4.png) | [Middle](native/middle-4.png) | [Last](native/last-4.png) |
| 5/3 | 8 | [First](native/first-5.png) | [Middle](native/middle-5.png) | [Last](native/last-5.png) |
| 2 | 10 | [First](native/first-6.png) | [Middle](native/middle-6.png) | [Last](native/last-6.png) |

The x coordinates are physical pixels. The nominal viewport was
1360 × 928 logical pixels. Sway rounds fractional output sizes.
The test scans the left edge across the first tab and sheet join.
It also captures middle and last selections for visual inspection.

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
Clippy with denied warnings, 33 Rust tests, flake checks, package build,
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
