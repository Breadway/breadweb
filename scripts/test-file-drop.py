#!/usr/bin/env python3
"""scripts/hidden.sh scripts/test-file-drop.py (requires breadbin)."""

import http.server
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import threading
import time

home = Path.home()
if not (
    str(home).startswith("/tmp/bw.")
    and os.getenv("BREADWEB_PROFILE") == str(home / "profile")
):
    raise SystemExit("Run inside scripts/hidden.sh")

smoke = Path(__file__).with_name("smoke.py")
scope = {"__file__": str(smoke), "__name__": "smoke"}
exec(
    compile(
        smoke.read_text().split('\nos.environ["BREADWEB_STATS"]')[0], str(smoke), "exec"
    ),
    scope,
)
pointer = scope["pointer"] = scope["Input"]()
expect = scope["expect"]
server = scope["server"] = http.server.ThreadingHTTPServer(
    ("127.0.0.1", 0), scope["Site"]
)
server.seen = []
scope["port"] = server.server_port
threading.Thread(target=server.serve_forever, daemon=True).start()

folder = home / "WEB-140"
folder.mkdir()
(folder / "a café.txt").write_text("first")
(folder / "b 雪.txt").write_text("second")
page = home / "WEB-140.html"
page.write_text("""<!doctype html><meta charset=utf-8><title>ready</title>
<style>body {margin:0} #zone {height:220px;background:orange} input {width:350px;height:120px}</style>
<div id=zone></div><input id=pick type=file multiple>
<script>
let leaked = false;
async function show(where, files) {
    const data = await Promise.all([...files].map(async f => f.name + ':' + await f.text()));
    document.title = (leaked ? 'leaked' : where) + ' ' + data.sort().join(',');
}
zone.ondragover = e => {
    e.preventDefault();
    const d = e.dataTransfer;
    leaked ||= !!(d.files.length || d.getData('text/uri-list') || d.getData('text/plain') ||
                  [...d.items].some(i => i.getAsFile()));
    document.title = leaked ? 'leaked' : d.types.includes('Files') ? 'hover' : 'wrong type';
};
zone.ondragleave = () => document.title = 'left';
zone.ondrop = e => { e.preventDefault(); show('drop', e.dataTransfer.files); };
pick.onchange = () => show('input', pick.files);
</script>""")


def button(down):
    pointer.send(pointer.pointer, 2, struct.pack("III", pointer.now(), 272, down))
    pointer.send(pointer.pointer, 4, b"")
    time.sleep(0.15)


def begin():
    # Two tiled windows, breadweb on the left, breadbin on the right.
    pointer.move(1240, 96)
    button(1)
    for x in (1210, 1150, 1020, 900, 700, 400):
        pointer.move(x, 105)
    expect("file hover without names or readable data", "^hover")


def open_manager():
    process = subprocess.Popen(["breadbin", folder])
    tree = ["swaymsg", "-r", "-t", "get_tree"]
    shown = lambda: re.search(rb'"app_id": *"breadbin"', subprocess.check_output(tree))
    scope["until"](shown, 15)
    if not shown():
        raise SystemExit("breadbin did not open a window")
    # The window is there before its files are.
    time.sleep(1)
    return process


binary = os.getenv("BREADWEB_TEST_BIN", smoke.parent.parent / "target/release/breadweb")
app = subprocess.Popen([binary, "--password-store=basic", page.as_uri()])
expect("drop page", "^ready", 15)
time.sleep(1)
manager = open_manager()
begin()
pointer.move(120, 105)
expect("leaving for the sidebar clears hover", "^left")
button(0)
begin()
scope["sway"]('[app_id="breadbin"] kill')
expect("cancelling a drag clears hover", "^left")
time.sleep(0.5)
expect("a cancelled drag sends no files", "^left")
button(0)
manager.wait(timeout=5)
manager = open_manager()
begin()
button(0)
expect("one file", r"^drop a café.txt:first ")
begin()
pointer.move(390, 280)
button(0)
expect("native file input", r"^input a café.txt:first ")
pointer.click(1240, 96)
pointer.tap("a", scope["CTRL"])
begin()
button(0)
expect("multiple files", r"^drop a café.txt:first,b 雪.txt:second ")
scope["sway"]('[app_id="breadbin"] kill')


def windows():
    tree = json.loads(
        subprocess.check_output(["swaymsg", "-r", "-t", "get_tree"], timeout=5)
    )
    found = {}

    def walk(node):
        if node.get("app_id"):
            found[node["app_id"]] = node.get("rect")
        for child in node.get("nodes", []) + node.get("floating_nodes", []):
            walk(child)

    walk(tree)
    return found


# Wait for the manager to close, then for breadweb to finish taking over
# the whole screen, before dragging inside its page.
scope["until"](lambda: "breadbin" not in windows(), 10)
if "breadbin" in windows():
    raise SystemExit("breadbin did not close")
seen = [None]


def settled():
    rect = windows().get("breadweb")
    done = rect is not None and rect == seen[0]
    seen[0] = rect
    return done


scope["until"](settled, 6)
time.sleep(0.3)
scope["dragging"]()
scope["stop"](app)
raise SystemExit(bool(scope["failures"]))
