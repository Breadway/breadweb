#!/usr/bin/env python3
"""Checks physical KeyboardEvent.code on a local page.

Run it with: scripts/hidden.sh python3 scripts/test-keys.py
Set BREADWEB_TEST_LAYOUT=fr for an AZERTY-like run.
"""

import os
import struct
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {
    "__name__": "smoke",
    "__file__": f"{HERE}/smoke.py",
    "__package__": None,
    "struct": struct,
}
exec(compile(source, f"{HERE}/smoke.py", "exec"), scope)
title = scope["title"]
expect = scope["expect"]
check = scope["check"]
failures = scope["failures"]
Input = scope["Input"]
at = scope["at"]
stop = scope["stop"]


class Site(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(
            b"""<title>keys</title><body style="margin:0;height:100%">
                <script>
                addEventListener('keydown', e => {
                  document.title = 'key ' + e.code + ' ' + e.key + ' ' +
                    e.keyCode + ' ' + e.location;
                });
                </script></body>"""
        )

    def log_message(self, *_):
        pass


site = ThreadingHTTPServer(("0.0.0.0", 0), Site)
threading.Thread(target=site.serve_forever, daemon=True).start()
here = f"http://localhost:{site.server_port}"
profile = os.environ["BREADWEB_PROFILE"]
os.environ["BREADWEB_ADBLOCK_OFFLINE"] = "1"
pointer = Input()
BIN = os.environ.get("BREADWEB_TEST_BINARY", f"{HERE}/../target/release/breadweb")


def send_key(evdev):
    pointer.send(pointer.keyboard, 1, struct.pack("III", pointer.now(), evdev, 1))
    time.sleep(0.03)
    pointer.send(pointer.keyboard, 1, struct.pack("III", pointer.now(), evdev, 0))
    pointer.send(pointer.keyboard, 2, struct.pack("IIII", 0, 0, 0, 0))


def last_key(evdev):
    before = title()
    send_key(evdev)
    for _ in range(40):
        now = title()
        if now != before:
            return now.removesuffix(" - breadweb")
        time.sleep(0.05)
    return title().removesuffix(" - breadweb")


def check_key(what, evdev, want):
    got = last_key(evdev)
    check(what, got == want, got)


app = subprocess.Popen(
    [BIN, "--password-store=basic", here + "/keys"], stderr=subprocess.DEVNULL
)
try:
    expect("the local page opens", r"^keys( - breadweb)?$", 20)
    pointer.click(*at(400, 300))
    time.sleep(0.5)

    layout = os.environ.get("BREADWEB_TEST_LAYOUT", "us")
    typed_w, typed_z = ("w", "z") if layout == "us" else ("z", "w")
    code_w, code_z = (87, 90) if layout == "us" else (90, 87)
    check_key(f"{layout} W position", 17, f"key KeyW {typed_w} {code_w} 0")
    check_key(f"{layout} Z position", 44, f"key KeyZ {typed_z} {code_z} 0")
    check_key(f"{layout} up arrow", 103, "key ArrowUp ArrowUp 38 0")
    check_key(f"{layout} down arrow", 108, "key ArrowDown ArrowDown 40 0")
    check_key(f"{layout} left arrow", 105, "key ArrowLeft ArrowLeft 37 0")
    check_key(f"{layout} right arrow", 106, "key ArrowRight ArrowRight 39 0")
    check_key(f"{layout} left shift", 42, "key ShiftLeft Shift 16 1")
    check_key(f"{layout} right shift", 54, "key ShiftRight Shift 16 2")
    check_key(f"{layout} left control", 29, "key ControlLeft Control 17 1")
    check_key(f"{layout} right control", 97, "key ControlRight Control 17 2")
    check_key(f"{layout} left alt", 56, "key AltLeft Alt 18 1")
    check_key(f"{layout} right alt", 100, "key AltRight Alt 18 2")
    check_key(f"{layout} F12", 88, "key F12 F12 123 0")
finally:
    stop(app)
    site.shutdown()

print("FAILED" if failures else "PASSED")
raise SystemExit(1 if failures else 0)
