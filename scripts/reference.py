#!/usr/bin/env python3
"""Check the supplied offline preview and the renderer against the rshell pin."""

import argparse
import hashlib
import re
import subprocess
import tempfile
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PIN = "d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9"
RENDERER_FILES = (
    "gpui-pre/src/scene.rs",
    "gpui-pre/src/window.rs",
    "gpui-pre-wgpu/src/projective.wgsl",
    "gpui-pre-wgpu/src/shaders.wgsl",
    "gpui-pre-wgpu/src/wgpu_renderer.rs",
)
RENDERER_PATCH = ROOT / "scripts/reference-renderer.patch"
SHAPER_FILES = ("gpui-pre/src/text_system/line_layout.rs",)
SHAPER_PATCH = ROOT / "scripts/reference-shaper.patch"
DROP_FILES = ("gpui-pre/src/window.rs",)
DROP_PATCH = ROOT / "scripts/gpui-drop-modality.patch"
# The drop patch changes window.rs too. Reverse it before the renderer patch
# restores the pinned line numbers of that file.
PATCH_GROUPS = (
    (DROP_FILES, DROP_PATCH),
    (RENDERER_FILES, RENDERER_PATCH),
    (SHAPER_FILES, SHAPER_PATCH),
)


class Preview(HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids = set()
        self.script = False
        self.code = []

    def handle_starttag(self, tag, attrs):
        props = dict(attrs)
        if "id" in props:
            self.ids.add(props["id"])
        if tag == "script":
            assert "src" not in props, "preview must work offline"
            self.script = True

    def handle_endtag(self, tag):
        if tag == "script":
            self.script = False

    def handle_data(self, data):
        if self.script:
            self.code.append(data)


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--rshell", type=Path, default=ROOT.parent / "rshell")
    args = cli.parse_args()

    def pinned(path):
        return subprocess.check_output(
            ["git", "-C", args.rshell, "show", f"{PIN}:{path}"]
        )

    html = (ROOT / "docs/design/rcode-rterm.html").read_text()
    parser = Preview()
    parser.feed(html)
    parser.close()
    code = "\n".join(parser.code)
    subprocess.run(["node", "--check"], input=code, text=True, check=True)
    # Some ids, such as the search field, are created by render().
    ids = parser.ids | set(re.findall(r'\bid="([\w-]+)"', code))
    refs = set(re.findall(r"""\$\(['"]([\w-]+)['"]\)""", code))
    assert not refs - ids, f"Unresolved ids: {refs - ids}"

    source = pinned("docs/design/meniscus/desktop-preview.html").decode().splitlines()
    local = html.splitlines()
    # The export adapts selectors for a stationary frame. Only compare
    # shared surface painters, button rules and pointer routines verbatim.
    blocks = [(12, 7), (64, 4), (120, 38), (219, 22), (489, 58), (551, 19), (572, 88)]
    # Preview-only controls can shift the shared blocks. Check them in order.
    cursor = 0
    for ref, count in blocks:
        expected = source[ref - 1 : ref - 1 + count]
        while cursor < len(local) and local[cursor : cursor + count] != expected:
            cursor += 1
        assert cursor < len(local), f"Drift in shared block at rshell line {ref}"
        cursor += count

    # The renderer and the shaper carry one explicit, reviewable local patch
    # each. Reverse those patches in a temporary tree, then compare the
    # result with the pinned bytes. This keeps the pin meaningful while
    # allowing the local extensions to live next to the code they change.
    for files, patch_path in PATCH_GROUPS:
        patch_text = patch_path.read_text()
        touched = set(re.findall(r"^diff --git a/(\S+) b/\S+$", patch_text, re.MULTILINE))
        expected = {"vendor/" + name for name in files}
        assert touched <= expected, f"Unexpected patch paths: {touched - expected}"
        assert touched, "Every patch must declare its changed files"
    with tempfile.TemporaryDirectory(prefix=".reference-", dir=ROOT) as temporary:
        temporary = Path(temporary)
        for files, _ in PATCH_GROUPS:
            for name in files:
                destination = temporary / "vendor" / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes((ROOT / "vendor" / name).read_bytes())
        relative = temporary.relative_to(ROOT)
        for _, patch_path in PATCH_GROUPS:
            subprocess.run(
                [
                    "git",
                    "apply",
                    "--reverse",
                    "--unidiff-zero",
                    f"--directory={relative}",
                    str(patch_path),
                ],
                cwd=ROOT,
                check=True,
            )
        for files, _ in PATCH_GROUPS:
            for name in files:
                path = "vendor/" + name
                restored = temporary / path
                assert restored.read_bytes() == pinned(path), f"Drift in {path}"
    print("Preview SHA-256", hashlib.sha256(html.encode()).hexdigest())
    checked = len({name for files, _ in PATCH_GROUPS for name in files})
    print(f"{len(refs)} ids, {len(blocks)} shared blocks and {checked} vendor files verified")


if __name__ == "__main__":
    main()
