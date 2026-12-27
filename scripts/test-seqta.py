#!/usr/bin/env python3
"""SEQTA dark mode on mock SEQTA pages, in a hidden browser session.

Run it with: scripts/hidden.sh /usr/bin/python3 scripts/test-seqta.py [SCREENSHOT_DIR]
"""
import json, os, sys, threading, time, http.server, subprocess
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
source = open(f"{ROOT}/scripts/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{ROOT}/scripts/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (scope[n] for n in ("Input","title","check","expect","shot","failures"))
CTRL = scope["CTRL"]; scope["KEYS"].update({"right":106})
SEQTA_PAGE = b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html data-theme="light"><head><title>SEQTA Learn</title>
<style>:root{--theme-bg-parts:255,255,255;--theme-fg-parts:0,0,0}body{margin:0;background:rgb(var(--theme-bg-parts));color:rgb(var(--theme-fg-parts))}#menu{width:160px;height:100vh;float:left}#content{padding:30px}.card{padding:20px;background:rgb(var(--theme-bg-parts))}</style></head>
<body class="legacy-root"><div id=menu><ul><li class="item active"><label>Welcome</label></li></ul></div>
<div id=content><div class=card>Welcome to SEQTA Learn!</div></div>
<script>setInterval(()=>{const r=document.documentElement,b=getComputedStyle(document.body),m=getComputedStyle(document.getElementById('menu'));document.title=`SEQTA Learn themed ${r.dataset.theme} ${getComputedStyle(r).getPropertyValue('--theme-bg-parts').trim()} ${document.querySelectorAll('#breadweb-seqta-dark').length} ${b.backgroundColor} ${m.backgroundImage.includes('gradient')?m.backgroundImage.slice(0,30):'plain'}`},100)</script></body></html>'''
class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type","text/html"); self.end_headers()
        if self.path == "/seqta":
            self.wfile.write(SEQTA_PAGE)
        else:
            self.wfile.write(b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html><head><title>Other page</title></head><body><script>setInterval(()=>{document.title='Other page '+document.documentElement.dataset.theme+' '+document.querySelectorAll('#breadweb-seqta-dark').length},100)</script></body></html>''')
    def log_message(self,*_): pass
site=http.server.ThreadingHTTPServer(("0.0.0.0",0),Site); threading.Thread(target=site.serve_forever,daemon=True).start()
here=f"http://localhost:{site.server_port}"; profile=os.environ["BREADWEB_PROFILE"]; os.environ["BREADWEB_ADBLOCK_OFFLINE"]="1"; os.environ["BREADWEB_STATS"]="1"
pointer=Input()
def start(*a):
    return subprocess.Popen([f"{ROOT}/target/release/breadweb","--password-store=basic",*a],stderr=subprocess.DEVNULL,stdout=subprocess.DEVNULL)
app=start(here+"/seqta")
try:
    expect("a SEQTA page starts in its own light theme", r"^SEQTA Learn themed light 255,255,255 0 rgb\(255, 255, 255\) plain", 15); time.sleep(1)
    pointer.click(192,24); time.sleep(0.8)
    pointer.tap("right"); time.sleep(.2); pointer.tap("right"); time.sleep(.3); shot("settings")
    pointer.tap("down"); pointer.tap("down"); pointer.tap("enter"); time.sleep(1)
    shot("enabled")
    expect("enabling applies the midnight theme and gradient sidebar", r"^SEQTA Learn themed dark 14, 21, 31 1 rgb\(14, 21, 31\) linear-gradient", 6)
    s=json.load(open(profile+"/settings.json")); check("and saves the setting", s.get("seqta_dark") is True, s)
    pointer.tap("enter"); time.sleep(.8); shot("off")
    expect("turning it off restores the page's own theme", r"^SEQTA Learn themed light 255,255,255 0 rgb\(255, 255, 255\) plain", 6)
    pointer.tap("enter"); time.sleep(.8)
    expect("and on again", r"^SEQTA Learn themed dark 14, 21, 31 1 rgb\(14, 21, 31\) linear-gradient", 6)
    pointer.tap("esc"); time.sleep(.3)
    pointer.tap("t",CTRL); time.sleep(.3); pointer.type(here+"/other"); pointer.tap("enter")
    expect("another site is untouched", r"^Other page undefined 0", 6)
finally: scope["stop"](app)
sys.exit(bool(failures))
