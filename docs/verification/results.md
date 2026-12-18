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

The split group phase of the harness used fixed tab strip coordinates from
the earlier single pair layout. It failed after the close check above. The
strip holds two groups, one inactive with two panes and one active with one
pane. The harness now locates the active group in the strip and derives the
tab centres from it. The group close check passes. The menu checks count
their rows from the end of the current menu, and the frost check waits for
the settings worker before it samples the panel.

## Links and drops

The B11 gate passed on 16 December 2026. Rustfmt, strict Clippy with
denied warnings, the 259 library tests, the 7 command-line tests, the
path-based flake checks and the package build passed. The packaged
binary also passed the full native smoke suite under the private Sway
fixture.

The added tests cover the allowed schemes, the refused schemes, a
malformed destination, a detected text link, the trailing punctuation of
a link, the literal quoting of a path, a quote inside a path, the
refusal of a drop in a remote session, the danger check, and the
control character preview. The core test writes an OSC 8 sequence and
reads the destination of the cells.

The desktop opener is available through `xdg-utils`. The native checks
cover the pointer path and a real drop. The `--links` mode writes an OSC 8
link and a plain text link, moves the virtual pointer over both of them,
holds the control key with a virtual keyboard and clicks. The confirmation
panel appears in the capture, Enter calls the desktop opener of the
isolated home with the exact destination, and Escape closes the panel
without calling the opener.

The `--drops` mode drags a file from a private peer client into the grid.
The compositor sends the file list, the pane reads it in the background and
the release ends the drag. The shell receives the path as one quoted
argument and writes it to a private file.

The first native run of the drop found a defect in the vendored window
loop. The loop kept the keyboard modality after a key press, and the pane
skipped the drop because the pointer never moved. The loop now treats a
file drag as pointer input. The change lives in
`scripts/gpui-drop-modality.patch`, and `scripts/reference.py` reverses it
before it compares the file with the pinned bytes.

The OSC 8 read costs one viewport grid lookup per cell of a row that
holds a hyperlink. A row without a hyperlink skips the lookup through
the row flag. The lookup uses the fast viewport path of the pinned
Ghostty library, but a row that covers the whole screen with one link
still pays one lookup per cell. The native run does not measure this
yet.

## Typography

The B12 gate passed on 16 December 2026 with the same commands as B11.
The code review covers the feature rules, the fallback list, the
settings round trip and the fixed-cell shaping.

The added tests cover the ligature rules, the user features that win
over the ligature setting, the settings round trip of the new font
keys, and the refusal of an invalid feature tag.

The shaper change lives in the vendored GPUI. It gives every ASCII
character its own cell when a run is shaped with a fixed cell width, so
a ligature keeps the cells of the characters it replaces. The local
patch is kept in `scripts/reference-shaper.patch`, and
`scripts/reference.py` reverses it and compares the result with the
pinned rshell bytes. That check passes with six vendor files.

The cursor, the selection and the hit test use the cells, so they stay
correct with ligatures, wide characters and combining marks. The native
`--ligatures` mode runs the fixture twice with Fira Code. The first run
turns the ligature feature on, the second run turns it off. The row with
the merged pair changes its ink, the row with the same letters and a space
keeps its ink, and the marker in the last column stays in the same place in
both runs. The cells of the grid do not move.

## Graphics

The B13 gate passed on 16 December 2026 with the same commands as B11.
The code review covers the limits of the protocol, the transfer media,
the PNG decoder, the placement geometry and the texture cache.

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
formats, the crop of an image and the destination rectangle.

The placement geometry comes from the render information of the library,
so the position, the grid size and the source rectangle follow a scroll
or a resize. The pane keeps one texture per image and releases it when
the image leaves the screen or when the pane closes. The texture is
uploaded as blue, green, red and alpha bytes, which is the order the
atlas of the renderer expects.

The pane paints the images in the same three layers as the renderer of
the library. An image with a z-index below the lower limit sits under
the cell backgrounds, an image with a negative z-index sits over the
backgrounds and under the text, and an image with a z-index of zero or
more sits over the text. The cursor is painted after every image, so an
image never hides it. The placements of a layer are painted from the
lowest z-index to the highest.

The native `--graphics` mode sends a Kitty RGB image through the shell. The
capture shows the red pixels at the requested cell, a second image at
another row, and the empty grid after the delete command. A malformed
payload leaves the client alive.

The first native run found a defect. The pane released the textures of the
images that left the screen only after it returned early for an empty
placement list, so an image that scrolled away kept its texture. The
release now runs before the early return.

## Quick terminal

The B14 gate passed on 16 December 2026 with the same commands as B11.
The new `--quick` smoke mode starts the packaged client with the toggle
action, hides the window with a second request and shows it again with a
third. It checks that the owner process and its shell stay alive across
the hide and that the shell process is the same after the show.

The first native run found a defect. The hide path removed the window
while the request handler held the global lease of the quick terminal.
The close observer could not read the leased global, so it reported a
user close and main quit the owner process. The shell ended with it. The
hide path now releases the global before it removes the window. The
close observer reads the global again and keeps the process alive.

The added tests cover the parsing of the action, the refusal of a
combination with a launch option, the request bytes, and the height rule
of the window.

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
compositor setting.

The native checks of the quick terminal found three more defects. The
platform of Wayland names no primary display, so the window always asked
for a fixed size of 960 × 420 pixels. It now uses the display of the
active window, or the first display when no window has the focus. The
window asked for the size of the usable area on every show, so a tiling
compositor resized the session twice. It now asks for the size that the
compositor gave it before, as long as the display area stays the same. A
late close of an old window could take the focus from a new window and
quit the owner. The close observer now compares the window identifier with
the window that hides itself.

The `--quick` mode checks the full cycle in the private Sway fixture. The
owner process and its shell stay alive across the hide, the shell gets no
resize signal while the window is hidden, and the same session and the same
grid come back. The window moves while it opens. The bottom edge of the
pane passed through several intermediate heights before it reached the full
height of 910 pixels. One run held 224, 387, 577 and 771 pixels before the
last frame. A second owner with `reduce_motion = true` in its settings file
opens at once, so its first visible frame already holds the full height.
The focus returns to a second window of the application twice.

The `--hypr` mode runs the same client inside a nested Hyprland 0.57.2 at
1360 × 928 pixels. The nested compositor runs in the outer Sway fixture
with a private bus, an isolated home and the GL renderer of the fixture. A
Wayland version clamp keeps the nested compositor inside the protocol
versions of the outer fixture. The outer fixture runs no client, so the
output of the nested compositor keeps the size of the fixture.

Without a size rule the quick window keeps the size that it asked for:
1360 × 389 pixels, which is the full width and 42 percent of the height of
the output. The grid holds 17 rows and 148 columns. A Hyprland window rule
that floats the window at 40, 60 with a size of 760 × 300 pixels wins over
the request. The grid then holds 13 rows and 82 columns. The window keeps
its place and its size across a hide, the session keeps the same shell, and
the focus returns to a second window of the application.

The close of the quick terminal has no movement. The hide closes the
window at once.

## Command failure tint

The wash of a failed command uses the vermilion `0xc23b22` with an alpha of
`0x32`. That is 39 percent above the previous `0x24`. The native
`--command-state` run measures a clear strip of the chrome. The warm value,
the mean red minus the mean green, rises from -13.98 in the normal state to
6.77 after a failure. The run prints both values. The same change gives the
chrome text a contrast of 7.8:1 over the washed surface, above the 4.5:1
rule of the design.

## Native feature gate

The gate of 17 December 2026 passed rustfmt, strict Clippy with denied
warnings, the 260 library tests, the 7 command-line tests, the path-based
flake checks, the package build and the offline reference check. The
reference check reports 7 ids, 7 shared blocks and 6 vendor files.

Every native mode of the smoke suite passed against the debug build in the
private fixture: `--profile`, `--command-state`, `--targets`, `--workspace`,
`--transfer`, `--restore`, `--quick`, `--hypr`, `--links`, `--graphics`,
`--ligatures`, `--drops`, `--frost`, `--keys`, `--ime` and `--fish`. The
checks that the earlier report called unproven now have a native test: the
pointer path of a link with the confirmation panel, a real file drop, the
shaped glyphs of a ligature, a Kitty image, the placement and the size of
the quick terminal under a Hyprland window rule, the session size across a
hide, the focus return and the movement of the window while it opens.

The six new modes and the extended `--quick` mode also pass against the
packaged binary of the flake. The packaged run of `--quick` moved the bottom
edge of the pane through 197, 458 and 739 pixels before it reached the full
height of 910 pixels.

The runs use a disposable compositor. They do not cover a live desktop, a
panel of the user or a scale factor above one.

## Git status, Nushell and exit close gate

The gate of 17 December 2026 passed rustfmt, strict Clippy with denied
warnings, the 265 library tests and the 7 command-line tests. `nix flake
check` passed the formatting check and the package build. The command
`nix build .# --no-link` produced the package.

The native modes `--split-button`, `--nu`, `--exit` and `--launch-error`
passed against the debug build and the packaged binary in the private
fixture. The same debug build passed `--fish`, `--workspace`, `--restore`
and `--keys`. `--command-state` timed out at the clipboard paste step on
its first run and passed on the second run.

An amendment landed on 18 December 2026 in response to a review pass.
The split button now arms the opposite axis while Alt is held over the
button, and the icon rotates only in that state. The git branch in the
footer is limited to local targets. The branch lookup no longer falls
back to a stale cache entry. `exit_session` in the smoke harness takes
an unused pid placeholder.

After the amendment the same gates passed again: rustfmt, strict
Clippy, the 265 library tests, the 7 command-line tests, `nix flake
check` and the package build. The `--split-button` mode passed with the
Alt-hover arm. On the first two attempts the mode timed out before the
first split under a machine load above 20; the unmodified code failed
the same step, so the timeout was environmental, not a regression.

The `--split-button` mode clicked the split button and read PTY sizes.
It checked the column and row alternation, the Alt-hover opposite axis
and that the pending axis stayed unchanged. It also measured the left
footer text groups as a Git branch appeared after `cd` and cleared on
leaving the repository. The `--nu` mode checked Nushell command status
in the library test and cursor editing and Tab completion in the smoke
fixture, with no startup file except the banner setting. The `--exit`
mode checked that a shell exit closed the pane and the window. The
`--launch-error` mode checked that a failed program exec kept the pane
and window open with the error text visible.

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
- The nested Hyprland check uses one headless output inside another
  compositor. It does not cover a live desktop with panels, a scale factor
  above one or a panel rule of the user.
- The Sway runs used the opaque fallback. No automatic desktop
  accessibility preference sync was tested. The reduced motion check uses
  the setting of the settings file.
- No long-duration soak or daily application compatibility survey was
  performed. Keep a second terminal available during initial use.
