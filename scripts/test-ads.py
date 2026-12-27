#!/usr/bin/env python3
"""Blocked requests, hidden boxes, and allowing ads on one site.

Run it with: scripts/hidden.sh scripts/test-ads.py [SCREENSHOT_DIR]
"""

import http.server
import json
import os
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, check, expect, shot, failures = (
    scope[n] for n in ("Input", "check", "expect", "shot", "failures")
)
CTRL, SHIFT = scope["CTRL"], scope["SHIFT"]
seen = []
PAGE = b"""<!doctype html><body><script>let ran = 0</script><script src=/blocked.js></script>
<div class=ad-box>ad</div><div id=bread>bread</div><script>
setTimeout(() => { const d = document.createElement("div"); d.className = "late-ad"; d.id = "late"; d.textContent = "x"; document.body.append(d) }, 300);
const there = e => e ? +(e.offsetHeight > 0) : "?";
setInterval(() => document.title = `ran ${ran} box ${there(document.querySelector(".ad-box"))} late ${there(document.getElementById("late"))} bread ${there(document.getElementById("bread"))}`, 100)</script>"""


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        seen.append(self.path)
        script = self.path.endswith(".js")
        self.send_response(200)
        self.send_header("Content-Type", "text/javascript" if script else "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(b"ran = 1" if script else PAGE)

    def log_message(self, *_):
        pass


site = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Site)
threading.Thread(target=site.serve_forever, daemon=True).start()
profile = os.environ["BREADWEB_PROFILE"]
os.makedirs(profile + "/adblock")
with open(profile + "/adblock/test.txt", "w") as lists:
    lists.write("! Title: test\n/blocked.js$script\n##.ad-box\n##.late-ad\n")
os.environ["BREADWEB_ADBLOCK_OFFLINE"] = "1"
pointer = Input()
app = subprocess.Popen(
    [
        f"{HERE}/../target/release/breadweb",
        "--password-store=basic",
        f"http://localhost:{site.server_port}/",
    ],
    stderr=subprocess.DEVNULL,
)
try:
    expect("ads and their boxes are gone", r"^ran 0 box 0 late 0 bread 1", 15)
    check("the ad was never asked for", "/blocked.js" not in seen, seen)
    pointer.tap("b", CTRL, SHIFT)
    expect("Ctrl+Shift+B allows them on this site", r"^ran 1 box 1 late 1 bread 1", 8)
    allowed = json.load(open(profile + "/settings.json"))["ads_allowed"]
    check("which is remembered", allowed == ["localhost"], allowed)
    pointer.tap("b", CTRL, SHIFT)
    expect("and blocks them again", r"^ran 0 box 0 late 0 bread 1", 8)
finally:
    scope["stop"](app)
sys.exit(bool(failures))
