#!/usr/bin/env python3
"""BetterSEQTA+ theme and tools on mock SEQTA Learn pages, in a hidden session.

Run it with: scripts/hidden.sh /usr/bin/python3 scripts/test-seqta.py [SCREENSHOT_DIR]
"""
import json, os, sys, threading, time, http.server, subprocess
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
source = open(f"{ROOT}/scripts/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{ROOT}/scripts/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
Input, title, check, expect, shot, failures = (scope[n] for n in ("Input","title","check","expect","shot","failures"))
CTRL = scope["CTRL"]; at = scope["at"]; scope["KEYS"].update({"right":106})

TOOLS = b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html><head><title>SEQTA Learn tools</title>
<style>#toolbar{position:fixed;left:0;top:0;width:500px;height:50px;display:flex;align-items:center;background:#eee}.uiButton{box-sizing:border-box;width:100px;height:40px;padding:0}.timetablepage{position:fixed;left:30px;top:100px;width:500px;height:150px}.entry{height:50px;background:#ccc}body .rubric-wrap{position:fixed;left:30px;top:300px;width:400px;height:150px;background:#fff}body .rubric-wrap .bsplus-rubric-copy-host{width:100%;height:100%}.AssessableCriterion__rubric___{width:100%;height:100%}.bsplus-rubric-copy{box-sizing:border-box;width:100px;height:30px;padding:0}</style></head>
<body><div id=toolbar><button class="uiButton zoom out">out</button><button class="uiButton zoom in">in</button></div>
<div class="timetablepage"><div class="entry class">class</div><div class="entry assessment">assessment</div></div>
<div class="SelectedAssessment__x"><div class="rubric-wrap"><div class="AssessableCriterion__rubric___ Rubric__Rubric___"><div class="Rubric__line___"><div class="Rubric__meta___"><span class="Rubric__label___">Cat</span><span class="Rubric__description___">Crit</span></div><div class="Rubric__descriptor___ Rubric__selected___"><span class="Rubric__description___">Good</span></div><div class="Rubric__descriptor___"><span class="Rubric__description___">Needs work</span></div></div></div></div></div>
<script>let zoom=0;document.querySelector('.zoom.in').onclick=()=>zoom++;document.querySelector('.zoom.out').onclick=()=>zoom--;
setInterval(()=>{const c=document.querySelector('.entry.class'),r=document.querySelector('.bsplus-rubric-copy');document.title=`SEQTA Learn tools zoom${zoom} ${c?getComputedStyle(c).opacity:'-'} ${document.querySelectorAll('.bsplus-timetable-control').length} ${r?'1':'0'}`},100)</script></body></html>'''
class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Type","text/html"); self.end_headers()
        if self.path == "/seqta":
            self.wfile.write(b'''<!DOCTYPE html><!-- Copyright (c) SEQTA Software --><html><head><title>SEQTA Learn</title></head>
<body><div id=menu><ul><li class="item active"><label>Dashboard</label></li></ul></div>
<script>setInterval(()=>{const r=document.documentElement,g=id=>getComputedStyle(document.getElementById(id));document.title='SEQTA Learn '+(document.getElementById('breadweb-better-seqta')?'on':'off')+' '+getComputedStyle(r).getPropertyValue('--theme-primary').trim()+' '+g('menu').backgroundColor},100)</script></body></html>''')
        elif self.path == "/tools":
            self.wfile.write(TOOLS)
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
    pointer.tap("t",CTRL); time.sleep(.3); pointer.type(here+"/tools"); pointer.tap("enter")
    expect("timetable and assessment tools appear", r"^SEQTA Learn tools zoom0 1 3 1", 8)
    shot("tools-before")
    pointer.click(*at(224,25)); time.sleep(.3)
    shot("tools-out")
    expect("zoom out asks SEQTA to zoom out", r"zoom-1", 3)
    pointer.click(*at(256,25)); pointer.click(*at(256,25)); time.sleep(.4)
    expect("and zoom in", r"zoom1", 3)
    pointer.click(*at(308,25)); time.sleep(.4)
    expect("non-assessments can be dimmed", r"zoom1 0\.3 3 1", 3)
    pointer.click(*at(308,25)); time.sleep(.4)
    expect("and shown again", r"zoom1 1 3 1", 3)
    pointer.click(*at(370,425)); time.sleep(.8)
    clip = subprocess.run(["wl-paste", "-n"], text=True, capture_output=True, timeout=3).stdout
    expected = "Category\tCriterion\tBand 1\tBand 2\nCat\tCrit\tGood (selected)\tNeeds work"
    check("a rubric copies as a table", clip == expected, clip)
    pointer.click(192,24); time.sleep(.7)
    pointer.tap("down"); pointer.tap("down"); pointer.tap("enter"); time.sleep(.8)
    pointer.tap("esc"); time.sleep(.4)
    expect("turning the add-on off removes its tools", r"^SEQTA Learn tools zoom1 1 0 0", 5)
    pointer.tap("t",CTRL); time.sleep(.3); pointer.type(here+"/other"); pointer.tap("enter")
    expect("another site is untouched", r"^Other page off", 6)
finally: scope["stop"](app)
sys.exit(bool(failures))
