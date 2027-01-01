#!/usr/bin/env python3
"""Drives breadweb with real key and mouse events and checks the result.

Run it with: scripts/hidden.sh scripts/smoke.py [SCREENSHOT_DIR]
"""

import array
import http.server
import json
import os
import re
import signal
import ssl
import socket
import struct
import subprocess
import sys
import threading
import time
import zlib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SHOTS = sys.argv[1] if len(sys.argv) > 1 else None
# Where the page starts, beside the sidebar.
LEFT_EDGE, TOP_EDGE = 248, 8
CTRL, SHIFT, ALT = 29, 42, 56
MASKS = {CTRL: 4, SHIFT: 1, ALT: 8}
KEYS = {
    "down": 108,
    "left": 105,
    "right": 106,
    "up": 103,
    "enter": 28,
    "backspace": 14,
    "delete": 111,
    "end": 107,
    "tab": 15,
    "esc": 1,
    " ": 57,
    "/": 53,
    "=": 13,
    "f11": 87,
    ",": 51,
    ".": 52,
}
for row, first in (
    ("1234567890", 2),
    ("qwertyuiop", 16),
    ("asdfghjkl;", 30),
    ("zxcvbnm", 44),
):
    KEYS.update({c: first + i for i, c in enumerate(row)})
LEFT, RIGHT = 272, 273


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
        layout = os.environ.get("BREADWEB_TEST_LAYOUT", "us")
        keymap = (
            subprocess.check_output(["xkbcli", "compile-keymap", "--layout", layout])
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
        self.send(
            self.keyboard, 2, struct.pack("IIII", sum(MASKS[m] for m in mods), 0, 0, 0)
        )
        for down in (1, 0):
            self.send(self.keyboard, 1, struct.pack("III", self.now(), KEYS[key], down))
            time.sleep(0.02)
        for mod in mods:
            self.send(self.keyboard, 1, struct.pack("III", self.now(), mod, 0))
        self.send(self.keyboard, 2, struct.pack("IIII", 0, 0, 0, 0))
        time.sleep(0.04)

    def type(self, text):
        for c in text:
            if c == ":":
                self.tap(";", SHIFT)
            elif c.isupper():
                self.tap(c.lower(), SHIFT)
            else:
                self.tap(c)

    def move(self, x, y):
        self.send(self.pointer, 1, struct.pack("IIIII", self.now(), x, y, 1920, 1200))
        self.send(self.pointer, 4, b"")
        time.sleep(0.05)

    def click(self, x, y, button=272):
        self.move(x, y)
        for down in (1, 0):
            self.send(self.pointer, 2, struct.pack("III", self.now(), button, down))
            self.send(self.pointer, 4, b"")
            time.sleep(0.05)

    def drag(self, x1, y1, x2, y2, steps=12):
        self.move(x1, y1)
        time.sleep(0.08)
        self.send(self.pointer, 2, struct.pack("III", self.now(), 272, 1))
        self.send(self.pointer, 4, b"")
        for i in range(1, steps + 1):
            self.move(x1 + (x2 - x1) * i // steps, y1 + (y2 - y1) * i // steps)
        time.sleep(0.1)
        self.send(self.pointer, 2, struct.pack("III", self.now(), 272, 0))
        self.send(self.pointer, 4, b"")
        time.sleep(0.25)

    def scroll_pixels(self, pixels):
        self.send(self.pointer, 5, struct.pack("I", 1))  # finger
        self.send(self.pointer, 3, struct.pack("IIi", self.now(), 0, pixels * 256))
        self.send(self.pointer, 4, b"")
        self.send(self.pointer, 6, struct.pack("II", self.now(), 0))
        self.send(self.pointer, 4, b"")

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
    return next((n for n in names(tree) if n.endswith("breadweb")), "")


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
    print(
        ("ok    " if ok else "FAIL  ") + what + (f": {detail}" if detail != "" else ""),
        flush=True,
    )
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
        server.seen.append(self.path)
        if self.path == "/secret":
            # "me" and "pass"
            allowed = self.headers.get("Authorization") == "Basic bWU6cGFzcw=="
            self.send_response(200 if allowed else 401)
            self.send_header("WWW-Authenticate", 'Basic realm="test"')
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(
                f"<title>{'let in' if allowed else 'kept out'}</title>".encode()
            )
            return
        if self.path == "/icon.png":
            self.send_response(200)
            self.send_header("Content-Type", "image/png")
            self.send_header("Content-Length", str(len(ICON)))
            self.end_headers()
            self.wfile.write(ICON)
            return
        if self.path in ("/loaf.txt", "/slow.bin"):
            size = 11 if self.path == "/loaf.txt" else 50_000_000
            self.send_response(200)
            self.send_header(
                "Content-Disposition",
                'attachment; filename="'
                + ("../../" if size > 11 else "")
                + self.path[1:]
                + '"',
            )
            self.send_header("Content-Length", str(size))
            self.end_headers()
            try:
                if size == 11:
                    self.wfile.write(b"fresh bread")
                else:
                    for _ in range(100):
                        self.wfile.write(b"x" * 100_000)
                        time.sleep(0.1)
            except OSError:
                pass
            return
        self.send_response(200)
        if self.path == "/set":
            self.send_header("Set-Cookie", "bread=1; Max-Age=9999")
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        pages = {
            "/upload": """<title>upload</title><body style="margin:0">
                <input type=file id=f style="position:absolute;left:0;top:0;width:300px;height:100px">
                <script>f.onchange = async () => document.title = `sent ${f.files[0].name} ${await f.files[0].text()}`</script>""",
            "/field": """<title>field</title><body style="margin:0">
                <input id=f style="position:absolute;left:0;top:0;width:400px;height:80px">
                <script>f.focus(); f.oninput = () => document.title = 'field ' + f.value</script>""",
            "/copy": """<title>copy</title><body style="margin:0">
                <input id=i value="page words" style="width:400px;height:60px">
                <script>i.focus(); i.select();
                setTimeout(() => { document.title = 'asked'; const a = prompt('Paste?', ''); document.title = 'got ' + a }, 1500)</script>""",
            "/menu": """<title>menu</title><body style="margin:0">
                <a href="/linked" style="position:absolute;left:0;top:0;width:300px;height:100px;background:#eee">link</a>
                <input id=i value="crumbs" style="position:absolute;left:0;top:200px;width:300px;height:100px">
                <script>i.oninput = () => document.title = 'typed ' + i.value</script>""",
            "/drag": """<title>drag</title><body style="margin:0">
                <div id=s draggable="true" style="position:absolute;left:50px;top:50px;width:120px;height:80px;background:#c55">card</div>
                <div id=t style="position:absolute;left:300px;top:50px;width:180px;height:200px;background:#58c">lane</div>
                <script>
                s.ondragstart = e => { e.dataTransfer.setData('text/plain', 'card-1'); document.title = 'dragging' };
                t.ondragover = e => e.preventDefault();
                t.ondrop = e => { e.preventDefault(); document.title = 'dropped ' + e.dataTransfer.getData('text/plain') };
                </script>""",
            "/size": """<title>s</title><body style="margin:0">loaf crumb loaf crust loaf
                <button style="position:absolute;left:0;top:200px;width:300px;height:200px"
                    onclick="document.documentElement.requestFullscreen()">whole</button>
                <script>const say = () => document.title =
                    `${document.fullscreenElement ? 'whole' : 'size'} ${document.fullscreenElement ? 'size ' : ''}${innerWidth} ratio ${devicePixelRatio}`;
                onresize = document.onfullscreenchange = say; say()</script>""",
            "/width": "<title>w</title><script>const say = () => document.title = `width ${innerWidth} ${innerHeight}`; onresize = say; say()</script>",
            "/api": """<!doctype html><title>api</title><link rel="icon" href="/icon.png">
                <body style="margin:0;background:#202428;color:#eee">
                <button id=b style="position:absolute;left:0;top:0;width:200px;height:70px">copy</button>
                <div id=out contenteditable style="position:absolute;left:0;top:110px;width:320px;height:140px;border:1px solid #555"></div>
                <script>
                onload = () => { document.title = 'dark ' + matchMedia('(prefers-color-scheme: dark)').matches; };
                b.onclick = () => navigator.clipboard.writeText('hello from copy button').then(
                  () => document.title = 'copied ok ' + matchMedia('(prefers-color-scheme: dark)').matches,
                  e => document.title = 'copy err ' + e.name + ' ' + e.message);
                out.addEventListener('paste', e => {
                  const f = e.clipboardData.files[0];
                  if (f) { document.title = 'img ' + f.type + ' ' + f.size; e.preventDefault(); }
                  else { document.title = 'paste text ' + e.clipboardData.getData('text/plain'); }
                });
                </script>""",
            "/confirm": "<title>c</title><script>setTimeout(() => document.title = 'confirm ' + confirm('Sure?'), 300)</script>",
            "/fedcm": """<script>document.title = `secure ${isSecureContext} fedcm ${typeof IdentityCredential}`</script>""",
            "/prompt": "<title>p</title><script>setTimeout(() => document.title = 'prompt ' + prompt('Name?', 'x'), 300)</script>",
            "/where": """<title>w</title><script>navigator.geolocation.getCurrentPosition(
                () => document.title = 'place given', e => document.title = 'place error ' + e.code)</script>""",
            "/unsaved": """<title>unsaved</title><body style="margin:0"><input style="width:300px;height:200px">
                <script>onbeforeunload = e => e.preventDefault()</script>""",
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
        self.wfile.write(
            f"<title>{what} {self.path}</title><a href=/linked target=_blank>link</a>".encode()
        )

    def log_message(self, *_):
        pass


def icon_png(size=16):
    raw = b"".join(b"\x00" + b"\xc8\x4a\x2a\xff" * size for _ in range(size))

    def chunk(tag, data):
        body = tag + data
        return (
            struct.pack(">I", len(data))
            + body
            + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


ICON = icon_png()


def start(*args):
    return subprocess.Popen(
        [f"{ROOT}/target/release/breadweb", "--password-store=basic", *args], stderr=LOG
    )


def stop(app):
    subprocess.run(["swaymsg", '[title=".*"] kill'], stdout=subprocess.DEVNULL)
    try:
        ok = app.wait(10) == 0
    except subprocess.TimeoutExpired:
        ok = False
    check("closing the window stops breadweb", ok)


def saved():
    return json.load(open(os.environ["BREADWEB_PROFILE"] + "/spaces.json"))


def visit_url(url):
    pointer.tap("t", CTRL)
    time.sleep(0.2)
    pointer.type(url)
    pointer.tap("enter")


def visit(path):
    visit_url(f"localhost:{port}/{path}")


def at(x, y):
    return x + LEFT_EDGE, y + TOP_EDGE


def basics():
    """Finding, zooming and the whole screen."""
    visit("size")
    expect("a page that knows its size", r"^size \d+ ratio")
    width = lambda: int(re.search(r"size (\d+)", title())[1])
    normal = width()
    pointer.tap("=", CTRL)
    time.sleep(0.7)
    check("Ctrl and + makes it bigger", width() < normal, (normal, width()))
    pointer.tap("0", CTRL)
    time.sleep(0.7)
    check("Ctrl+0 puts it back", width() == normal, width())
    pointer.tap("f", CTRL)
    time.sleep(0.3)
    pointer.type("loaf")
    time.sleep(0.8)
    shot("find")
    pointer.tap("enter")
    time.sleep(0.5)
    shot("find-next")
    pointer.tap("esc")
    pointer.click(*at(150, 300))
    expect("a page can take the whole screen", r"^whole", 4)
    time.sleep(1)
    shot("whole")
    check("without the sidebar", width() == 1920, width())
    pointer.tap("esc")
    expect("and Escape ends it", r"^size", 4)
    time.sleep(0.7)
    check("the sidebar comes back", width() == normal, width())
    pointer.tap("f11")
    time.sleep(1)
    check("F11 does the same", width() == 1920, width())
    pointer.tap("f11")
    time.sleep(1)
    check("and undoes it", width() == normal, width())


def files():
    """The right-click menu, and files that come and go."""
    downloads = os.environ["HOME"] + "/Downloads"
    visit("menu")
    expect("a page to right-click", r"^menu")
    pointer.click(*at(150, 50), RIGHT)
    time.sleep(0.5)
    shot("menu-link")
    pointer.tap("down")
    pointer.tap("enter")
    expect("a link opens from its menu", r"/linked")
    pointer.tap("w", CTRL)
    expect("back to the menus", r"^menu")
    pointer.click(*at(150, 250))
    pointer.click(*at(150, 250), RIGHT)
    time.sleep(0.5)
    shot("menu-field")
    pointer.tap("esc")
    pointer.tap("a", CTRL)
    pointer.click(*at(20, 250), RIGHT)
    time.sleep(0.5)
    for _ in range(9):
        pointer.tap("down")
    shot("menu-selected")
    pointer.tap("esc")
    pointer.type("rye")
    expect("Escape closes a menu, and typing goes to the page", r"^typed .*rye")

    visit("loaf.txt")
    path = downloads + "/loaf.txt"
    until(lambda: os.path.exists(path))
    check(
        "a file is saved where it belongs",
        os.path.exists(path) and open(path).read() == "fresh bread",
        os.listdir(downloads) if os.path.isdir(downloads) else "no folder",
    )
    visit("loaf.txt")
    until(lambda: os.path.exists(downloads + "/loaf (1).txt"))
    check(
        "another does not replace it",
        os.path.exists(downloads + "/loaf (1).txt"),
        os.listdir(downloads),
    )
    check(
        "nothing is put outside the folder",
        not os.path.exists(os.path.dirname(os.environ["HOME"]) + "/loaf.txt"),
    )
    visit("slow.bin")
    time.sleep(2)
    shot("saving")
    # The cross of the newest file, which is the top one of three.
    pointer.click(222, 1015)
    time.sleep(1.5)
    shot("stopped")
    check(
        "a file can be stopped",
        not any("slow" in name for name in os.listdir(downloads)),
        os.listdir(downloads),
    )

    given = os.environ["HOME"] + "/dough.txt"
    with open(given, "w") as out:
        out.write("rising")
    visit("upload")
    expect("a page that takes a file", r"^upload")
    pointer.click(*at(50, 50))
    time.sleep(3)
    # The chooser can wake other programs, which take the keyboard.
    sway('[title="Choose what to send"] focus')
    time.sleep(0.5)
    shot("chooser")
    pointer.type(given)
    time.sleep(0.7)
    pointer.tap("enter")
    time.sleep(0.5)
    shot("chosen")
    expect("a file is sent through the desktop's chooser", r"^sent dough.txt rising", 6)
    # Whatever the chooser woke must not get the keys of the next tests.
    sway('[title="breadweb$"] focus')
    time.sleep(0.5)


def until(test, seconds=6):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not test():
        time.sleep(0.1)


def page_processes():
    """The ones that run pages, and not the graphics."""
    found = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            if os.environ["HOME"] not in open(f"/proc/{pid}/environ").read():
                continue
            names = {
                open(f"/proc/{pid}/task/{t}/comm").read().strip()
                for t in os.listdir(f"/proc/{pid}/task")
            }
        except OSError:
            continue
        if "Compositor" in names and "GpuWatchdog" not in names and int(pid) != app.pid:
            found.append(int(pid))
    return found


def clipboard():
    return subprocess.run(["wl-paste", "-n"], capture_output=True, text=True).stdout


def questions():
    """What pages ask, and what they hear."""
    visit("confirm")
    time.sleep(1.5)
    shot("question")
    pointer.tap("enter")
    expect("Enter says yes", r"^confirm true")
    visit("confirm")
    time.sleep(1.5)
    pointer.tap("esc")
    expect("Escape says no", r"^confirm false")
    visit("prompt")
    time.sleep(1.5)
    pointer.type("bread")
    pointer.tap("enter")
    expect("an answer can be typed", r"^prompt bread")
    subprocess.run(["wl-copy", "from clipboard"], check=True)
    visit("prompt")
    time.sleep(1.5)
    pointer.tap("v", CTRL)
    pointer.tap("enter")
    expect("Ctrl+V pastes into a prompt", r"^prompt from clipboard")
    visit("copy")
    time.sleep(0.3)
    pointer.tap("a", CTRL)
    pointer.tap("c", CTRL)
    expect("a page asks after copying", r"^asked")
    time.sleep(0.4)
    pointer.tap("v", CTRL)
    pointer.tap("enter")
    expect("text copied from a page pastes into a prompt", r"^got page words")
    subprocess.run(["wl-copy", "pasted text"], check=True)
    visit("field")
    expect("a page field", r"^field ")
    pointer.click(*at(50, 30))
    pointer.tap("v", CTRL)
    expect(
        "Ctrl+V pastes the desktop clipboard into a page field", r"^field pasted text"
    )
    pointer.tap("a", CTRL)
    pointer.tap("x", CTRL)
    time.sleep(0.4)
    check(
        "Ctrl+X cuts it and puts it on the clipboard",
        title().startswith("field ") and clipboard() == "pasted text",
        (title(), clipboard()),
    )
    visit("secret")
    time.sleep(1.5)
    shot("login")
    pointer.type("me")
    pointer.tap("tab")
    pointer.type("pass")
    pointer.tap("enter")
    expect("a site can ask for a login", r"^let in")
    visit("where")
    time.sleep(1.5)
    shot("permission")
    pointer.tap("enter")
    time.sleep(0.5)
    check("Enter does not allow a permission", title().startswith("w "), title())
    pointer.tap("esc")
    expect("Escape blocks it", r"^place error 1")
    visit("unsaved")
    expect("a page with unsaved work", r"^unsaved")
    pointer.click(*at(150, 100))
    pointer.type("abc")
    pointer.tap("w", CTRL)
    time.sleep(1)
    shot("unsaved")
    pointer.tap("esc")
    time.sleep(0.5)
    check("it can stay open", title().startswith("unsaved"), title())
    pointer.tap("w", CTRL)
    time.sleep(1)
    pointer.tap("enter")
    expect("or close", r"^(?!unsaved)")
    visit_url(f"https://localhost:{safe_port}/get")
    time.sleep(2)
    shot("certificate")
    pointer.tap("enter")
    time.sleep(0.5)
    check(
        "Enter does not accept a bad certificate",
        "stranger" not in title() and "known" not in title(),
        title(),
    )
    pointer.tap("esc")
    time.sleep(0.5)
    check(
        "nor does Escape", "stranger" not in title() and "known" not in title(), title()
    )
    visit("get")
    expect("a page that will crash", r"/get")
    # Killed, because a real crash is only noticed once its dump is saved.
    for pid in page_processes():
        os.kill(pid, signal.SIGKILL)
    time.sleep(1.5)
    shot("crash")
    server.seen.clear()
    pointer.tap("enter")
    time.sleep(2)
    check("a page that crashed can be reloaded", "/get" in server.seen, server.seen)


def dragging():
    """A page drag moves its data to the drop target."""
    visit("drag")
    expect("a page with a draggable card", r"^drag")
    pointer.drag(*at(100, 90), *at(380, 150))
    expect("dragging a card into a lane drops it", r"^dropped card-1", 3)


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
server.seen = []
port = server.server_port
threading.Thread(target=server.serve_forever, daemon=True).start()
folder = os.environ["HOME"]
subprocess.run(
    [
        "openssl",
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "2",
        "-subj",
        "/CN=wrong",
        "-keyout",
        folder + "/key.pem",
        "-out",
        folder + "/cert.pem",
    ],
    check=True,
    capture_output=True,
)
safe = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
safe_port = safe.server_port
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(folder + "/cert.pem", folder + "/key.pem")
safe.socket = context.wrap_socket(safe.socket, server_side=True)
threading.Thread(target=safe.serve_forever, daemon=True).start()
pointer = Input()
app = start(f"file://{ROOT}/scripts/page.html")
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
    pointer.wheel(1)
    expect("one wheel notch", r"scroll=120 ")
    pointer.scroll_pixels(60)
    expect("a 60 pixel gesture scrolls like GTK", r"scroll=270 ")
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
    check(
        "spaces are saved",
        names == [("Personal", False, 5), ("work", False, 1), ("school", True, 2)],
        names,
    )
    icons = [s["icon"] for s in saved()["spaces"]]
    check("new spaces get different icons", len(set(icons)) == 3, icons)
    check(
        "the pinned tab is saved",
        sum(t["pinned"] for s in saved()["spaces"] for t in s["tabs"]) == 1,
    )
    stop(app)

    app = start()
    expect("the same tab opens after a restart", r"^login", 15)
    pinned = next(t for t in saved()["spaces"][0]["tabs"] if t["pinned"])
    pointer.tap("1", ALT)
    time.sleep(0.4)
    pointer.tap("1", CTRL)
    time.sleep(0.8)
    shot("pinned-restart")
    expect(
        "a pinned tab is still there and opens by its url",
        r"^(ready|known|menu|page)",
        8,
    )
    pointer.tap("3", ALT)
    time.sleep(0.4)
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
    check(
        "a space can be deleted from the keyboard",
        len(saved()["spaces"]) == 2,
        len(saved()["spaces"]),
    )
    stop(app)
    app = start()
    time.sleep(3)
    check("its logins go at the next start", not os.path.exists(folder))
    stop(app)

    app = start(f"http://localhost:{port}/get")
    expect("a page opens for the questions", r"/get", 15)
    basics()
    files()
    dragging()
    questions()
    stop(app)

    app = start(f"file://{ROOT}/scripts/page.html")
    expect("the still page opens", r"^ready", 15)
    pointer.move(*at(1000, 700))
    time.sleep(3)
    rates = drawing()
    check(
        "nothing is drawn while nothing changes",
        rates and not any(map(any, rates)),
        rates,
    )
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

    # The sidebar: show, hide, resize, and keep its size.
    app = start(f"http://localhost:{port}/width")
    expect("a page that knows its width", r"^width \d+", 15)
    width = lambda: int(re.search(r"width (\d+)", title())[1])
    time.sleep(0.5)
    w0 = width()
    pointer.tap("b", ALT)
    time.sleep(0.6)
    w1 = width()
    check("Alt+B collapses the sidebar", w1 - w0 > 200, (w0, w1))
    pointer.move(2, 600)
    time.sleep(0.7)
    shot("sidebar-peek")
    check(
        "touching the left edge shows the sidebar over the page",
        width() == w1,
        (w1, width()),
    )
    pointer.click(224, 24)
    time.sleep(0.6)
    check(
        "the sidebar button keeps the peeking sidebar open",
        abs(width() - w0) <= 4,
        (w0, width()),
    )
    pointer.click(224, 24)
    time.sleep(0.6)
    check("the sidebar button collapses it", abs(width() - w1) <= 4, (w1, width()))
    pointer.tap("b", ALT)
    time.sleep(0.6)
    check("Alt+B brings it back too", abs(width() - w0) <= 4, (w0, width()))
    pointer.drag(240, 600, 340, 600)
    time.sleep(0.5)
    w2 = width()
    shot("sidebar-resized")
    check("dragging the edge widens the sidebar", 80 < w0 - w2 < 120, (w0, w2))
    pointer.click(340 - 16, 24)
    time.sleep(0.6)
    check("it collapses at the new width", width() - w2 > 300, (w2, width()))
    pointer.tap("b", ALT)
    time.sleep(0.6)
    check("and comes back the same width", abs(width() - w2) <= 4, (w2, width()))
    saved_width = saved()["sidebar_width"]
    check("the width is saved", abs(saved_width - 340) <= 12, saved_width)

    # Spaces move when dragged along their row.
    for name in ("dragone", "dragtwo"):
        pointer.tap("n", ALT)
        time.sleep(0.3)
        pointer.type(name)
        pointer.tap("enter")
        time.sleep(0.35)
    time.sleep(1.3)
    before = [s["name"] for s in saved()["spaces"]]
    last = len(before) - 1
    start_x = 8 + ((340 - 8) - (36 * len(before) + 32)) // 2
    pointer.drag(start_x + last * 36 + 16, 1176, start_x + 16, 1176)
    time.sleep(1.3)
    after = [s["name"] for s in saved()["spaces"]]
    shot("spaces-reordered")
    check(
        "dragging a space reorders them",
        after[0] == "dragtwo" and sorted(after) == sorted(before),
        (before, after),
    )
    stop(app)

    # Pages: dark mode, a copy button, pasted images, favicons and the tab menu.
    app = start(f"http://localhost:{port}/api")
    expect("dark mode is on for pages", r"^dark true", 15)
    left = int(saved()["sidebar_width"]) + 8
    pointer.click(left + 60, 8 + 35)
    expect("a page's copy button reaches the clipboard", r"^copied ok true", 5)
    check(
        "with the text it copied", clipboard() == "hello from copy button", clipboard()
    )
    subprocess.run(["wl-copy", "--type", "image/png"], input=ICON, check=True)
    time.sleep(0.4)
    pointer.click(left + 120, 8 + 180)
    pointer.tap("v", CTRL)
    expect(
        "an image from another app pastes into a page",
        rf"^img image/png {len(ICON)}",
        6,
    )
    time.sleep(1.5)
    check("the page's favicon is fetched", "/icon.png" in server.seen, server.seen[-5:])
    shot("favicon")
    pinned_before = sum(t["pinned"] for s in saved()["spaces"] for t in s["tabs"])
    pointer.click(150, 130, RIGHT)
    time.sleep(0.5)
    shot("tab-menu")
    pointer.tap("enter")
    time.sleep(0.8)
    check(
        "a tab's menu adds it to Essentials",
        sum(t["pinned"] for s in saved()["spaces"] for t in s["tabs"])
        == pinned_before + 1,
    )
    shot("essentials")
    grid_start = 8 + ((int(saved()["sidebar_width"]) - 8) - 52) // 2
    pointer.click(grid_start + 26, 116, RIGHT)
    time.sleep(0.5)
    pointer.tap("enter")
    time.sleep(0.8)
    check(
        "and removes it again",
        sum(t["pinned"] for s in saved()["spaces"] for t in s["tabs"]) == pinned_before,
    )
    stop(app)
finally:
    if app.poll() is None:
        app.kill()
sys.exit(bool(failures))
