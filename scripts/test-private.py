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
    pointer.tap("b", CTRL, SHIFT)
    with open(profile + "/settings.json") as f:
        check(
            "private ad exception does not change the shared settings",
            json.load(f)["ads_allowed"] == [],
        )
    time.sleep(2)
    shot("private")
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
    time.sleep(2)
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
