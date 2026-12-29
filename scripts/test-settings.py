#!/usr/bin/env python3
"""Changes settings with the keyboard, and restarts after a kill.

Run it with: scripts/hidden.sh scripts/test-settings.py [SCREENSHOT_DIR]
"""

import os, subprocess, sys, time, threading, http.server, json

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (
    scope[n] for n in ("Input", "title", "check", "expect", "shot", "failures")
)
CTRL = scope["CTRL"]
scope["KEYS"].update({"up": 103, "right": 106, "left": 105})


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(
            f"<title>x</title><script>const m=matchMedia('(prefers-color-scheme: dark)'),f=()=>document.title='{self.path[1:]} dark '+m.matches;m.onchange=f;f()</script>".encode()
        )

    def log_message(self, *_):
        pass


site = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Site)
threading.Thread(target=site.serve_forever, daemon=True).start()
here = f"http://localhost:{site.server_port}"
profile = os.environ["BREADWEB_PROFILE"]
os.environ["BREADWEB_ADBLOCK_OFFLINE"] = "1"
pointer = Input()
read = lambda n: json.load(open(f"{profile}/{n}.json"))
BIN = os.environ.get("BREADWEB_TEST_BINARY", f"{HERE}/../target/release/breadweb")


def start(*a):
    return subprocess.Popen(
        [BIN, "--password-store=basic", *a], stderr=subprocess.DEVNULL
    )


def keys(*ks):
    for k in ks:
        pointer.tap(k)
        time.sleep(0.15)


app = start(here + "/one")
try:
    expect("sites are dark at first", r"^one dark true", 15)
    time.sleep(1)
    pointer.click(192, 24)
    time.sleep(0.8)
    shot("general")
    keys("down", "enter")
    time.sleep(0.5)
    check(
        "a setting is changed with the keyboard",
        read("settings")["dark_sites"] is False,
    )
    expect("and an open page follows at once", r"^one dark false", 4)
    keys("right", "enter")
    time.sleep(0.3)
    shot("search")
    check(
        "the search engine can be changed",
        read("settings")["engine"] == "DuckDuckGo",
        read("settings"),
    )
    keys("right")
    time.sleep(0.3)
    shot("privacy")
    keys("right")
    time.sleep(0.3)
    shot("data")
    keys("down", "down", "enter")
    time.sleep(0.3)
    shot("armed")
    check("clearing asks for a second press", len(read("history")) > 0)
    keys("esc")
    pointer.tap(",", CTRL)
    time.sleep(0.3)
    keys("down", "down", "enter")
    check("closing settings disarms the clear action", len(read("history")) > 0)
    keys("up", "down", "enter")
    check("moving off the action disarms it", len(read("history")) > 0)
    keys("enter")
    time.sleep(0.4)
    check("and then clears", read("history") == [], read("history"))
    keys("left", "left", "left", "up", "up")
    pointer.tap("esc")
    time.sleep(0.3)
    pointer.tap("t", CTRL)
    time.sleep(0.3)
    pointer.type("rye loaf")
    shot("typed")
    pointer.tap("enter")
    time.sleep(2.5)
    shot("searched")
    urls = [t["url"] for t in read("spaces")["spaces"][0]["tabs"]]
    check("searches go to that engine", any("duckduckgo.com" in u for u in urls), urls)
finally:
    scope["stop"](app)
s = read("settings")
s["reopen_tabs"] = False
json.dump(s, open(profile + "/settings.json", "w"))
st = read("spaces")
st["spaces"][0]["tabs"][1]["pinned"] = True
json.dump(st, open(profile + "/spaces.json", "w"))
app = start()
try:
    time.sleep(3)
    shot("restart")
finally:
    scope["stop"](app)
tabs = [(t["url"], t["pinned"]) for t in read("spaces")["spaces"][0]["tabs"]]
s = read("settings")
s["reopen_tabs"] = True
json.dump(s, open(profile + "/settings.json", "w"))
check("only Essentials come back if chosen", tabs == [(here + "/one", True)], tabs)
app = start(here + "/crash")
expect("a page before a crash", r"^crash dark", 15)
time.sleep(1.5)
app.kill()
app.wait()
time.sleep(1.5)
app = start()
try:
    expect("its tab is back after breadweb is killed", r"^crash dark", 15)
finally:
    scope["stop"](app)
sys.exit(bool(failures))
