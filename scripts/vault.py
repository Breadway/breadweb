#!/usr/bin/env python3
"""Tests breadweb-vault against a real Vaultwarden, with a made-up account.

Run it with: VAULTWARDEN=/path/to/vaultwarden scripts/vault.py
It has its own home folder and server, and never touches the user's vault.
"""

import base64
import hashlib
import hmac
import json
import os
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

from cryptography.hazmat.primitives import padding, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.hazmat.primitives.ciphers import Cipher, algorithms, modes

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EMAIL, MASTER = "crumb@example.com", "correct horse battery staple"
ROUNDS = 600000
b64 = lambda data: base64.b64encode(data).decode()


def seal(data, keys):
    """The way Bitwarden encrypts: AES, then a signature over it."""
    data = data.encode() if isinstance(data, str) else data
    iv = os.urandom(16)
    pad = padding.PKCS7(128).padder()
    aes = Cipher(algorithms.AES(keys[:32]), modes.CBC(iv)).encryptor()
    sealed = aes.update(pad.update(data) + pad.finalize()) + aes.finalize()
    sign = hmac.new(keys[32:], iv + sealed, hashlib.sha256).digest()
    return f"2.{b64(iv)}|{b64(sealed)}|{b64(sign)}"


class Account:
    """What a Bitwarden client does to make an account and fill it."""

    def __init__(self, url):
        self.url = url
        master = hashlib.pbkdf2_hmac("sha256", MASTER.encode(), EMAIL.encode(), ROUNDS)
        self.hash = b64(hashlib.pbkdf2_hmac("sha256", master, MASTER.encode(), 1))
        expand = lambda what: hmac.new(master, what + b"\x01", hashlib.sha256).digest()
        self.keys = os.urandom(64)
        pair = rsa.generate_private_key(public_exponent=65537, key_size=2048)
        private = pair.private_bytes(
            serialization.Encoding.DER,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        public = pair.public_key().public_bytes(
            serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo
        )
        step = "/identity/accounts/register/"
        proof = self.send(
            step + "send-verification-email", {"email": EMAIL, "name": "Crumb"}
        )
        self.send(
            step + "finish",
            {
                "email": EMAIL,
                "emailVerificationToken": proof,
                "masterPasswordHash": self.hash,
                "key": seal(self.keys, expand(b"enc") + expand(b"mac")),
                "keys": {
                    "publicKey": b64(public),
                    "encryptedPrivateKey": seal(private, self.keys),
                },
                "kdf": 0,
                "kdfIterations": ROUNDS,
            },
        )
        form = {
            "grant_type": "password",
            "username": EMAIL,
            "password": self.hash,
            "scope": "api offline_access",
            "client_id": "cli",
            "deviceType": 8,
            "deviceIdentifier": str(uuid.uuid4()),
            "deviceName": "test",
        }
        self.token = self.send(
            "/identity/connect/token", urllib.parse.urlencode(form).encode()
        )["access_token"]

    def get(self, path):
        return self.send(path, None, "GET")

    def send(self, path, body, method="POST"):
        form = isinstance(body, bytes)
        request = urllib.request.Request(
            self.url + path,
            body if form or body is None else json.dumps(body).encode(),
            method=method,
        )
        request.add_header("Accept", "application/json")
        request.add_header("Bitwarden-Client-Name", "cli")
        request.add_header("Bitwarden-Client-Version", "2026.10.0")
        request.add_header(
            "Content-Type",
            "application/x-www-form-urlencoded" if form else "application/json",
        )
        if hasattr(self, "token"):
            request.add_header("Authorization", "Bearer " + self.token)
        try:
            text = urllib.request.urlopen(request, timeout=20).read()
        except urllib.error.HTTPError as error:
            sys.exit(f"{path}: {error.code} {error.read()[:400]}")
        return json.loads(text) if text else {}

    def user_id(self):
        claims = self.token.split(".")[1]
        claims += "=" * (-len(claims) % 4)
        return json.loads(base64.urlsafe_b64decode(claims))["sub"]

    def login(self, name, uri, user, password, code=None, match=None, guarded=False):
        own = lambda text: seal(text, self.keys)
        return {
            "type": 1,
            "encryptedFor": self.user_id(),
            "name": own(name),
            "notes": None,
            "favorite": False,
            "reprompt": int(guarded),
            "login": {
                "uris": [{"uri": own(uri), "match": match}],
                "username": own(user),
                "password": own(password),
                "totp": code and own(code),
            },
        }

    def add(self, logins):
        self.send(
            "/api/ciphers/import",
            {"ciphers": logins, "folders": [], "folderRelationships": []},
        )


failures = []


def check(what, ok, detail=""):
    print(
        ("ok    " if ok else "FAIL  ") + what + (f": {detail}" if detail != "" else ""),
        flush=True,
    )
    if not ok:
        failures.append(what)


class Vault:
    def __init__(self, **env):
        path = os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock"
        self.log = open(HOME + "/vault.log", "a")
        self.process = subprocess.Popen(
            [ROOT + "/target/release/breadweb-vault"],
            env={**os.environ, **env},
            stderr=self.log,
        )
        self.path = path
        for _ in range(100):
            try:
                self.sock = socket.socket(socket.AF_UNIX)
                self.sock.connect(path)
                break
            except OSError:
                time.sleep(0.05)
        self.file = self.sock.makefile()

    def ask(self, do, **more):
        self.sock.sendall(json.dumps({"do": do, **more}).encode() + b"\n")
        return json.loads(self.file.readline())

    def stop(self):
        self.process.terminate()
        self.process.wait(5)


def stop_vault():
    """Stops the vault of this test, and not one that the user has open."""
    with socket.socket(socket.AF_UNIX) as s:
        try:
            s.connect(os.environ["XDG_RUNTIME_DIR"] + "/breadweb/vault.sock")
        except OSError:
            return
        who = s.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
    os.kill(struct.unpack("3i", who)[0], signal.SIGTERM)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main():
    port = free_port()
    url = f"http://localhost:{port}"
    os.mkdir(HOME + "/server")
    server = subprocess.Popen(
        [os.environ.get("VAULTWARDEN", "vaultwarden")],
        env={
            **os.environ,
            "DATA_FOLDER": HOME + "/server",
            "ROCKET_ADDRESS": "127.0.0.1",
            "ROCKET_PORT": str(port),
            "DOMAIN": url,
            "WEB_VAULT_ENABLED": "false",
            "SIGNUPS_ALLOWED": "true",
            "LOGIN_RATELIMIT_MAX_BURST": "1000",
        },
        cwd=HOME,
        stdout=open(HOME + "/server.log", "w"),
        stderr=subprocess.STDOUT,
    )
    started.append(server)
    for _ in range(200):
        try:
            urllib.request.urlopen(url + "/alive", timeout=1)
            break
        except OSError:
            time.sleep(0.05)
    account = Account(url)
    account.add(
        [
            account.login(
                "Bakery",
                "https://accounts.bakery.com",
                "baker",
                "s3cret-loaf",
                "JBSWY3DPEHPK3PXP",
            ),
            account.login(
                "Guarded", "https://bank.com", "rich", "s3cret-gold", guarded=True
            ),
            account.login(
                "Strict", "https://a.strict.com", "one", "s3cret-one", match=1
            ),
        ]
    )

    own = lambda text: seal(text, account.keys)
    item = lambda kind, name, **more: {
        "type": kind, "encryptedFor": account.user_id(), "name": own(name), "notes": None, "favorite": False, "reprompt": 0, **more
    }
    card = {
        "cardholderName": own("C Rumb"), "brand": own("Visa"), "number": own("4111 1111 1111 1234"),
        "expMonth": own("4"), "expYear": own("2030"), "code": own("987"),
    }
    person = {"firstName": own("Crumb"), "lastName": own("Loaf"), "email": own("crumb@loaf.com"), "ssn": own("s3cret-ssn")}
    account.send(
        "/api/ciphers/import",
        {
            "ciphers": [
                item(3, "Bread card", card=card),
                item(4, "Me", identity=person),
                item(
                    2, "Recipe", secureNote={"type": 0}, notes=own("flour\nwater"),
                    fields=[
                        {"type": 0, "name": own("Oven"), "value": own("hot")},
                        {"type": 1, "name": own("Trick"), "value": own("s3cret-salt")},
                    ],
                ),
            ],
            "folders": [{"name": own("Kitchen")}],
            "folderRelationships": [{"key": 2, "value": 0}],
        },
    )

    os.mkdir(os.environ["XDG_RUNTIME_DIR"] + "/bread")
    breadd = socket.socket(socket.AF_UNIX)
    breadd.bind(os.environ["XDG_RUNTIME_DIR"] + "/bread/breadd.sock")
    breadd.listen()
    breadd.settimeout(10)

    vault = Vault()
    check("it starts without an account", vault.ask("status")["state"] == "new")
    check("a list needs an open vault", "error" in vault.ask("list"))
    wrong = vault.ask("login", server=url, email=EMAIL, password="wrong")
    check("a wrong password is refused", "error" in wrong, wrong)
    answer = vault.ask("login", server=url, email=EMAIL, password=MASTER)
    check("logging in", answer == {}, answer)
    status = vault.ask("status")
    check("it is open", status["state"] == "open" and status["email"] == EMAIL, status)

    got = vault.ask("list", page="https://www.bakery.com/in")
    names = [l["name"] for l in got["logins"]]
    check(
        "the page's login comes first",
        names[0] == "Bakery" and got["here"] == 1,
        (names, got["here"]),
    )
    check("a list has no passwords in it", "s3cret" not in json.dumps(got))
    ids = {l["name"]: l["id"] for l in got["logins"]}

    filled = vault.ask("fill", id=ids["Bakery"], page="https://www.bakery.com/in")
    code = filled.pop("code", "")
    check("filling", filled == {"user": "baker", "password": "s3cret-loaf"}, filled)
    check("with its one-time code", len(code) == 6 and code.isdigit(), code)
    for page in (
        "https://bakery.com.evil.net/",
        "https://evil.net/bakery.com",
        "http://www.bakery.com/",
        "file:///bakery.com",
        "https://bakery.org/",
    ):
        refused = vault.ask("fill", id=ids["Bakery"], page=page)
        check(f"not on {page}", "password" not in refused, refused.get("error"))
    check(
        "a strict login fits only its host",
        "password"
        not in vault.ask("fill", id=ids["Strict"], page="https://b.strict.com")
        and "password"
        in vault.ask("fill", id=ids["Strict"], page="https://a.strict.com"),
    )
    bank = dict(id=ids["Guarded"], page="https://bank.com")
    check(
        "a guarded login needs the master password",
        vault.ask("fill", **bank) == {"error": "guarded"},
    )
    check(
        "and not a wrong one",
        "password" not in vault.ask("fill", **bank, password="wrong"),
    )
    check(
        "but opens with it",
        vault.ask("fill", **bank, password=MASTER).get("password") == "s3cret-gold",
    )
    check(
        "copying a guarded one needs it too",
        "text" not in vault.ask("copy", id=ids["Guarded"], part="password"),
    )
    kinds = {l["name"]: (l["kind"], l["user"], l["folder"]) for l in got["logins"]}
    check(
        "cards, identities and notes are listed",
        kinds["Bread card"] == ("card", "Visa, ends in 1234", "")
        and kinds["Me"] == ("identity", "Crumb Loaf", "")
        and kinds["Recipe"] == ("note", "", "Kitchen"),
        kinds,
    )
    seen = vault.ask("view", id=ids["Bread card"])["parts"]
    check(
        "a card is shown without its secrets",
        {p["id"]: p["value"] for p in seen}
        == {"holder": "C Rumb", "number": None, "brand": "Visa", "month": "4", "year": "2030", "cvv": None},
        seen,
    )
    check(
        "which can be copied one at a time",
        vault.ask("copy", id=ids["Bread card"], part="cvv") == {"text": "987"},
    )
    seen = {p["label"]: p for p in vault.ask("view", id=ids["Recipe"])["parts"]}
    check(
        "a note has its text and fields",
        seen["Notes"]["value"] == "flour\nwater" and seen["Oven"]["value"] == "hot" and seen["Trick"]["value"] is None,
        seen,
    )
    check(
        "hidden fields can be copied",
        vault.ask("copy", id=ids["Recipe"], part=seen["Trick"]["id"]) == {"text": "s3cret-salt"},
    )
    check(
        "a guarded item is not shown or deleted without the master password",
        vault.ask("view", id=ids["Guarded"]) == {"error": "guarded"}
        and vault.ask("delete", id=ids["Guarded"]) == {"error": "guarded"},
    )
    check("a card is not filled", "password" not in vault.ask("fill", id=ids["Bread card"], page="https://bakery.com"))
    made = vault.ask("save_item", kind="card", name="New card", parts={"number": "5555 4444", "holder": "Me"})
    check("adding a card", made == {}, made)
    find = lambda name: next(l for l in vault.ask("list")["logins"] if l["name"] == name)
    new = find("New card")
    vault.ask("save_item", id=new["id"], kind="card", name="Better card", parts={"holder": "", "notes": "a\nb"})
    seen = {p["id"]: p["value"] for p in vault.ask("view", id=new["id"])["parts"]}
    check(
        "changing it leaves the rest",
        seen == {"number": None, "notes": "a\nb"} and vault.ask("copy", id=new["id"], part="number")["text"] == "5555 4444",
        seen,
    )
    vault.ask("save_item", id=ids["Recipe"], kind="note", name="Recipe", parts={"notes": "rye"})
    seen = {p["label"]: p["value"] for p in vault.ask("view", id=ids["Recipe"])["parts"]}
    check("a note keeps its fields and folder", seen["Notes"] == "rye" and seen["Oven"] == "hot" and find("Recipe")["folder"] == "Kitchen", seen)
    check(
        "an item cannot become another kind",
        "error" in vault.ask("save_item", id=ids["Recipe"], kind="card", name="x", parts={})
        and "error" in vault.ask("save_item", id=ids["Guarded"], kind="card", name="x", parts={}),
    )
    whole = vault.ask("fill_item", id=new["id"], page="https://shop.com/")
    check("a card can be filled", whole == {"kind": "card", "parts": {"number": "5555 4444"}}, whole)
    check("but not over an insecure connection", "parts" not in vault.ask("fill_item", id=new["id"], page="http://shop.com/"))
    check("and a login is never filled that way", "parts" not in vault.ask("fill_item", id=ids["Bakery"], page="https://shop.com/"))
    vault.ask("delete", id=new["id"])
    check("deleting", vault.ask("delete", id=ids["Me"]) == {})
    left = [l["name"] for l in vault.ask("list")["logins"]]
    trash = [c for c in account.get("/api/sync?excludeDomains=true")["ciphers"] if c.get("deletedDate")]
    check("puts it in the trash", "Me" not in left and ids["Me"] in [c["id"] for c in trash], left)
    gone = {i["name"]: i for i in vault.ask("trash")["items"]}
    check("the trash is listed", set(gone) == {"Me", "Better card"} and gone["Me"]["kind"] == "identity", gone)
    check("only what is in the trash can be deleted for good", "error" in vault.ask("purge", id=ids["Bakery"]))
    check("restoring", vault.ask("restore", id=ids["Me"]) == {})
    left = [l["name"] for l in vault.ask("list")["logins"]]
    gone = [i["name"] for i in vault.ask("trash")["items"]]
    check("brings it back", "Me" in left and gone == ["Better card"], (left, gone))
    check("what was restored cannot be deleted for good", "error" in vault.ask("purge", id=ids["Me"]))
    check("deleting for good", vault.ask("purge", id=new["id"]) == {} and vault.ask("trash") == {"items": []})
    vault.ask("delete", id=ids["Guarded"], password=MASTER)
    check("a guarded one needs the master password", vault.ask("purge", id=ids["Guarded"]) == {"error": "guarded"})
    vault.ask("restore", id=ids["Guarded"])
    vault.ask("favourite", id=ids["Recipe"], on=True)
    vault.ask("sync")
    first = vault.ask("list")["logins"][0]
    check("a favourite comes first, and keeps its folder", first["name"] == "Recipe" and first["favourite"] and first["folder"] == "Kitchen", first)
    vault.ask("favourite", id=ids["Recipe"], on=False)
    check("and can be let go", not any(l["favourite"] for l in vault.ask("list")["logins"]))
    words = vault.ask("generate", style="words", length=4)["text"]
    pin = vault.ask("generate", style="pin", length=8)["text"]
    check("passwords come in other styles", words.count("-") >= 3 and len(pin) == 8 and pin.isdigit(), (words, pin))
    code = vault.ask("copy", id=ids["Bakery"], part="code").get("text", "")
    check("a one-time code", len(code) == 6 and code.isdigit(), code)

    vault.ask("lock")
    check("locking", vault.ask("status")["state"] == "locked")
    check(
        "nothing can be read when locked",
        all(
            "error" in vault.ask(*a, **k)
            for a, k in (
                (("list",), {}),
                (("fill",), dict(id=ids["Bakery"], page="https://bakery.com")),
                (("copy",), dict(id=ids["Bakery"], part="password")),
            )
        ),
    )
    check(
        "a wrong password does not unlock it",
        "error" in vault.ask("unlock", password="wrong"),
    )
    check("the right one does", vault.ask("unlock", password=MASTER) == {})

    check("a short PIN is refused", "error" in vault.ask("set_pin", pin="123"))
    check("setting a PIN", vault.ask("set_pin", pin="4711") == {} and vault.ask("status")["pin"])
    vault.ask("lock")
    check("a PIN cannot be set while locked", "error" in vault.ask("set_pin", pin="0000"))
    wrong = vault.ask("unlock_pin", pin="4712")
    check("a wrong PIN is refused", "4 tries left" in wrong.get("error", ""), wrong)
    check("the right one opens it", vault.ask("unlock_pin", pin="4711") == {})
    check("with what is in it", vault.ask("copy", id=ids["Bakery"], part="password") == {"text": "s3cret-loaf"})
    check("a guarded login takes no PIN", "password" not in vault.ask("fill", **bank, password="4711"))
    vault.ask("lock")
    tries = [vault.ask("unlock_pin", pin="0000")["error"] for _ in range(5)]
    check("five wrong tries take the PIN away", "too often" in tries[-1] and not vault.ask("status")["pin"], tries)
    check("even the right one is refused then", "error" in vault.ask("unlock_pin", pin="4711"))
    check("and the master password still works", vault.ask("unlock", password=MASTER) == {})
    vault.ask("set_pin", pin="4711")
    vault.ask("set_pin")
    check("a PIN can be taken away", not vault.ask("status")["pin"])
    vault.ask("set_pin", pin="4711")

    events = breadd.accept()[0]
    asked = json.loads(events.makefile().readline())
    check(
        "it follows the screen lock",
        asked["method"] == "events.subscribe"
        and asked["params"] == {"filter": "bread.lock.locked"},
        asked,
    )
    events.sendall(b'{"id":"breadweb-vault","result":{"subscribed":true}}\n')
    time.sleep(0.2)
    check("and stays open until then", vault.ask("status")["state"] == "open")
    events.sendall(b'{"event":"bread.lock.locked","timestamp":1,"data":{}}\n')
    time.sleep(0.2)
    check("it locks with the screen", vault.ask("status")["state"] == "locked")
    vault.ask("unlock", password=MASTER)

    account.add(
        [
            account.login(
                f"Site {i}", f"https://site{i}.com", f"user{i}", f"s3cret-{i}"
            )
            for i in range(1000)
        ]
    )
    check("syncing", vault.ask("sync") == {})
    started_at = time.perf_counter()
    got = vault.ask("list", page="https://site500.com")
    took = (time.perf_counter() - started_at) * 1000
    check(
        "it finds one of a thousand",
        got["logins"][0]["name"] == "Site 500" and len(got["logins"]) == 1006,
        (got["logins"][0]["name"], len(got["logins"])),
    )
    check("listing a thousand takes under 16 ms", took < 16, f"{took:.1f} ms")
    started_at = time.perf_counter()
    vault.ask("fill", id=got["logins"][0]["id"], page="https://site500.com")
    check("filling takes under 16 ms", (time.perf_counter() - started_at) * 1000 < 16)

    made = vault.ask("generate")["text"]
    check("making a password", len(made) == 20 and made != vault.ask("generate")["text"])
    new = dict(name="Mill", user="miller", secret="s3cret-new", page="https://mill.com/join?a=b")
    check("saving a new login", vault.ask("save", **new) == {})
    got = vault.ask("list", page="https://mill.com")
    mill = got["logins"][0]
    check("it is there at once", got["here"] == 1 and mill["site"] == "https://mill.com", mill)
    filled = vault.ask("fill", id=mill["id"], page="https://mill.com")
    check("and can be filled", filled == {"user": "miller", "password": "s3cret-new", "code": ""}, filled)

    def url64(data):
        return base64.urlsafe_b64encode(data).rstrip(b"=").decode()

    made = dict(
        credential_id=url64(bytes(range(1, 17))),
        private_key=url64(bytes(range(32))),
        user_handle=url64(b"baker-handle"),
    )
    passkey = dict(
        id=ids["Bakery"],
        name="Bakery",
        page="https://accounts.bakery.com/login",
        rp_id="bakery.com",
        rp_name="Bakery",
        user_name="baker@bakery.com",
        user_display_name="Baker",
        user_handle=made["user_handle"],
        credential_id=made["credential_id"],
        private_key=made["private_key"],
        sign_count=0,
        discoverable=True,
    )
    check("saving a passkey on a login", vault.ask("passkey_save", **passkey) == {})
    listed = vault.ask("passkey_list", rp_id="bakery.com")
    found = listed["passkeys"]
    check(
        "it is listed for its site",
        len(found) == 1
        and found[0]["name"] == "Bakery"
        and found[0]["credential_id"] == made["credential_id"]
        and found[0]["discoverable"],
        found,
    )
    check("and not for another", vault.ask("passkey_list", rp_id="example.com")["passkeys"] == [])
    secret = vault.ask("passkey_get", id=ids["Bakery"], index=found[0]["index"])
    check(
        "its secret is only given on use",
        secret["private_key"] == made["private_key"]
        and secret["user_handle"] == made["user_handle"]
        and secret["rp_id"] == "bakery.com",
        secret,
    )
    raw = account.get(f"/api/ciphers/{ids['Bakery']}")
    creds = raw["login"]["fido2Credentials"]
    check("on the server the passkey is encrypted", len(creds) == 1 and "private" not in str(creds), list(creds[0])[:3])
    made2 = dict(
        id=None,
        name="Example",
        page="https://passkey.example/signup",
        rp_id="passkey.example",
        rp_name="Example",
        user_name="someone@example.com",
        user_display_name="Some One",
        user_handle=url64(b"handle-two"),
        credential_id=url64(bytes(range(17, 33))),
        private_key=url64(bytes(range(32, 64))),
        sign_count=0,
        discoverable=False,
    )
    check("a new login can be just a passkey", vault.ask("passkey_save", **made2) == {})
    found = vault.ask("passkey_list", rp_id="passkey.example")["passkeys"]
    check("which is listed too", len(found) == 1 and found[0]["user_name"] == "someone@example.com", found)
    change = dict(id=ids["Bakery"], name="Bakery", user="baker", secret=None)
    vault.ask("save", **change)
    after = vault.ask("passkey_list", rp_id="bakery.com")["passkeys"]
    check("changing the login keeps the passkey", len(after) == 1, after)

    # What rbw does not know about has to stay.
    seen = account.get(f"/api/ciphers/{ids['Guarded']}")
    passkey = {n: seal("x", account.keys) for n in (
        "credentialId", "keyType", "keyAlgorithm", "keyCurve", "keyValue", "rpId", "counter", "discoverable")}
    seen["login"]["fido2Credentials"] = [{**passkey, "creationDate": "2026-01-01T00:00:00.000Z"}]
    keep = ("type", "name", "notes", "favorite", "reprompt", "login")
    account.send(f"/api/ciphers/{ids['Guarded']}", {**{n: seen[n] for n in keep}, "encryptedFor": account.user_id()}, "PUT")
    change = dict(id=ids["Guarded"], name="Guarded", user="richer", secret="s3cret-more")
    check("changing a guarded login needs the master password",
          vault.ask("save", **change) == {"error": "guarded"})
    check("and works with it", vault.ask("save", **change, password=MASTER) == {})
    now = account.get(f"/api/ciphers/{ids['Guarded']}")
    check("a change keeps the passkey and the guard",
          now["login"]["fido2Credentials"][0]["keyValue"] == passkey["keyValue"] and now["reprompt"] == 1)
    check("and the old password", len(now["passwordHistory"]) == 1)
    filled = vault.ask("fill", **bank, password=MASTER)
    check("the new one is filled", filled == {"user": "richer", "password": "s3cret-more", "code": ""}, filled)

    pid = vault.process.pid
    vault.stop()
    server.send_signal(signal.SIGKILL)
    server.wait()
    vault = Vault(BREADWEB_VAULT_MINUTES="0.05")
    check("it is locked after a restart", vault.ask("status")["state"] == "locked")
    check("and a PIN does not outlive the program", not vault.ask("status")["pin"])
    started_at = time.perf_counter()
    check("it opens without the server", vault.ask("unlock", password=MASTER) == {})
    print(
        f"      unlocking a thousand took {(time.perf_counter() - started_at) * 1000:.0f} ms"
    )
    check(
        "a second one does not start",
        subprocess.run(
            [ROOT + "/target/release/breadweb-vault"],
            stderr=subprocess.DEVNULL,
            timeout=10,
        ).returncode
        != 0,
    )
    time.sleep(5)
    check("it locks when it is not used", vault.ask("status")["state"] == "locked")

    found, loose = [], []
    for folder, _, files in os.walk(HOME):
        if folder.startswith(HOME + "/server"):
            continue
        for name in files:
            path = os.path.join(folder, name)
            if not os.path.isfile(path):
                continue
            data = open(path, "rb").read()
            if any(
                s in data for s in (b"s3cret", MASTER.encode(), b"Bakery", b"JBSWY3DP")
            ):
                found.append(path)
            if name.endswith(".json") and os.stat(path).st_mode & 0o077:
                loose.append(path)
    check("nothing readable is on disk or in the log", not found, found)
    check("and only the user can open the files", not loose, loose)
    try:
        open(f"/proc/{vault.process.pid}/mem", "rb").close()
        readable = True
    except OSError:
        readable = False
    check("other programs cannot read its memory", not readable)
    check(
        "logging out forgets it all",
        vault.ask("logout") == {} and vault.ask("status")["state"] == "new",
    )
    vault.stop()


started = []
HOME = tempfile.mkdtemp(prefix="bwv.", dir="/tmp")
os.mkdir(HOME + "/run", 0o700)
for name in (
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "RBW_PROFILE",
):
    os.environ.pop(name, None)
os.environ.update(HOME=HOME, XDG_RUNTIME_DIR=HOME + "/run")
try:
    main()
finally:
    stop_vault()
    for process in started:
        process.kill()
    if failures or sys.exc_info()[0]:
        for name in ("vault.log", "server.log"):
            if os.path.exists(f"{HOME}/{name}"):
                print(name, open(f"{HOME}/{name}").read()[-1500:])
    shutil.rmtree(HOME, ignore_errors=True)
sys.exit(bool(failures))
