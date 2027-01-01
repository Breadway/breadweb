#!/usr/bin/env python3
"""Uses the password panel with real keys, a made-up account and Vaultwarden.

Run it with: VAULTWARDEN=/path/to/vaultwarden scripts/hidden.sh scripts/panel.py [SCREENSHOT_DIR]
"""

import json
import os
import signal
import socket
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
assert os.environ["HOME"].startswith("/tmp/bw."), "run it through scripts/hidden.sh"


def borrow(name, end):
    """The helpers of another test, without running it."""
    source = open(f"{HERE}/{name}").read().split(end)[0]
    scope = {"__file__": f"{HERE}/{name}", "__name__": name}
    exec(compile(source, name, "exec"), scope)
    return scope


vault = borrow("vault.py", "\nstarted = []")
smoke = borrow("smoke.py", '\nos.environ["BREADWEB_STATS"]')
Input, title, check, shot, failures = (
    smoke[n] for n in ("Input", "title", "check", "shot", "failures")
)
CTRL, SHIFT, KEYS = smoke["CTRL"], smoke["SHIFT"], smoke["KEYS"]
http = smoke["http"]
KEYS.update({"@": 3})

FORM = """<!doctype html><title>form</title><body style="margin:0">
<form><input name=email type=email style="width:300px;height:60px"><br>
<input type=password id=p style="width:300px;height:60px"><br>
<input type=password style="display:none" id=trap></form>
<iframe src="http://127.0.0.1:PORT/frame" style="width:400px;height:200px"></iframe>
<script>let inner = "";
onmessage = e => inner = e.data;
setInterval(() => document.title = `form [${document.forms[0].email.value}] [${p.value}] trap[${trap.value}] frame[${inner}]`, 100)</script>"""
SHOP = """<!doctype html><title>shop</title><body style="margin:0"><form>
<input autocomplete=cc-name id=who><input name=cardnumber id=num><select id=mm name=exp_month><option value="">Month<option value=1>01<option value=4>04</select>
<select id=yy name=exp_year><option>Year<option>2029<option>2030</select><input name=cvc id=cvc><input name=coupon id=other></form>
<script>setInterval(() => document.title = `shop [${who.value}] [${num.value}] [${mm.value}/${yy.value}] [${cvc.value}] other[${other.value}]`, 100)</script>"""
STEP = """<!doctype html><title>step</title><body style="margin:0"><input id=c autocomplete=one-time-code style="width:300px;height:60px">
<script>setInterval(() => document.title = `step [${c.value}]`, 100)</script>"""
BOXES = """<!doctype html><title>boxes</title><body style="margin:0"><form><input autocomplete=one-time-code maxlength=1 style="width:60px;height:60px">
<input maxlength=1><input maxlength=1><input maxlength=1><input maxlength=1><input maxlength=1></form>
<script>setInterval(() => document.title = `boxes [${[...document.querySelectorAll("input")].map(e => e.value).join("")}]`, 100)</script>"""
FRAME = """<form><input name=user><input type=password id=p></form>
<script>setInterval(() => parent.postMessage(document.forms[0].user.value + p.value, "*"), 100)</script>"""


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        page = {"/frame": FRAME, "/shop": SHOP, "/step": STEP, "/boxes": BOXES}.get(self.path, FORM)
        self.wfile.write(page.replace("PORT", str(self.server.server_port)).encode())

    def log_message(self, *_):
        pass


def expect(what, *wanted, seconds=6):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not all(w in title() for w in wanted):
        time.sleep(0.05)
    check(what, all(w in title() for w in wanted), title())


def pasted():
    got = subprocess.run(["wl-paste", "-n"], capture_output=True, text=True, timeout=5)
    kinds = subprocess.run(
        ["wl-paste", "-l"], capture_output=True, text=True, timeout=5
    )
    return got.stdout, kinds.stdout


def write(keys, text):
    for c in text:
        keys.tap("2", SHIFT) if c == "@" else keys.type(c)


def main():
    home = os.environ["HOME"]
    port = vault["free_port"]()
    server = f"http://localhost:{port}"
    os.mkdir(home + "/server")
    running.append(
        subprocess.Popen(
            [os.environ.get("VAULTWARDEN", "vaultwarden")],
            cwd=home,
            env={
                **os.environ,
                "DATA_FOLDER": home + "/server",
                "ROCKET_ADDRESS": "127.0.0.1",
                "ROCKET_PORT": str(port),
                "DOMAIN": server,
                "WEB_VAULT_ENABLED": "false",
            },
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    )
    for _ in range(200):
        try:
            vault["urllib"].request.urlopen(server + "/alive", timeout=1)
            break
        except OSError:
            time.sleep(0.05)
    site = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Site)
    smoke["threading"].Thread(target=site.serve_forever, daemon=True).start()
    here = f"http://localhost:{site.server_port}"
    account = vault["Account"](server)
    account.add(
        [
            account.login(f"Site {i}", f"https://site{i}.com", f"user{i}", f"pw{i}")
            for i in range(1000)
        ]
    )
    account.add(
        [
            account.login(
                "Bakery",
                here,
                "crumb@bakery.com",
                "s3cret\"'</script>${1}",
                "JBSWY3DPEHPK3PXP",
            ),
            account.login("Vault door", here, "guard", "gold", guarded=True),
        ]
    )

    own = lambda text: vault["seal"](text, account.keys)
    card = {"cardholderName": own("C Rumb"), "brand": own("Visa"), "number": own("4111111111111234"),
            "expMonth": own("4"), "expYear": own("2030"), "code": own("987")}
    account.add([{"type": 3, "encryptedFor": account.user_id(), "name": own("Bread card"), "notes": None, "favorite": False, "reprompt": 0, "card": card}])

    keys = Input()
    log = open(home + "/breadweb.log", "w")
    app = subprocess.Popen(
        [f"{HERE}/../target/release/breadweb", "--password-store=basic", here],
        stderr=log,
    )
    running.append(app)
    expect("a page with a login form", "form []", seconds=15)
    time.sleep(1)

    keys.tap("l", CTRL, SHIFT)
    time.sleep(1)
    shot("vault-new")
    keys.tap("tab", SHIFT)
    write(keys, server)
    keys.tap("tab")
    write(keys, vault["EMAIL"])
    keys.tap("tab")
    write(keys, "wrong")
    keys.tap("enter")
    time.sleep(1.5)
    shot("vault-wrong")
    for _ in range(5):
        keys.tap("backspace")
    write(keys, vault["MASTER"])
    keys.tap("enter")
    time.sleep(3)
    shot("vault-open")
    keys.tap("enter")
    expect(
        "Enter fills this site's login",
        "[crumb@bakery.com]",
        "[s3cret\"'</script>${1}]",
    )
    time.sleep(0.5)
    check(
        "not into hidden fields or another site's frame",
        "trap[] frame[]" in title(),
        title(),
    )

    text = pasted()[0]
    check("and its one-time code is copied", len(text) == 6 and text.isdigit(), text)

    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.type("site 77")
    time.sleep(0.4)
    shot("vault-search")
    keys.tap("enter")
    time.sleep(1)
    shot("vault-other")
    check(
        "a login of another site is not filled",
        "user77" not in title() and "pw77" not in title(),
        title(),
    )
    keys.tap("p", CTRL)
    time.sleep(1)
    text, kinds = pasted()
    check("but it can be copied", text == "pw77", text)
    check(
        "and is marked as a password",
        "x-kde-passwordManagerHint" in kinds,
        kinds.split(),
    )

    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.tap("o", CTRL)
    time.sleep(0.7)
    text = pasted()[0]
    check("a one-time code can be copied", len(text) == 6 and text.isdigit(), text)

    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.tap("down")
    keys.tap("enter")
    time.sleep(0.8)
    shot("vault-guarded")
    check("a protected login is not filled at once", "gold" not in title())
    write(keys, vault["MASTER"])
    keys.tap("enter")
    expect("but is with the master password", "[guard]", "[gold]")

    smoke["visit_url"].__globals__["pointer"] = keys
    smoke["visit_url"](f"{here}/join")
    expect("an empty form", "form [] []")
    at = smoke["at"]
    keys.click(*at(50, 30))
    time.sleep(0.8)
    shot("vault-hints")
    keys.tap("down")
    keys.tap("enter")
    expect("a suggestion under the field fills it", "[crumb@bakery.com]", "[s3cret")
    time.sleep(1)
    shot("vault-hinted")
    smoke["visit_url"](f"{here}/join")
    expect("the form is empty again", "form [] []")
    keys.click(*at(50, 100))
    time.sleep(0.8)
    keys.type("x")
    expect("typing goes to the page", "[] [x]")
    smoke["visit_url"](f"{here}/join")
    expect("and once more", "form [] []")
    import re
    for path in ("step", "boxes"):
        smoke["visit_url"](f"{here}/{path}")
        expect(f"a page that asks for a code: {path}", f"{path} []")
        keys.click(*at(30, 30))
        time.sleep(0.8)
        shot(f"vault-{path}")
        keys.tap("down")
        keys.tap("enter")
        time.sleep(1)
        check(f"a suggestion fills the code: {path}", re.search(r"\[\d{6}\]", title()), title())
    def sign_in(user, secret):
        smoke["visit_url"](f"{here}/join")
        expect("a form to sign in", "form [] []")
        keys.click(*at(50, 30))
        keys.tap("esc")
        write(keys, user)
        keys.click(*at(50, 100))
        keys.tap("esc")
        keys.type(secret)
        keys.tap("enter")
        time.sleep(1.5)

    def listed(what="list"):
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock")
            lines = s.makefile()
            s.sendall(json.dumps({"do": what}).encode() + b"\n")
            reply = json.loads(lines.readline())
            return reply["items" if what == "trash" else "logins"]

    def saved():
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock")
            lines = s.makefile()
            s.sendall(json.dumps({"do": "list", "page": here}).encode() + b"\n")
            return {l["user"]: l for l in json.loads(lines.readline())["logins"][:5]}

    sign_in("newuser@mill.com", "firstpass")
    shot("vault-offer")
    check("nothing is saved without asking", "newuser@mill.com" not in saved(), list(saved()))
    keys.tap("s", CTRL, SHIFT)
    time.sleep(2)
    check("a login that was used can be saved", "newuser@mill.com" in saved(), list(saved()))
    sign_in("newuser@mill.com", "otherpass")
    shot("vault-update")
    keys.tap("s", CTRL, SHIFT)
    time.sleep(2)
    new = saved()["newuser@mill.com"]
    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.type("newuser")
    time.sleep(0.3)
    keys.tap("p", CTRL)
    time.sleep(1)
    check("and its password updated", pasted()[0] == "otherpass", pasted()[0])
    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.tap("n", CTRL)
    time.sleep(0.7)
    keys.type("miller")
    time.sleep(0.2)
    shot("vault-edit")
    keys.tap("enter")
    expect("a new login is saved and filled", "[miller]")
    made = title().split("[miller] [")[1].split("]")[0]
    check("with a made-up password", len(made) == 20 and "gold" not in made, made)

    def panel(search):
        keys.tap("l", CTRL, SHIFT)
        time.sleep(0.8)
        keys.type(search)
        time.sleep(0.4)

    panel("bread card")
    shot("vault-card-listed")
    keys.tap("enter")
    time.sleep(0.8)
    shot("vault-card")
    keys.tap("down")
    keys.tap("enter")
    time.sleep(1)
    check("a card's number can be copied", pasted()[0] == "4111111111111234", pasted()[0])
    panel("bread card")
    keys.tap("enter")
    time.sleep(0.6)
    KEYS["delete"] = 111
    keys.tap("delete")
    time.sleep(0.6)
    shot("vault-armed")
    items = lambda: [l["name"] for l in listed()]
    check("deleting takes a second press", "Bread card" in items())
    keys.tap("delete")
    time.sleep(2.5)
    check("and then it is gone", "Bread card" not in items())
    shot("vault-list")
    keys.tap("tab")
    keys.tap("tab")
    keys.tap("enter")
    time.sleep(1.5)
    shot("vault-trash")
    keys.tap("enter")
    time.sleep(3)
    check("and Enter in the trash brings it back", "Bread card" in items())
    shot("vault-trash-empty")
    keys.tap("esc")
    time.sleep(1)
    keys.type("bread card")
    time.sleep(0.4)
    keys.tap("d", CTRL)
    time.sleep(1.5)
    shot("vault-favourite")
    check("Ctrl+D makes a favourite", [l["name"] for l in listed() if l["favourite"]] == ["Bread card"])
    keys.tap("enter")
    time.sleep(0.6)
    keys.tap("delete")
    keys.tap("delete")
    time.sleep(2.5)
    keys.tap("tab")
    keys.tap("tab")
    keys.tap("enter")
    time.sleep(1.5)
    keys.tap("delete")
    time.sleep(0.4)
    shot("vault-purge")
    trash = lambda: [i["name"] for i in listed("trash")]
    check("deleting for good takes a second press", trash() == ["Bread card"], trash())
    keys.tap("delete")
    time.sleep(2)
    check("and empties the trash", trash() == [] and "Bread card" not in items(), trash())
    keys.tap("esc")
    time.sleep(0.6)
    keys.tap("esc")
    time.sleep(0.4)
    panel("")
    keys.tap("n", CTRL)
    time.sleep(0.7)
    before = len(items())
    for _ in range(4):
        keys.tap("tab")
    shot("vault-new-kinds")
    keys.tap("enter")
    time.sleep(0.5)
    shot("vault-new-card")
    check("Enter on a button presses it, and saves nothing", len(items()) == before)
    keys.type("shopping")
    for text in ("ann baker", "5555444433331111", "", "4", "2030", "321"):
        keys.tap("tab")
        keys.type(text)
    keys.tap("tab")
    keys.type("one")
    keys.tap("enter")
    keys.type("two")
    time.sleep(0.4)
    shot("vault-card-form")
    keys.tap("enter", CTRL)
    time.sleep(2.5)
    check("a card can be added", "shopping" in items(), items()[:3])
    smoke["visit_url"](f"{here}/shop")
    expect("a shop", "shop []")
    panel("shopping")
    keys.tap("enter", CTRL)
    expect("Ctrl+Enter fills the card", "[ann baker]", "[5555444433331111]", "[4/2030]", "[321]", "other[]")
    panel("shopping")
    keys.tap("e", CTRL)
    time.sleep(0.8)
    shot("vault-card-edit")
    keys.tap("tab")
    keys.tap("a", CTRL)
    keys.type("bob")
    keys.tap("enter")
    time.sleep(2.5)
    panel("shopping")
    keys.tap("enter", CTRL)
    expect("a change is saved, and the rest is kept", "[bob]", "[5555444433331111]", "[321]")
    time.sleep(0.5)
    panel("miller")
    keys.tap("i", CTRL)
    time.sleep(0.6)
    shot("vault-login")
    keys.tap("esc")
    time.sleep(0.3)
    keys.tap("esc")
    time.sleep(0.3)

    KEYS.update({"4": 5, "7": 8, "1": 2})
    panel("")
    for _ in range(3):
        keys.tap("tab")
    keys.tap("enter")
    time.sleep(0.6)
    keys.type("4711")
    keys.tap("tab")
    keys.type("4711")
    shot("vault-pin")
    keys.tap("enter")
    time.sleep(1.2)
    for _ in range(4):
        keys.tap("tab")
    keys.tap("enter")
    time.sleep(1)
    keys.type("4444")
    keys.tap("enter")
    time.sleep(1.2)
    shot("vault-pin-wrong")
    def state():
        with socket.socket(socket.AF_UNIX) as s:
            s.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock")
            s.sendall(b'{"do": "status"}\n')
            return json.loads(s.makefile().readline())
    check("a PIN is set, and a wrong one does not open the vault", state()["state"] == "locked" and state()["pin"], state())
    keys.type("4711")
    keys.tap("enter")
    time.sleep(1.2)
    check("the right PIN does", state()["state"] == "open", state())
    shot("vault-pin-open")
    keys.tap("esc")
    time.sleep(0.4)

    smoke["visit_url"](f"http://127.0.0.1:{site.server_port}/")
    expect("the same page at another address", "form []")
    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.7)
    keys.type("bakery")
    time.sleep(0.3)
    keys.tap("enter")
    time.sleep(1)
    check(
        "does not get the login",
        "s3cret" not in title() and "crumb" not in title(),
        title(),
    )
    keys.tap("esc")
    time.sleep(27)
    check("what was copied goes away", pasted()[0] == "", pasted()[0])

    log.flush()
    check(
        "nothing secret is in the log",
        not any(
            s in open(home + "/breadweb.log").read()
            for s in ("s3cret", vault["MASTER"], "gold", "pw77", "firstpass", "otherpass", "4111111111111234", "5555444433331111")
        ),
    )
    smoke["stop"](app)


running = []
try:
    main()
finally:
    vault["stop_vault"]()
    for process in running:
        if process.poll() is None:
            process.kill()
    if failures or sys.exc_info()[0]:
        print(
            open(os.environ["HOME"] + "/breadweb.log").read()[-1200:]
            if running[1:]
            else "breadweb did not start"
        )
sys.exit(bool(failures))
