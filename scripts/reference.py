#!/usr/bin/env python3
"""Check the supplied offline preview and the renderer against the rshell pin."""

import argparse
import hashlib
import re
import subprocess
from html.parser import HTMLParser
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PIN = "d1226fe70902a5f4f4b71776f891cc5fcc1d3fc9"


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

    for name in (
        "gpui-pre/src/scene.rs",
        "gpui-pre/src/window.rs",
        "gpui-pre-wgpu/src/projective.wgsl",
        "gpui-pre-wgpu/src/shaders.wgsl",
        "gpui-pre-wgpu/src/wgpu_renderer.rs",
    ):
        path = "vendor/" + name
        assert (ROOT / path).read_bytes() == pinned(path), f"Drift in {name}"
    print("Preview SHA-256", hashlib.sha256(html.encode()).hexdigest())
    print(f"{len(refs)} ids, {len(blocks)} shared blocks and 5 renderer files verified")


if __name__ == "__main__":
    main()
