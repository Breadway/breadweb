#!/usr/bin/env python3
"""Drives breadweb with real key and mouse events and checks the result.

Run it with: scripts/hidden.sh scripts/smoke.py [SCREENSHOT_DIR]
"""

import array
import json
import os
import re
import socket
import struct
import subprocess
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHOTS = sys.argv[1] if len(sys.argv) > 1 else None
CTRL = 29
KEYS = {
    "a": 30,
    "b": 48,
    "c": 46,
    "v": 47,
    "x": 45,
    "down": 108,
    "enter": 28,
    "backspace": 14,
    "end": 107,
}
LEFT = 272


class Input:
    """A virtual keyboard and mouse, speaking Wayland to the hidden Sway."""

    def __init__(self):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(
            f"{os.environ['XDG_RUNTIME_DIR']}/{os.environ['WAYLAND_DISPLAY']}"
        )
        self.next = 2
        registry = self.new()
        self.send(1, 1, struct.pack("I", registry))
        names = self.globals(registry)
        ids = {}
        for wanted in (
            "wl_seat",
            "zwp_virtual_keyboard_manager_v1",
            "zwlr_virtual_pointer_manager_v1",
        ):
            ids[wanted] = self.new()
            text = wanted.encode() + b"\0"
            text += b"\0" * (-len(text) % 4)
            body = struct.pack("II", names[wanted], len(wanted) + 1) + text
            self.send(registry, 0, body + struct.pack("II", 1, ids[wanted]))
        self.keyboard, self.pointer = self.new(), self.new()
        seat = ids["wl_seat"]
        self.send(
            ids["zwp_virtual_keyboard_manager_v1"],
            0,
            struct.pack("II", seat, self.keyboard),
        )
        self.send(
            ids["zwlr_virtual_pointer_manager_v1"],
            0,
            struct.pack("II", seat, self.pointer),
        )
        keymap = (
            subprocess.check_output(["xkbcli", "compile-keymap", "--layout", "us"])
            + b"\0"
        )
        fd = os.memfd_create("keymap")
        os.write(fd, keymap)
        self.send(self.keyboard, 0, struct.pack("II", 1, len(keymap)), fd)
        time.sleep(0.3)

    def new(self):
        self.next += 1
        return self.next - 1

    def send(self, target, opcode, body, fd=None):
        message = struct.pack("II", target, (len(body) + 8) << 16 | opcode) + body
        extra = (
            []
            if fd is None
            else [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))]
        )
        self.sock.sendmsg([message], extra)

    def globals(self, registry):
        done = self.new()
        self.send(1, 0, struct.pack("I", done))
        data, names = b"", {}
        while True:
            data += self.sock.recv(65536)
            while len(data) >= 8:
                target, word = struct.unpack_from("II", data)
                size = word >> 16
                if len(data) < size:
                    break
                if target == done:
                    return names
                if target == registry:
                    name, length = struct.unpack_from("II", data, 8)
                    names[data[16 : 15 + length].decode()] = name
                data = data[size:]

    @staticmethod
    def now():
        return int(time.monotonic() * 1000) & 0xFFFFFFFF

    def tap(self, key, control=False):
        if control:
            self.send(self.keyboard, 1, struct.pack("III", self.now(), CTRL, 1))
            self.send(self.keyboard, 2, struct.pack("IIII", 4, 0, 0, 0))
        for down in (1, 0):
            self.send(self.keyboard, 1, struct.pack("III", self.now(), KEYS[key], down))
            time.sleep(0.03)
        if control:
            self.send(self.keyboard, 1, struct.pack("III", self.now(), CTRL, 0))
            self.send(self.keyboard, 2, struct.pack("IIII", 0, 0, 0, 0))
        time.sleep(0.05)

    def move(self, x, y):
        self.send(self.pointer, 1, struct.pack("IIIII", self.now(), x, y, 1920, 1200))
        self.send(self.pointer, 4, b"")
        time.sleep(0.05)

    def click(self, x, y):
        self.move(x, y)
        for down in (1, 0):
            self.send(self.pointer, 2, struct.pack("III", self.now(), LEFT, down))
            self.send(self.pointer, 4, b"")
            time.sleep(0.05)

    def wheel(self, direction):
        self.send(self.pointer, 5, struct.pack("I", 0))
        self.send(
            self.pointer,
            7,
            struct.pack("IIii", self.now(), 0, direction * 15 * 256, direction),
        )
        self.send(self.pointer, 4, b"")
        time.sleep(0.05)


def title():
    def names(node):
        yield node.get("name") or ""
        for child in node.get("nodes", []) + node.get("floating_nodes", []):
            yield from names(child)

    tree = json.loads(subprocess.check_output(["swaymsg", "-r", "-t", "get_tree"]))
    return next((n for n in names(tree) if n.endswith("Breadweb")), "")


failures = []


def expect(what, pattern, seconds=5):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not re.search(pattern, title()):
        time.sleep(0.05)
    ok = bool(re.search(pattern, title()))
    print(("ok    " if ok else "FAIL  ") + f"{what}: {title()}", flush=True)
    if not ok:
        failures.append(what)


def shot(name):
    if SHOTS:
        os.makedirs(SHOTS, exist_ok=True)
        subprocess.run(["grim", f"{SHOTS}/{name}.png"], check=True, timeout=10)


pointer = Input()
app = subprocess.Popen(
    [f"{ROOT}/target/release/breadweb", f"file://{ROOT}/scripts/page.html"],
    stderr=subprocess.DEVNULL,
)
try:
    expect("the page opens", r"^ready", 15)
    time.sleep(1)
    pointer.click(250, 120)
    for key in "abc":
        pointer.tap(key)
    expect("typing", r"text=abc ")
    pointer.tap("backspace")
    expect("backspace", r"text=ab ")
    pointer.tap("a", control=True)
    pointer.tap("c", control=True)
    pointer.tap("end")
    pointer.tap("v", control=True)
    expect("copy and paste", r"text=abab ")
    pointer.click(250, 220)
    time.sleep(0.7)
    shot("dropdown")
    pointer.tap("down")
    pointer.tap("enter")
    expect("choosing from a dropdown with the keyboard", r"pick=two")
    pointer.click(250, 220)
    time.sleep(0.7)
    # The rows start under the box, which ends at 240.
    pointer.click(250, 252)
    expect("choosing from a dropdown with the mouse", r"pick=one")
    pointer.move(1000, 700)
    for _ in range(5):
        pointer.wheel(1)
    expect("scrolling down", r"scroll=[1-9]")
    time.sleep(0.5)
    shot("scrolled")
    for _ in range(8):
        pointer.wheel(-1)
    expect("scrolling back up", r"scroll=0 ")
    subprocess.run(["swaymsg", '[title=".*"] kill'], stdout=subprocess.DEVNULL)
    try:
        ok = app.wait(8) == 0
    except subprocess.TimeoutExpired:
        ok = False
    print(("ok    " if ok else "FAIL  ") + "closing the window stops breadweb")
    if not ok:
        failures.append("closing")
finally:
    if app.poll() is None:
        app.kill()
sys.exit(bool(failures))
