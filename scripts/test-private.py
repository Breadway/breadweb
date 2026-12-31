#!/usr/bin/env python3
"""Private spaces, links from other apps, and the desktop's search.

Run it with: scripts/hidden.sh scripts/test-private.py [SCREENSHOT_DIR]
"""

import os, subprocess, sys, time, threading, http.server, json, glob, shutil

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (
    scope[n] for n in ("Input", "title", "check", "expect", "shot", "failures")
)
CTRL, SHIFT = scope["CTRL"], scope["SHIFT"]
ALT = scope["ALT"]


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.endswith(".bin"):
            self.send_response(200)
            self.send_header("Content-Disposition", "attachment")
            self.send_header("Content-Length", "20000000")
            self.end_headers()
            try:
                for _ in range(200):
                    self.wfile.write(b"x" * 100_000)
                    time.sleep(.1)
            except OSError:
                pass
            return
        known = "breadcookie" in (self.headers.get("Cookie") or "")
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        if self.path.startswith("/set"):
            self.send_header("Set-Cookie", "breadcookie=1; Max-Age=9999; Path=/")
        self.end_headers()
        self.wfile.write(
            f"<title>{'known' if known else 'stranger'} {self.path}</title>".encode()
        )

    def log_message(self, *_):
        pass


site = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Site)
threading.Thread(target=site.serve_forever, daemon=True).start()
here = f"http://localhost:{site.server_port}"
profile = os.environ["BREADWEB_PROFILE"]
os.environ["BREADWEB_ADBLOCK_OFFLINE"] = "1"
os.makedirs(profile, exist_ok=True)
with open(profile + "/search-history.json", "w") as f:
    json.dump(["publichistorymarker"], f)
with open(profile + "/settings.json", "w") as f:
    json.dump({"suggestions": False, "ads_allowed": []}, f)
BIN = os.environ.get("BREADWEB_TEST_BINARY", f"{HERE}/../target/release/breadweb")
scope["KEYS"]["-"] = 12
pointer = Input()


def start(*a):
    return subprocess.Popen(
        [BIN, "--password-store=basic", *a], stderr=subprocess.DEVNULL
    )


def screen_text(*crop):
    # Optional OCR assertions for the window chrome, which has no scripting API.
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


app = start(here + "/set-plain")
try:
    expect("a plain page logs in", r"^stranger /set-plain", 15)
    import socket

    def ask(**request):
        c = socket.socket(socket.AF_UNIX)
        c.settimeout(4)
        c.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb.sock")
        c.sendall(json.dumps(request).encode() + b"\n")
        return json.loads(c.makefile().readline())

    second = start(here + "/from-outside")
    expect(
        "a link from another app opens in the same window", r"^known /from-outside", 8
    )
    try:
        code = second.wait(8)
    except subprocess.TimeoutExpired:
        code = "still running"
        second.kill()
    check("and the second start ends", code == 0, code)
    told = []
    def listen():
        c = socket.socket(socket.AF_UNIX)
        c.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb.sock")
        c.sendall(b'{"type":"follow"}\n')
        for line in c.makefile():
            told.append(json.loads(line)["downloads"])
    threading.Thread(target=listen, daemon=True).start()
    time.sleep(.5)
    check("a follower hears at once", told == [[]], told)
    ask(type="open", url=here + "/open.bin")
    time.sleep(3)
    last = told[-1]
    check("and of a download as it goes", len(told) > 2 and last[0]["name"] == "open.bin" and 0 < last[0]["received"] < last[0]["total"] == 20000000, last)
    ask(type="pause", on=True)
    time.sleep(1.5)
    last = told[-1]
    count = len(told)
    time.sleep(1.5)
    check("it can be paused", last[0]["paused"] and len(told) == count, (last, count, len(told)))
    ask(type="pause", on=False)
    time.sleep(1.5)
    check("and go on", not told[-1][0]["paused"] and told[-1][0]["received"] > last[0]["received"], told[-1])
    pointer.tap("w", CTRL)
    time.sleep(1)
    at = told[-1][0]["received"]
    time.sleep(2)
    check("a download goes on when its tab is closed", told[-1] and told[-1][0]["received"] > at, (at, told[-1]))
    end = time.monotonic() + 30
    while told[-1] and time.monotonic() < end:
        time.sleep(.2)
    whole = os.environ["HOME"] + "/Downloads/open.bin"
    check("and is whole at the end", os.path.exists(whole) and os.path.getsize(whole) == 20000000 and told[-1] == [], told[-1])
    pointer.tap("n", CTRL, SHIFT)
    time.sleep(0.8)
    shot("private-new")
    text = screen_text("650x230+635+255")
    if text is not None:
        check(
            "new Private does not show normal search history",
            "publichistorymarker" not in text,
            text,
        )
    pointer.type(here + "/set-secretpage")
    pointer.tap("enter")
    expect("a private space does not share logins", r"^stranger /set-secretpage", 8)
    pointer.tap("l", CTRL)
    time.sleep(0.3)
    pointer.type(here + "/get-secretpage")
    pointer.tap("enter")
    expect("it has its own while it is open", r"^known /get-secretpage", 8)
    pointer.tap("l", CTRL)
    time.sleep(.3)
    pointer.type(here + "/secretpage.bin")
    pointer.tap("enter")
    time.sleep(3)
    shot("private")
    check("nor is a private download told of", not any("secretpage" in d["name"] for all in told for d in all))
    pointer.tap("b", CTRL, SHIFT)
    with open(profile + "/settings.json") as f:
        check(
            "private ad exception does not change the shared settings",
            json.load(f)["ads_allowed"] == [],
        )
    pointer.tap("n", CTRL, SHIFT)
    time.sleep(.8)
    pointer.type(here + "/other-secretpage.bin")
    pointer.tap("enter")
    time.sleep(2)
    pointer.tap("w", CTRL)
    time.sleep(3)
    shot("private-closed")
    left = os.listdir(os.environ["HOME"] + "/Downloads")
    check("a private download stops with its tab", not any("other" in name for name in left), left)
    check("also not once its tab is closed", not any("secretpage" in d["name"] for all in told for d in all), told[-1])
    hits = ask(type="query", query="secretpage")["hits"]
    check("the desktop's search is not told about it", hits == [], hits)
    hits = ask(type="query", query="outside")["hits"]
    check("and finds other tabs", [h["kind"] for h in hits] == ["tab"], hits)
    check(
        "only web addresses are opened for others",
        "error" in ask(type="open", url="file:///etc/passwd"),
    )
    pointer.tap("f", CTRL)
    time.sleep(0.3)
    pointer.type("privatequery")
    pointer.tap("esc")
    pointer.tap("1", ALT)
    time.sleep(0.5)
    pointer.tap("t", CTRL)
    time.sleep(0.3)
    pointer.type("secretpage")
    text = screen_text("650x230+635+255")
    if text is not None:
        check(
            "normal address suggestions omit private tabs",
            "secretpage" in text and "open in private" not in text,
            text,
        )
    pointer.tap("esc")
    pointer.tap("2", ALT)
    time.sleep(0.5)
    pointer.tap("w", CTRL)
    time.sleep(1)
    expect("closing its last tab goes back", r"from-outside", 5)
    text = screen_text("240x1200+0+0")
    if text is not None:
        check("closing Private forgets its download rows", "secretpage" not in text, text)
    pointer.tap("f", CTRL)
    text = screen_text("420x65+1495+12")
    if text is not None:
        check("closing Private clears its Find query", "privatequery" not in text, text)
    pointer.tap("esc")
    pointer.tap("n", CTRL, SHIFT)
    time.sleep(0.5)
    pointer.type(here + "/again-secretpage")
    pointer.tap("enter")
    expect("a new private space knows nothing", r"^stranger /again-secretpage", 8)
    time.sleep(1)
    text = screen_text("240x1200+0+0")
    if text is not None:
        check("a new private space has no old download rows", "secretpage" not in text, text)
    ask(type="open", url=here + "/late.bin")
    time.sleep(2)
    pointer.tap("w", CTRL)
    time.sleep(1)
    check("one is going on without a tab", any(d["name"] == "late.bin" for d in told[-1]), told[-1])
finally:
    scope["stop"](app)
found = []
for f in glob.glob(profile + "/**/*", recursive=True):
    if os.path.isfile(f):
        try:
            if b"secretpage" in open(f, "rb").read():
                found.append(f)
        except OSError:
            pass
check(
    "the socket is gone",
    not os.path.exists(os.environ["XDG_RUNTIME_DIR"] + "/breadweb.sock"),
)
check("nothing private is on the disk", not found, found)
app = start()
try:
    expect("the next start is not private", r"from-outside|set-plain", 12)
finally:
    scope["stop"](app)
sys.exit(bool(failures))
