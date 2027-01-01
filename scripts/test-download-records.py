#!/usr/bin/env python3
"""Clearing download records and data leaves live transfers alone.

Run it with: scripts/hidden.sh scripts/test-download-records.py [SCREENSHOT_DIR]
"""

import hashlib
import http.server
import json
import os
import shutil
import subprocess
import sys
import threading
import time
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (
    scope[n] for n in ("Input", "title", "check", "expect", "shot", "failures")
)
CTRL, SHIFT, ALT = scope["CTRL"], scope["SHIFT"], scope["ALT"]
CACHE_TOKEN = "breadweb-cache-marker-2f9a4c7d"


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        global cache_requests
        parts = urllib.parse.urlsplit(self.path)
        name = parts.path.lstrip("/")
        query = urllib.parse.parse_qs(parts.query)
        if name == "cookieset":
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Set-Cookie", "probe=kept; Max-Age=3600; Path=/")
            self.end_headers()
            self.wfile.write(b"<title>cookie set</title>")
            return
        if name == "cookiecheck":
            with server_lock:
                seen_cookies.append(self.headers.get("Cookie", ""))
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(b"<title>cookie check</title>")
            return
        if name == "cachemarker":
            with server_lock:
                cache_requests += 1
            body = ("<title>cache</title>" + CACHE_TOKEN + " " * 200000).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.send_header("Cache-Control", "public, max-age=3600")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if name.endswith(".bin"):
            if name.startswith(("alltest", "cookiestest")):
                chunks, delay = 80, 0.1
            else:
                chunks, delay = 30, 0.2
            with server_lock:
                served.append(name)
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Content-Disposition", f"attachment; filename={name}")
            self.send_header("Content-Length", str(chunks * 200_000))
            self.end_headers()
            try:
                for _ in range(chunks):
                    self.wfile.write(b"x" * 200_000)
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


server_lock = threading.Lock()
served = []
seen_cookies = []
cache_requests = 0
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


def go(url):
    pointer.tap("l", CTRL)
    pointer.type(url)
    pointer.tap("enter")
    time.sleep(0.6)


def find_cache_marker():
    marker = CACHE_TOKEN.encode()
    for root, _, files in os.walk(profile):
        for name in files:
            path = os.path.join(root, name)
            try:
                with open(path, "rb") as handle:
                    if marker in handle.read():
                        return path
            except OSError:
                continue
    return None


def clear_settings(row):
    pointer.click(192, 24)
    time.sleep(0.5)
    for _ in range(3):
        pointer.tap("right")
        time.sleep(0.05)
    for _ in range(row):
        pointer.tap("down")
        time.sleep(0.05)
    pointer.tap("enter")
    time.sleep(0.3)
    pointer.tap("enter")
    time.sleep(0.4)


def digest(path):
    value = hashlib.sha256()
    with open(path, "rb") as handle:
        while chunk := handle.read(1_000_000):
            value.update(chunk)
    return value.hexdigest()


def finish_whole(name, chunks, label):
    total = chunks * 200_000
    path = os.path.join(home, "Downloads", name)
    wait_for(
        "the transfer finishes",
        lambda: os.path.exists(path) and os.path.getsize(path) == total,
        15,
    )
    if os.path.exists(path):
        expected = hashlib.sha256(b"x" * total).hexdigest()
        check(
            f"{label} has the correct full contents",
            os.path.getsize(path) == total and digest(path) == expected,
            (path, os.path.getsize(path)),
        )
    else:
        check(f"{label} has the correct full contents", False, path)


def prepare_data_markers():
    go(f"{here}/cookieset")
    go(f"{here}/cookiecheck")
    with server_lock:
        cookies = list(seen_cookies)
    check(
        "the cookie is present before clearing",
        bool(cookies) and "probe=kept" in cookies[-1],
        cookies[-1] if cookies else cookies,
    )
    go(f"{here}/cachemarker")
    marker = wait_for("the page enters the cache", find_cache_marker, 5)
    check("the cache holds the marker before clearing", bool(marker), marker)


def data_cleared(label, row, prefix):
    prepare_data_markers()
    paused = f"{prefix}paused.bin"
    running = f"{prefix}running.bin"
    secret = f"{prefix}private.bin"
    url = f"{here}/{{}}"
    ask(type="open", url=url.format(paused))
    wait_for("the paused download starts", lambda: downloads() or [], 5)
    time.sleep(0.3)
    ask(type="pause", on=True)
    time.sleep(0.4)
    record = downloads()
    check(
        f"{label}: the first public download is paused",
        any(item["name"] == paused and item["paused"] for item in record),
        record,
    )
    ask(type="open", url=url.format(running))
    wait_for(
        "the running download starts",
        lambda: len(served) >= 2 and len(downloads()) == 2,
        5,
    )
    time.sleep(0.3)
    record = downloads()
    check(
        f"{label}: one public download runs while the other is paused",
        any(item["name"] == running and not item["paused"] for item in record)
        and any(item["name"] == paused and item["paused"] for item in record),
        record,
    )
    pointer.tap("n", CTRL, SHIFT)
    time.sleep(0.8)
    go(url.format(secret))
    wait_for(
        "the private download starts",
        lambda: secret in served,
        5,
    )
    with server_lock:
        cookies_before = len(seen_cookies)
    clear_settings(row)
    shot(f"settings-cleared-{prefix}")
    status = " ".join((screen_text("760x760+580+100") or "").split())
    check(
        f"{label}: the status says the cache waits for running transfers",
        "cache clears when transfers finish" in status
        and "nothing to clear" not in status,
        status,
    )
    check(
        f"{label}: the status does not claim the cache is cleared",
        "cleared cookies and cache" not in status,
        status,
    )
    for _ in range(3):
        pointer.tap("left")
        time.sleep(0.05)
    pointer.tap("esc")
    time.sleep(0.3)
    pointer.tap("1", ALT)
    time.sleep(0.5)
    ask(type="pause", on=False)
    cleaned = False
    for _ in range(10):
        go(f"{here}/cookiecheck")
        wait_for(
            "cookies are checked after clearing",
            lambda: len(seen_cookies) > cookies_before,
            2,
        )
        with server_lock:
            cookie_after = seen_cookies[-1]
        if "probe=kept" not in cookie_after:
            cleaned = True
            break
        time.sleep(0.2)
    check(
        f"{label}: cookies are cleared immediately",
        cleaned,
        cookie_after,
    )
    finish_whole(paused, 80, f"{label}: paused public download")
    finish_whole(running, 80, f"{label}: running public download")
    finish_whole(secret, 80, f"{label}: private download")
    marker_gone = wait_for(
        "the deferred cache clear runs",
        lambda: find_cache_marker() is None,
        8,
    )
    check(
        f"{label}: the cache is cleared when transfers end",
        bool(marker_gone),
        marker_gone,
    )
    pending = os.path.join(profile, "pending-cache.json")
    check(
        f"{label}: no deferred cache clear remains",
        not os.path.exists(pending),
        pending,
    )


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
            pointer.tap("delete", SHIFT)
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
    data_cleared("Clear all data", 6, "alltest")
    data_cleared("Cookies and cache", 4, "cookiestest")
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
