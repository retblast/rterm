# Renderer sources

Both crates start from the Apache-2.0 gpui-pre and gpui-pre-wgpu 0.3.11
archives on crates.io. Each directory contains its license. Only the library
sources, build inputs and library manifests are included. Example, test and
benchmark targets are omitted. Two blank doc lines have whitespace removed.

The renderer changes match rshell revision
`d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9`. They add offscreen projective
layers. Compare the following files with that revision when updating GPUI.

- gpui-pre/src/scene.rs
- gpui-pre/src/window.rs
- gpui-pre-wgpu/src/projective.wgsl
- gpui-pre-wgpu/src/shaders.wgsl
- gpui-pre-wgpu/src/wgpu_renderer.rs

Keep both patches together. A mismatch can produce invalid render passes.

The shaper change matches the same revision. It gives every ASCII character
its own cell when a run is shaped with a fixed cell width, so a ligature
keeps the cells of the characters it replaces. Compare the following file
with that revision when updating GPUI.

- gpui-pre/src/text_system/line_layout.rs

The local drop fix sits in the window loop. It treats a file drag as pointer
input, so a drop still lands when the last local input was a key. It does
not match a rshell revision. The file is:

- gpui-pre/src/window.rs

The local patches live next to the sources:

- scripts/gpui-drop-modality.patch
- scripts/reference-renderer.patch
- scripts/reference-shaper.patch

Run `scripts/reference.py` to reverse the patches in a temporary tree and
compare the result with the pinned bytes.

The upstream source revision in the Cargo manifests is
`f816e1f9263e3a8ef63c4baaa02e1441ce1c6038`.
