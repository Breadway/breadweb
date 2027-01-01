#!/usr/bin/env python3
"""Uses passkeys with real keys, a made-up account and Vaultwarden.

Run it with: VAULTWARDEN=/path/to/vaultwarden scripts/hidden.sh scripts/passkeys.py [SCREENSHOT_DIR]
"""

import base64
import hashlib
import json
import os
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.parse

from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec

HERE = os.path.dirname(os.path.abspath(__file__))
assert os.environ["HOME"].startswith("/tmp/bw."), "run it through scripts/hidden.sh"
ROOT = os.path.dirname(HERE)


def borrow(name, end):
    source = open(f"{HERE}/{name}").read().split(end)[0]
    scope = {"__file__": f"{HERE}/{name}", "__name__": name}
    exec(compile(source, name, "exec"), scope)
    return scope


vault_tools = borrow("vault.py", "\nstarted = []")
smoke = borrow("smoke.py", '\nos.environ["BREADWEB_STATS"]')
Input, title, check, shot, failures = (smoke[n] for n in ("Input", "title", "check", "shot", "failures"))
CTRL, SHIFT = smoke["CTRL"], smoke["SHIFT"]
KEYS = smoke["KEYS"]
KEYS.update({"@": 3, "-": 12, "_": 12})
http = smoke["http"]

SCRIPT = """const b64 = (v) => {
  const u = v instanceof ArrayBuffer ? new Uint8Array(v) : new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  let s = ""; for (let i = 0; i < u.length; i++) s += String.fromCharCode(u[i]);
  return btoa(s).replace(/\\+/g, "-").replace(/\\//g, "_").replace(/=+$/, "");
};
const post = (url, data) => fetch(url, { method: "POST", body: JSON.stringify(data) });
const challenge = () => crypto.getRandomValues(new Uint8Array(32));
"""

REGISTER = SCRIPT + """
setTimeout(async () => {
  try {
    document.title = "asking";
    const c = await navigator.credentials.create({ publicKey: {
      challenge: challenge(),
      rp: { name: "Bakery", id: location.hostname },
      user: { id: new TextEncoder().encode("crumb-handle"), name: "crumb@example.com", displayName: "Crumb" },
      pubKeyCredParams: [{ type: "public-key", alg: -7 }],
      authenticatorSelection: { authenticatorAttachment: "platform", residentKey: "required", userVerification: "required" },
      timeout: 30000, attestation: "none",
    }});
    const spki = b64(c.response.getPublicKey());
    await post("/registered", { id: b64(c.rawId), spki });
    document.title = "registered " + b64(c.rawId);
  } catch (e) { document.title = "register error " + e.name + " " + e.message; }
}, 500);
"""

LOGIN = SCRIPT + """
setTimeout(async () => {
  try {
    document.title = "asking";
    const a = await navigator.credentials.get({ publicKey: {
      challenge: challenge(), rpId: location.hostname, allowCredentials: [],
      userVerification: "required", timeout: 30000, mediation: "optional",
    }});
    const out = { sig: b64(a.response.signature), authData: b64(a.response.authenticatorData),
      client: b64(a.response.clientDataJSON), handle: b64(a.response.userHandle || new ArrayBuffer(0)), id: b64(a.rawId) };
    await post("/asserted", out);
    document.title = "asserted " + out.handle;
  } catch (e) { document.title = "login error " + e.name + " " + e.message; }
}, 500);
"""

EXTERNAL = LOGIN

seen = {}


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        script = (REGISTER if self.path == "/register"
                  else EXTERNAL if self.path == "/external"
                  else LOGIN if self.path == "/login" else None)
        page = f"<!doctype html><title>passkey</title><script>{script}</script>" if script else "<title>plain</title>plain"
        self.wfile.write(page.encode())

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        seen[self.path] = data
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


def wait(wanted, seconds=20):
    end = time.monotonic() + seconds
    last = ""
    while time.monotonic() < end:
        last = title()
        if all(w in last for w in wanted):
            return last
        time.sleep(0.1)
    return last


def verify(registration, assertion):
    from cryptography.hazmat.primitives.serialization import load_der_public_key
    der = base64.urlsafe_b64decode(registration["spki"] + "==")
    key = load_der_public_key(der)
    assert isinstance(key, ec.EllipticCurvePublicKey) and key.curve.name == "secp256r1"
    def dec(text):
        return base64.urlsafe_b64decode(text + "=" * ((4 - len(text) % 4) % 4))
    auth = dec(assertion["authData"])
    client = dec(assertion["client"])
    assert assertion["id"] == registration["id"]
    assert auth[32] & 0x01 and auth[32] & 0x04, auth[32]
    key.verify(dec(assertion["sig"]), auth + hashlib.sha256(client).digest(), ec.ECDSA(hashes.SHA256()))
    return True


def vault_ask(request):
    with socket.socket(socket.AF_UNIX) as s:
        s.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock")
        s.sendall(json.dumps(request).encode() + b"\n")
        return json.loads(s.makefile().readline())


def write(keys, text):
    for c in text:
        if c == "@":
            keys.tap("2", SHIFT)
        elif c == "-":
            keys.tap("-")
        elif c == ".":
            keys.tap(".")
        else:
            keys.type(c)


def main():
    home = os.environ["HOME"]
    port = vault_tools["free_port"]()
    server = f"http://localhost:{port}"
    os.mkdir(home + "/server")
    running.append(subprocess.Popen(
        [os.environ.get("VAULTWARDEN", "vaultwarden")], cwd=home,
        env={**os.environ, "DATA_FOLDER": home + "/server", "ROCKET_ADDRESS": "127.0.0.1",
             "ROCKET_PORT": str(port), "DOMAIN": server, "WEB_VAULT_ENABLED": "false"},
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    for _ in range(200):
        try:
            vault_tools["urllib"].request.urlopen(server + "/alive", timeout=1)
            break
        except OSError:
            time.sleep(0.05)
    site = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Site)
    threading.Thread(target=site.serve_forever, daemon=True).start()
    here = f"http://localhost:{site.server_port}"
    account = vault_tools["Account"](server)
    # The trailing slash and address are what a site's sign-up URL would be.
    account.add([
        account.login("Bakery", here, "crumb@example.com", "s3cret-loaf"),
    ])
    # A passkey as Bitwarden itself makes them (UUID credential ID), stored
    # in Vaultwarden, to use without having been made by breadweb.
    outside = ec.generate_private_key(ec.SECP256R1())
    outside_key = outside.private_bytes(
        serialization.Encoding.DER, serialization.PrivateFormat.PKCS8, serialization.NoEncryption())
    outside_id = "2c9f7c4e-6a3c-4b4e-9c2f-6d5c7b8a9e01"
    seal = lambda text: vault_tools["seal"](text, account.keys)
    url64 = lambda data: base64.urlsafe_b64encode(data).rstrip(b"=").decode()
    fido = {
        "credentialId": seal(outside_id),
        "keyType": seal("public-key"),
        "keyAlgorithm": seal("ECDSA"),
        "keyCurve": seal("P-256"),
        "keyValue": seal(url64(outside_key)),
        "rpId": seal("localhost"),
        "userHandle": seal(url64(b"outside-handle")),
        "userName": seal("outside@example.com"),
        "counter": seal("0"),
        "rpName": seal("Outside"),
        "userDisplayName": seal("Outside User"),
        "discoverable": seal("true"),
        "creationDate": "2026-01-01T00:00:00.000Z",
    }
    globals()["EXTERNAL"] = (
        "const EXTERNAL_ID = new Uint8Array([" + ",".join(str(b) for b in bytes.fromhex(outside_id.replace("-", ""))) + "]);\n"
        + LOGIN.replace("allowCredentials: []", "allowCredentials: [{ type: 'public-key', id: EXTERNAL_ID }]")
    )
    external = account.login("External", f"http://localhost:{site.server_port}/external", "outside@example.com", "unused")
    external["login"]["fido2Credentials"] = [fido]
    account.add([external])
    keys = Input()
    log = open(home + "/breadweb.log", "w")
    app = subprocess.Popen([f"{ROOT}/target/release/breadweb", "--password-store=basic", here + "/plain"], stderr=log)
    running.append(app)
    time.sleep(2)

    # Log in to the vault first.
    keys.tap("l", CTRL, SHIFT)
    time.sleep(0.8)
    keys.tap("tab", SHIFT)
    write(keys, server)
    keys.tap("tab")
    write(keys, vault_tools["EMAIL"])
    keys.tap("tab")
    write(keys, vault_tools["MASTER"])
    keys.tap("enter")
    time.sleep(2)
    shot("passkey-vault")
    keys.tap("esc")

    # Register a passkey.
    keys.tap("l", CTRL)
    time.sleep(0.3)
    keys.type(here + "/register")
    keys.tap("enter")
    page = wait(["asking"])
    check("a site asks for a passkey", "asking" in page, page)
    time.sleep(0.6)
    shot("passkey-confirm")
    keys.tap("enter")
    page = wait(["registered"], 15)
    shot("passkey-registered")
    check("Enter allows it to be made", "registered" in page, page)
    listed = vault_ask({"do": "passkey_list", "rp_id": "localhost"})
    names = sorted(p["name"] for p in listed.get("passkeys", []))
    check("the new passkey is in the vault", names == ["Bakery", "External"], names)
    registration = seen.get("/registered")
    check("the site got a real credential", bool(registration and registration.get("id")), registration)

    # Sign in with it.
    keys.tap("l", CTRL)
    time.sleep(0.3)
    keys.type(here + "/login")
    keys.tap("enter")
    wait(["asking"])
    time.sleep(0.8)
    shot("passkey-pick")
    keys.tap("enter")
    page = wait(["asserted"], 15)
    shot("passkey-asserted")
    check("Enter uses the passkey", "asserted" in page, page)
    assertion = seen.get("/asserted")
    ok = False
    try:
        ok = bool(assertion) and verify(registration, assertion)
    except Exception as error:
        print("verify failed:", error)
    check("the signature proves it is the saved key", ok, assertion)
    # A passkey made by Bitwarden and already in Vaultwarden.
    outside_url = f"http://localhost:{site.server_port}/external"
    keys.tap("l", CTRL)
    time.sleep(0.3)
    keys.type(outside_url)
    keys.tap("enter")
    wait(["asking"])
    time.sleep(0.8)
    shot("passkey-external")
    # Click the account after previous prompts closed. Enter can accept an
    # invisible default even when the picker has lost its list model.
    seen.pop("/asserted", None)
    keys.click(960, 620)
    page = wait(["asserted"], 15)
    check("a passkey already in Vaultwarden signs in", "asserted" in page, page)
    third = seen.get("/asserted")
    ok = False
    try:
        outside_id_raw = url64(bytes.fromhex(outside_id.replace("-", "")))
        outside_spki = url64(outside.public_key().public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo))
        ok = bool(third) and verify({"id": outside_id_raw, "spki": outside_spki}, third)
    except Exception as error:
        print("verify external failed:", error)
    check("its signature proves it is that stored key", ok, third)
    time.sleep(0.5)

    # After a restart the vault is locked, and asking should unlock it.
    smoke["stop"](app)
    app = subprocess.Popen([f"{ROOT}/target/release/breadweb", "--password-store=basic", here + "/login"], stderr=log)
    running.append(app)
    wait(["asking"], 20)
    time.sleep(1.0)
    shot("passkey-locked")
    write(keys, vault_tools["MASTER"])
    keys.tap("enter")
    time.sleep(1.5)
    shot("passkey-unlocked-pick")
    keys.tap("enter")
    page = wait(["asserted"], 15)
    check("after a restart it still signs in", "asserted" in page, page)
    second = seen.get("/asserted")
    seen["/asserted"] = None
    ok = False
    try:
        ok = bool(second) and verify(registration, second)
    except Exception as error:
        print("verify failed:", error)
    check("with the same saved key", ok, second)

    log.flush()
    check("nothing secret is in the log", not any(
        s in open(home + "/breadweb.log").read()
        for s in (vault_tools["MASTER"], "s3cret", "crumb-handle")))
    smoke["stop"](app)


running = []
try:
    main()
finally:
    vault_tools["stop_vault"]()
    for process in running:
        if process.poll() is None:
            process.kill()
    if failures or sys.exc_info()[0]:
        print(open(os.environ["HOME"] + "/breadweb.log").read()[-2000:] if len(running) > 1 else "breadweb did not start")
sys.exit(bool(failures))
