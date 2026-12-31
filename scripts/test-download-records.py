#!/usr/bin/env python3
"""Clearing download records leaves live transfers alone.

Run it with: scripts/hidden.sh scripts/test-download-records.py [SCREENSHOT_DIR]
"""

import os, subprocess, sys, time, threading, http.server, json, glob, shutil

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (
    scope[n] for n in ("Input", "title", "check", "expect", "shot", "failures")
)
CTRL = scope["CTRL"]


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        name = self.path.lstrip("/")
        if name.endswith(".bin"):
            chunks, size, delay = 30, 200_000, 0.2
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", f"attachment; filename={name}")
            self.send_header("Content-Length", str(chunks * size))
            self.end_headers()
            try:
                for _ in range(chunks):
                    self.wfile.write(b"x" * size)
                    time.sleep(delay)
            except OSError:
                pass
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<title>downloads</title><body>ready</body>")

    def log_message(self, *args):
        pass


class Quiet(Site):
    pass


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Quiet)
threading.Thread(target=server.serve_forever, daemon=True).start()
here = f"http://localhost:{server.server_port}"
BIN = f"{HERE}/../target/release/breadweb"
pointer = Input()
profile = os.environ["BREADWEB_PROFILE"]
home = os.environ["HOME"]


def read(name):
    try:
        return json.load(open(f"{profile}/{name}.json"))
    except Exception:
        return None


def start(*a):
    return subprocess.Popen(
        [BIN, "--password-store=basic", *a], stderr=subprocess.DEVNULL
    )


def ask(**request):
    import socket

    c = socket.socket(socket.AF_UNIX)
    c.settimeout(4)
    c.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb.sock")
    c.sendall(json.dumps(request).encode() + b"\n")
    return json.loads(c.makefile().readline())


def wait_for(what, check_fn, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        value = check_fn()
        if value:
            return value
        time.sleep(0.05)
    return check_fn()


def downloads():
    return read("downloads") or []




def click_clear_downloads():
    if not all(shutil.which(tool) for tool in ("grim", "tesseract")):
        pointer.click(1146, 790)
        return
    time.sleep(0.3)
    picture = subprocess.check_output(["grim", "-"], timeout=10)
    rows = subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", "6", "tsv"],
        input=picture,
        stderr=subprocess.DEVNULL,
    ).decode()
    for line in rows.splitlines()[1:]:
        parts = line.split("\t")
        if len(parts) >= 12 and parts[11].lower().startswith("clear"):
            left, top, width, height = (int(parts[i]) for i in range(6, 10))
            if left > 900 and top > 600 and height > 15:
                pointer.click(left + width // 2, top + height // 2)
                return
    pointer.click(1146, 790)


def screen_text(*crop):
    if not all(shutil.which(tool) for tool in ("grim", "magick", "tesseract")):
        return None
    time.sleep(0.4)
    picture = subprocess.check_output(["grim", "-"], timeout=10)
    image = subprocess.run(
        ["magick", "png:-", "-crop", crop[0], "+repage", "-resize", "200%", "png:-"],
        input=picture,
        check=True,
        capture_output=True,
        timeout=10,
    ).stdout
    text = subprocess.run(
        ["tesseract", "stdin", "stdout", "--psm", "6"],
        input=image,
        check=True,
        capture_output=True,
        timeout=10,
    )
    return text.stdout.decode().lower()

app = start(here + "/")
try:
    expect("the downloads page opens", "downloads", 15)
    time.sleep(0.5)
    for name in ("clear-slow.bin", "remove-slow.bin", "pause-slow.bin"):
        ask(type="open", url=f"{here}/{name}")
        record = wait_for("the download starts", lambda: downloads() or [], 5)
        check(f"{name} has a download record", bool(record), record)
        if name.startswith("pause-"):
            time.sleep(0.3)
            pointer.click(152, 1120)
            time.sleep(0.5)
            paused = downloads()
            check(
                f"{name} is paused before clearing",
                bool(paused) and paused[0]["paused"],
                paused,
            )
        else:
            time.sleep(0.5)
        pointer.tap("j", CTRL)
        time.sleep(0.5)
        shot(f"library-{name}")
        if name.startswith("remove-"):
            pointer.tap("delete", scope["SHIFT"])
        else:
            click_clear_downloads()
        time.sleep(0.5)
        after = downloads()
        check(f"{name} record is cleared without stopping it", not after, after)
        pointer.tap("esc")
        time.sleep(0.3)
        if name.startswith("pause-"):
            pointer.click(152, 1120)
            time.sleep(0.5)
        final = os.path.join(home, "Downloads", name)
        done = wait_for(
            "the transfer finishes",
            lambda: os.path.exists(final) and os.path.getsize(final) == 30 * 200_000,
            9,
        )
        check(f"{name} finishes after clearing its record", done, final)
        time.sleep(0.5)
        after = downloads()
        check(f"{name} is not recorded again when it finishes", not after, after)
        shot(f"finished-{name}")
    words = screen_text("240x1200+0+0")
    if words is not None:
        check(
            "cleared downloads stay out of the sidebar",
            "slow.bin" not in words.lower(),
            words,
        )
finally:
    scope["stop"](app)
sys.exit(bool(failures))
