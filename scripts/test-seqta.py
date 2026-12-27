#!/usr/bin/env python3
"""BetterSEQTA+ theme toggle on a mock SEQTA Learn page, in a hidden browser session.

Run it with: scripts/hidden.sh /usr/bin/python3 scripts/test-seqta.py [SCREENSHOT_DIR]
"""
import json, os, sys, threading, time, http.server, subprocess
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
source = open(f"{ROOT}/scripts/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{ROOT}/scripts/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (scope[n] for n in ("Input","title","check","expect","shot","failures"))
CTRL = scope["CTRL"]; scope["KEYS"].update({"right":106})
class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type","text/html"); self.end_headers()
        if self.path == "/seqta":
            self.wfile.write(b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html><head><title>SEQTA Learn</title></head>
<body><div id=menu><ul><li class="item active"><label>Dashboard</label></li></ul></div>
<script>setInterval(()=>{const r=document.documentElement,g=id=>getComputedStyle(document.getElementById(id));document.title='SEQTA Learn '+(document.getElementById('breadweb-better-seqta')?'on':'off')+' '+getComputedStyle(r).getPropertyValue('--theme-primary').trim()+' '+g('menu').backgroundColor},100)</script></body></html>''')
        else:
            self.wfile.write(b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html><head><title>Other page</title></head><body><script>setInterval(()=>{document.title='Other page '+(document.getElementById('breadweb-better-seqta')?'on':'off')},100)</script></body></html>''')
    def log_message(self,*_): pass
site=http.server.ThreadingHTTPServer(("0.0.0.0",0),Site); threading.Thread(target=site.serve_forever,daemon=True).start()
here=f"http://localhost:{site.server_port}"; profile=os.environ["BREADWEB_PROFILE"]; os.environ["BREADWEB_ADBLOCK_OFFLINE"]="1"; os.environ["BREADWEB_STATS"]="1"
pointer=Input()
def start(*a):
    return subprocess.Popen([f"{ROOT}/target/release/breadweb","--password-store=basic",*a],stderr=subprocess.DEVNULL,stdout=subprocess.DEVNULL)
app=start(here+"/seqta")
try:
    expect("a SEQTA page starts without the theme", r"^SEQTA Learn off\s+rgba", 15); time.sleep(1)
    pointer.click(192,24); time.sleep(0.8)
    pointer.tap("right"); time.sleep(.2); pointer.tap("right"); time.sleep(.3); shot("settings")
    pointer.tap("down"); pointer.tap("down"); pointer.tap("enter"); time.sleep(1)
    shot("enabled")
    expect("enabling adds the dark theme and sidebar", r"^SEQTA Learn on #232323", 6)
    s=json.load(open(profile+"/settings.json")); check("and saves the setting", s.get("better_seqta") is True, s)
    pointer.tap("enter"); time.sleep(.8)
    expect("turning it off removes it, also live", r"^SEQTA Learn off\s+rgba", 6)
    pointer.tap("enter"); time.sleep(.8)
    expect("and on again", r"^SEQTA Learn on #232323", 6)
    pointer.tap("esc"); time.sleep(.3)
    pointer.tap("t",CTRL); time.sleep(.3); pointer.type(here+"/other"); pointer.tap("enter")
    expect("another site is untouched", r"^Other page off \- Breadweb", 6)
finally: scope["stop"](app)
sys.exit(bool(failures))
