#!/usr/bin/env python3
"""Zoom, permissions, sound, downloads and HTTPS only.

Run it with: scripts/hidden.sh scripts/test-basics.py [SCREENSHOT_DIR]
"""

import os, subprocess, sys, time, threading, http.server, json, re
HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (scope[n] for n in ("Input","title","check","expect","shot","failures"))
CTRL, RIGHT, at = scope["CTRL"], scope["RIGHT"], scope["at"]
import io, wave, math, struct
buf = io.BytesIO(); w = wave.open(buf, "wb"); w.setnchannels(1); w.setsampwidth(2); w.setframerate(8000)
w.writeframes(b"".join(struct.pack("<h", int(3000*math.sin(i/3))) for i in range(8000*20))); w.close()
PAGES = {
 "/zoom": "<title>z</title><script>const f=()=>document.title='ratio '+devicePixelRatio.toFixed(2);onresize=f;f()</script>",
 "/words": "<title>Rye loaf</title><body style='margin:0;font:40px sans-serif'><div style='height:60px'>sourdough</div><a href=/other style='position:absolute;top:150px;left:0;width:300px;height:100px'>a recipe</a>",
 "/geo": "<title>geo</title><body style='margin:0'><button style='width:300px;height:100px' onclick=\"navigator.geolocation.getCurrentPosition(()=>document.title='place ok',e=>document.title='place '+e.code)\">x</button>",
 "/sound": "<title>quiet</title><body style='margin:0'><audio id=a loop src=/tone.wav></audio><button style='width:300px;height:100px' onclick=\"a.play().then(()=>document.title='playing',e=>document.title='no '+e)\">x</button>",
}
class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        if self.path == "/slow.bin":
            self.send_header("Content-Type","application/octet-stream"); self.send_header("Content-Disposition","attachment; filename=slow.bin"); self.send_header("Content-Length",str(40*200000)); self.end_headers()
            try:
                for _ in range(40): self.wfile.write(b"x"*200000); time.sleep(0.25)
            except OSError: pass
            return
        body = buf.getvalue() if self.path == "/tone.wav" else PAGES.get(self.path, "<title>other</title>").encode()
        self.send_header("Content-Type", "audio/wav" if self.path == "/tone.wav" else "text/html"); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def log_message(self,*_): pass
site = http.server.ThreadingHTTPServer(("0.0.0.0",0),Site); threading.Thread(target=site.serve_forever,daemon=True).start()
here = f"http://localhost:{site.server_port}"
profile = os.environ["BREADWEB_PROFILE"]; os.environ["BREADWEB_ADBLOCK_OFFLINE"]="1"
pointer = Input()
def read(n):
    try: return json.load(open(f"{profile}/{n}.json"))
    except Exception as e: return repr(e)
def start(*a): return subprocess.Popen([f"{HERE}/../target/release/breadweb","--password-store=basic",*a], stderr=subprocess.DEVNULL)
def go(u):
    pointer.tap("t",CTRL); time.sleep(.3); pointer.type(u); pointer.tap("enter")
app = start(here+"/zoom")
try:
    expect("a page starts at its normal size", r"^ratio 1\.00", 15)
    pointer.tap("=",CTRL); expect("Ctrl and + makes it a tenth bigger", r"^ratio 1\.1", 4)
    time.sleep(.5); check("the size is kept for the site", read("settings").get("zooms")=={here:1.1}, read("settings"))
    go(here+"/geo"); expect("another page of the site is bigger too", r"^geo", 8); time.sleep(.5)
    pointer.click(*at(100,50)); time.sleep(.8); pointer.tap("esc"); expect("Escape blocks a permission", r"^place 1", 5)
    check("and that is not kept", not isinstance(read("permissions"),dict) or read("permissions")=={}, read("permissions"))
    shot("geo")
    go(here+"/sound"); expect("a page with sound", r"^quiet", 8); time.sleep(.5)
    pointer.click(*at(100,50)); expect("sound plays", r"^playing", 5); time.sleep(1); shot("playing")
    n = len(read("spaces")["spaces"][0]["tabs"]); print("tabs", n)
    y = 135 + (n-1)*38
    pointer.click(100,y,RIGHT); time.sleep(.5); shot("menu")
    for _ in range(5): pointer.tap("down")
    pointer.tap("enter"); time.sleep(1); shot("muted")
    check("the tab menu mutes a tab", read("spaces")["spaces"][0]["tabs"][-1].get("muted") is True, read("spaces")["spaces"][0]["tabs"])
    def notes():
        f = os.environ["HOME"]+"/.local/share/breadpad/notes.jsonl"
        return [json.loads(l) for l in open(f)] if os.path.exists(f) else []
    SHIFT = scope["SHIFT"]
    go(here+"/words"); expect("a page to keep", r"^Rye loaf", 8); time.sleep(.5)
    pointer.tap("u",CTRL,SHIFT); time.sleep(.8); shot("note")
    kept = notes(); check("a page is kept as a note", len(kept)==1 and kept[0]["body"]==f"Rye loaf\n{here}/words" and kept[0]["type"]=="note", kept)
    pointer.click(*at(60,30)); time.sleep(.05); pointer.click(*at(60,30)); time.sleep(.4)
    pointer.tap("u",CTRL,SHIFT); time.sleep(.8)
    check("what is selected is kept with it", notes()[-1]["body"]==f"sourdough\n\nRye loaf\n{here}/words", notes()[-1])
    pointer.click(*at(60,200),RIGHT); time.sleep(.5); shot("note-menu")
    for _ in range(5): pointer.tap("down")
    pointer.tap("enter"); time.sleep(.8)
    check("a link is kept from its menu", notes()[-1]["body"]==f"a recipe\n{here}/other", notes()[-1])
    time.sleep(3); shot("note-said")
    go(here+"/slow.bin"); time.sleep(2); shot("downloading")
    pointer.click(240-104+16, 1145-0-25); time.sleep(1.2); shot("paused")
    d = read("downloads"); check("a download can be paused", isinstance(d,list) and d and d[0]["paused"], d)
    pointer.click(240-104+16, 1145-0-25); time.sleep(12)
    d = read("downloads"); check("and goes on to the end", isinstance(d,list) and d and d[0]["done"], d)
finally: scope["stop"](app)
s = read("settings"); s["https_only"]=True; json.dump(s,open(profile+"/settings.json","w"))
app = start("http://example.com/")
try:
    expect("a page opens with HTTPS only on", r"^Example Domain", 15); time.sleep(1.5)
    urls=[t["url"] for sp in read("spaces")["spaces"] for t in sp["tabs"]]
    check("over HTTPS", "https://example.com/" in urls, urls)
finally: scope["stop"](app)
sys.exit(bool(failures))
