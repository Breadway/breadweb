#!/usr/bin/env python3
"""Drives breadweb with real key and mouse events and checks the result.

Run it with: scripts/hidden.sh scripts/smoke.py [SCREENSHOT_DIR]
"""

import array
import http.server
import json
import os
import re
import socket
import struct
import subprocess
import sys
import threading
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHOTS = sys.argv[1] if len(sys.argv) > 1 else None
# Where the page starts, beside the sidebar.
LEFT_EDGE, TOP_EDGE = 248, 8
CTRL, SHIFT, ALT = 29, 42, 56
MASKS = {CTRL: 4, SHIFT: 1, ALT: 8}
KEYS = {"down": 108, "enter": 28, "backspace": 14, "end": 107, "tab": 15, "esc": 1, " ": 57, "/": 53}
for row, first in (("1234567890", 2), ("qwertyuiop", 16), ("asdfghjkl;", 30), ("zxcvbnm", 44)):
    KEYS.update({c: first + i for i, c in enumerate(row)})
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

    def tap(self, key, *mods):
        for mod in mods:
            self.send(self.keyboard, 1, struct.pack("III", self.now(), mod, 1))
        self.send(self.keyboard, 2, struct.pack("IIII", sum(MASKS[m] for m in mods), 0, 0, 0))
        for down in (1, 0):
            self.send(self.keyboard, 1, struct.pack("III", self.now(), KEYS[key], down))
            time.sleep(0.02)
        for mod in mods:
            self.send(self.keyboard, 1, struct.pack("III", self.now(), mod, 0))
        self.send(self.keyboard, 2, struct.pack("IIII", 0, 0, 0, 0))
        time.sleep(0.04)

    def type(self, text):
        for c in text:
            self.tap(";", SHIFT) if c == ":" else self.tap(c)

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


def check(what, ok, detail=""):
    print(("ok    " if ok else "FAIL  ") + what + (f": {detail}" if detail != "" else ""), flush=True)
    if not ok:
        failures.append(what)


def shot(name):
    if SHOTS:
        os.makedirs(SHOTS, exist_ok=True)
        subprocess.run(["grim", f"{SHOTS}/{name}.png"], check=True, timeout=10)


class Site(http.server.BaseHTTPRequestHandler):
    """/set logs in, and any other page says whether it knows the visitor."""

    def do_GET(self):
        known = "bread=1" in (self.headers.get("Cookie") or "")
        self.send_response(200)
        if self.path == "/set":
            self.send_header("Set-Cookie", "bread=1; Max-Age=9999")
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        pages = {
            "/opener": """<title>opener</title><body style="margin:0">
                <button style="width:300px;height:200px" onclick="window.open('/popup')">log in</button>
                <script>onmessage = e => document.title = 'opener heard ' + e.data</script>""",
            "/popup": """<title>popup</title><script>
                setTimeout(() => { opener.postMessage('hello', '*'); close(); }, 1500)</script>""",
        }
        if self.path in pages:
            self.wfile.write(pages[self.path].encode())
            return
        what = "login" if self.path == "/set" else "known" if known else "stranger"
        self.wfile.write(f"<title>{what} {self.path}</title><a href=/linked target=_blank>link</a>".encode())

    def log_message(self, *_):
        pass


def start(*args):
    return subprocess.Popen([f"{ROOT}/target/release/breadweb", "--password-store=basic", *args], stderr=LOG)


def stop(app):
    subprocess.run(["swaymsg", '[title=".*"] kill'], stdout=subprocess.DEVNULL)
    try:
        ok = app.wait(10) == 0
    except subprocess.TimeoutExpired:
        ok = False
    check("closing the window stops breadweb", ok)


def saved():
    return json.load(open(os.environ["BREADWEB_PROFILE"] + "/spaces.json"))


def visit(path):
    pointer.tap("t", CTRL)
    time.sleep(0.2)
    pointer.type(f"localhost:{port}/{path}")
    pointer.tap("enter")


def drawing(seconds=3):
    """Frames from the page, and drawings of the window, in each second."""
    before = os.path.getsize(LOG.name)
    time.sleep(seconds + 0.3)
    with open(LOG.name) as log:
        log.seek(before)
        found = re.findall(r"(\d+) frames, window drawn (\d+) times", log.read())
    return [(int(page), int(window)) for page, window in found]


def sway(command):
    subprocess.run(["swaymsg", command], stdout=subprocess.DEVNULL)


os.environ["BREADWEB_STATS"] = "1"
LOG = open(os.environ.get("BREADWEB_LOG", os.environ["HOME"] + "/breadweb.log"), "w")
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
port = server.server_port
threading.Thread(target=server.serve_forever, daemon=True).start()
pointer = Input()
app = start(f"file://{ROOT}/scripts/page.html")
at = lambda x, y: (x + LEFT_EDGE, y + TOP_EDGE)
try:
    expect("the page opens", r"^ready", 15)
    time.sleep(1)
    pointer.click(*at(250, 120))
    pointer.type("abc")
    expect("typing", r"text=abc ")
    pointer.tap("backspace")
    expect("backspace", r"text=ab ")
    pointer.tap("a", CTRL)
    pointer.tap("c", CTRL)
    pointer.tap("end")
    pointer.tap("v", CTRL)
    expect("copy and paste", r"text=abab ")
    pointer.click(*at(250, 220))
    time.sleep(0.7)
    shot("dropdown")
    pointer.tap("down")
    pointer.tap("enter")
    expect("choosing from a dropdown with the keyboard", r"pick=two")
    pointer.click(*at(250, 220))
    time.sleep(0.7)
    # The rows start under the box, which ends at 240.
    pointer.click(*at(250, 252))
    expect("choosing from a dropdown with the mouse", r"pick=one")
    pointer.move(*at(1000, 700))
    for _ in range(5):
        pointer.wheel(1)
    expect("scrolling down", r"scroll=[1-9]")
    for _ in range(8):
        pointer.wheel(-1)
    expect("scrolling back up", r"scroll=0 ")

    visit("set")
    expect("Ctrl+T opens an address", r"^login")
    visit("get")
    expect("a login is kept", r"^known /get")
    pointer.click(*at(15, 15))
    expect("a link opens in a new tab", r"^known /linked")
    pointer.tap("w", CTRL)
    expect("Ctrl+W closes it", r"^known /get")
    pointer.tap("t", CTRL, SHIFT)
    expect("Ctrl+Shift+T brings it back", r"^known /linked")
    pointer.tap("tab", CTRL, SHIFT)
    expect("Ctrl+Shift+Tab steps back", r"^known /get")
    visit("opener")
    expect("a page that logs in through a popup", r"^opener")
    pointer.click(*at(150, 100))
    expect("its popup opens as a tab", r"^popup")
    expect("answers it, and closes", r"^opener heard hello")
    pointer.tap("w", CTRL)
    pointer.tap("t", CTRL)
    time.sleep(0.2)
    pointer.type("abab")
    time.sleep(0.3)
    shot("asking")
    pointer.tap("down")
    pointer.tap("enter")
    expect("an open tab is found by its title", r"text=abab")
    pointer.tap("d", CTRL)

    pointer.tap("n", ALT)
    time.sleep(0.3)
    pointer.type("work")
    pointer.tap("enter")
    visit("get")
    expect("a new space shares logins", r"^known /get")
    pointer.tap("n", ALT)
    time.sleep(0.3)
    pointer.type("school")
    pointer.tap("tab")
    pointer.tap("tab")
    pointer.tap(" ")
    time.sleep(0.3)
    shot("editor")
    pointer.tap("enter")
    visit("get")
    expect("a space with its own logins does not", r"^stranger /get")
    visit("set")
    expect("it can log in by itself", r"^login")
    time.sleep(1.5)
    shot("spaces")
    pointer.tap("1", ALT)
    expect("Alt+1 shows the first space", r"text=abab")
    pointer.tap("3", ALT)
    expect("Alt+3 shows the third", r"^login")
    names = [(s["name"], s["own_logins"], len(s["tabs"])) for s in saved()["spaces"]]
    check("spaces are saved", names == [("Personal", False, 5), ("work", False, 1), ("school", True, 2)], names)
    icons = [s["icon"] for s in saved()["spaces"]]
    check("new spaces get different icons", len(set(icons)) == 3, icons)
    check("the pinned tab is saved", sum(t["pinned"] for s in saved()["spaces"] for t in s["tabs"]) == 1)
    stop(app)

    app = start()
    expect("the same tab opens after a restart", r"^login", 15)
    visit("get")
    expect("a space's own login is kept", r"^known /get")
    school = saved()["active"]
    folder = f"{os.environ['BREADWEB_PROFILE']}/space-{school}"
    check("its logins have their own folder", os.path.isdir(folder))
    pointer.tap("e", ALT)
    time.sleep(0.3)
    for _ in range(3):
        pointer.tap("tab")
    pointer.tap(" ")
    pointer.tap(" ")
    time.sleep(1.5)
    check("a space can be deleted from the keyboard", len(saved()["spaces"]) == 2, len(saved()["spaces"]))
    stop(app)
    app = start()
    time.sleep(3)
    check("its logins go at the next start", not os.path.exists(folder))
    stop(app)

    app = start(f"file://{ROOT}/scripts/page.html")
    expect("the still page opens", r"^ready", 15)
    pointer.move(*at(1000, 700))
    time.sleep(3)
    rates = drawing()
    check("nothing is drawn while nothing changes", rates and not any(map(any, rates)), rates)
    pointer.tap("tab", CTRL)
    pointer.tap("tab", CTRL)
    pointer.tap("t", CTRL)
    pointer.tap("esc")
    time.sleep(3)
    rates = drawing()
    check("nor after things have moved", rates and not any(map(any, rates)), rates)
    stop(app)

    app = start(f"file://{ROOT}/scripts/page.html#spin")
    expect("the moving page opens", r"^ready", 15)
    time.sleep(3)
    rates = drawing()
    check("a moving page is drawn", rates and all(map(all, rates)), rates)
    sway("workspace 2")
    time.sleep(2.5)
    rates = drawing()
    check("but not while it cannot be seen", rates and not any(map(any, rates)), rates)
    sway("workspace 1")
    time.sleep(1.5)
    rates = drawing()
    check("and it goes on when it is seen again", rates and all(map(all, rates)), rates)
    stop(app)
finally:
    if app.poll() is None:
        app.kill()
sys.exit(bool(failures))
