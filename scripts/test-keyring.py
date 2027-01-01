#!/usr/bin/env python3
"""Saved logins survive a keyring that is missing or slow, and breadweb
refuses to open a keyring-protected profile when the key is unavailable.

Run it with: scripts/hidden.sh scripts/test-keyring.py
"""

import os, sys, time, json, sqlite3, subprocess, threading, http.server, hashlib, shutil

HERE = os.path.dirname(os.path.abspath(__file__))
source = open(f"{HERE}/smoke.py").read().split('\nos.environ["BREADWEB_STATS"]')[0]
scope = {"__file__": f"{HERE}/smoke.py", "__name__": "smoke"}
exec(compile(source, "smoke.py", "exec"), scope)
title, check, expect, failures = (
    scope[n] for n in ("title", "check", "expect", "failures")
)
BIN = os.environ.get("BREADWEB_BIN", f"{HERE}/../target/release/breadweb")
run = os.environ["XDG_RUNTIME_DIR"]


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        known = "bread=1" in (self.headers.get("Cookie") or "")
        if self.path == "/set":
            self.send_response(200)
            self.send_header("Set-Cookie", "bread=1; Max-Age=3600; Path=/")
            body = b"<title>login /set</title>"
        else:
            self.send_response(200)
            body = f"<title>{'known' if known else 'stranger'} {self.path}</title>".encode()
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
threading.Thread(target=site.serve_forever, daemon=True).start()
here = f"http://127.0.0.1:{site.server_port}"

# A throwaway session bus with no service directories, so no keyring can be
# started behind our back by D-Bus activation.
bus_socket = f"{run}/keyguard-bus"
bus_conf = f"{run}/keyguard-bus.conf"
open(
    bus_conf, "w"
).write(f"""<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={bus_socket}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
""")
bus = subprocess.Popen(
    ["dbus-daemon", "--config-file", bus_conf, "--nofork"],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
for _ in range(100):
    if os.path.exists(bus_socket):
        break
    time.sleep(0.05)
os.environ["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus_socket}"


def name_owned():
    try:
        out = subprocess.run(
            [
                "gdbus",
                "call",
                "--session",
                "--dest",
                "org.freedesktop.DBus",
                "--object-path",
                "/org/freedesktop/DBus",
                "--method",
                "org.freedesktop.DBus.NameHasOwner",
                "org.freedesktop.secrets",
            ],
            capture_output=True,
            text=True,
            timeout=2,
            env=os.environ.copy(),
        )
        return "true" in out.stdout
    except Exception:
        return False


keyring_ctl = f"{run}/keyring"
os.makedirs(keyring_ctl, mode=0o700, exist_ok=True)
keyring = None
keyring_password = b"throwaway-keyring-password"


def start_keyring(unlock=True, delay=0):
    global keyring
    if delay:
        time.sleep(delay)
    args = [
        "gnome-keyring-daemon",
        "--components=secrets",
        "--foreground",
        "-C",
        keyring_ctl,
    ]
    if unlock:
        args.insert(1, "--unlock")
    keyring = subprocess.Popen(
        args,
        stdin=subprocess.PIPE if unlock else subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        env=os.environ.copy(),
    )
    if unlock:
        keyring.stdin.write(keyring_password)
        keyring.stdin.close()
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if name_owned():
            return keyring
        time.sleep(0.05)
    raise RuntimeError("keyring did not start")


def stop_keyring():
    global keyring
    if keyring and keyring.poll() is None:
        keyring.terminate()
        try:
            keyring.wait(5)
        except subprocess.TimeoutExpired:
            keyring.kill()
            keyring.wait()
    keyring = None
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline and name_owned():
        time.sleep(0.05)


def profile_path(name=None):
    return (
        os.environ["BREADWEB_PROFILE"]
        if name is None
        else f"{os.environ['HOME']}/{name}"
    )


def launch(profile, url, extra=(), env=None):
    e = os.environ.copy()
    e["BREADWEB_PROFILE"] = profile
    e["BREADWEB_ADBLOCK_OFFLINE"] = "1"
    if env:
        e.update(env)
    log = open(f"{run}/breadweb-{time.monotonic_ns()}.log", "w+")
    app = subprocess.Popen(
        [BIN, *extra, url], env=e, stdout=subprocess.DEVNULL, stderr=log
    )
    return app, log


def close_window(app, log):
    subprocess.run(["swaymsg", '[title=".*"] kill'], stdout=subprocess.DEVNULL)
    try:
        rc = app.wait(10)
    except subprocess.TimeoutExpired:
        app.terminate()
        app.wait()
        rc = -1
    log.seek(0)
    text = log.read()
    log.close()
    return rc, text


def wait_title(pattern, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end and not __import__("re").search(pattern, title()):
        time.sleep(0.05)
    return title()


def wait_exit(app, log, seconds=15):
    try:
        rc = app.wait(seconds)
    except subprocess.TimeoutExpired:
        app.terminate()
        app.wait()
        rc = -2
    log.seek(0)
    text = log.read()
    log.close()
    return rc, text


def cookies(profile):
    db = f"{profile}/Default/Cookies"
    if not os.path.exists(db):
        return []
    con = sqlite3.connect("file:" + db + "?mode=ro", uri=True)
    rows = con.execute(
        "SELECT host_key, name, hex(encrypted_value) FROM cookies"
    ).fetchall()
    con.close()
    return rows


def v11(profile):
    return [r for r in cookies(profile) if r[2] and r[2].lower().startswith("763131")]


def v10(profile):
    return [r for r in cookies(profile) if r[2] and r[2].lower().startswith("763130")]


def tree_hash(path):
    h = hashlib.sha256()
    if not os.path.exists(path):
        return "missing"
    for root, dirs, files in os.walk(path):
        dirs.sort()
        for name in sorted(files):
            full = os.path.join(root, name)
            rel = os.path.relpath(full, path)
            h.update(rel.encode())
            with open(full, "rb") as f:
                h.update(f.read())
    return h.hexdigest()


def replace_keys(items):
    import secretstorage

    conn = secretstorage.dbus_init()
    coll = secretstorage.get_default_collection(conn)
    if coll.is_locked():
        coll.unlock()
    for item in list(coll.get_all_items()):
        if (
            item.get_attributes().get("xdg:schema")
            == "chrome_libsecret_os_crypt_password_v2"
        ):
            item.delete()
    for label, application, secret in items:
        coll.create_item(
            label=label,
            attributes={
                "application": application,
                "xdg:schema": "chrome_libsecret_os_crypt_password_v2",
            },
            secret=secret,
            replace=True,
        )
    conn.close()


def replace_key(secret):
    replace_keys([("Chromium Safe Storage", "chromium", secret)])


def chromium_key_secret():
    import secretstorage

    conn = secretstorage.dbus_init()
    coll = secretstorage.get_default_collection(conn)
    if coll.is_locked():
        coll.unlock()
    secrets = [
        item.get_secret()
        for item in coll.get_all_items()
        if item.get_attributes().get("xdg:schema")
        == "chrome_libsecret_os_crypt_password_v2"
    ]
    conn.close()
    check("exactly one Chromium key is stored", len(secrets) == 1, len(secrets))
    return secrets[0]


def main():
    # A new profile needs no keyring.
    fresh = profile_path("new-profile")
    app, log = launch(fresh, here + "/check")
    expect("a new profile opens without a keyring", r"^stranger /check", 15)
    rc, _ = close_window(app, log)
    check("a new profile closes normally", rc == 0, rc)

    # A profile that only ever used the fallback key opens without a keyring.
    fallback = profile_path("fallback-profile")
    app, log = launch(fallback, here + "/set", ["--password-store=basic"])
    expect("the fallback key saves a cookie", r"^login /set", 15)
    close_window(app, log)
    check(
        "the fallback cookie is v10",
        len(v10(fallback)) == 1 and not v11(fallback),
        cookies(fallback),
    )
    app, log = launch(fallback, here + "/check")
    expect("a fallback-only profile opens without a keyring", r"^known /check", 15)
    close_window(app, log)

    # Corrupt profile databases must fail closed, not be opened unchecked.
    for label, rel in (
        ("Cookies", "Default/Cookies"),
        ("Login Data", "Default/Login Data"),
    ):
        broken = profile_path("corrupt-" + label.replace(" ", "-").lower())
        os.makedirs(os.path.dirname(os.path.join(broken, rel)), exist_ok=True)
        with open(os.path.join(broken, rel), "wb") as f:
            f.write(b"this is not a sqlite database " * 40)
        before = tree_hash(broken)
        app, log = launch(broken, here + "/check")
        rc, text = wait_exit(app, log, 10)
        check(f"a corrupt {label} database is refused", rc not in (0, -2), rc)
        check(
            f"the corrupt {label} refusal is clear",
            "left unchanged" in text and "Could not safely check" in text,
            text[-500:],
        )
        check(
            f"no window opened for corrupt {label}", "breadweb" not in title(), title()
        )
        check(f"the corrupt {label} profile is unchanged", tree_hash(broken) == before)

    # The main profile is written with a real keyring key.
    profile = profile_path()
    start_keyring()
    app, log = launch(profile, here + "/set")
    expect("a keyring saves a cookie", r"^login /set", 15)
    rc, _ = close_window(app, log)
    check("the keyring cookie is v11", len(v11(profile)) == 1, cookies(profile))
    saved = len(v11(profile))
    real_key_secret = chromium_key_secret()

    # Without a keyring service, breadweb refuses before CEF opens the
    # profile, says why, and leaves every file unchanged.
    stop_keyring()
    before = tree_hash(profile)
    app, log = launch(profile, here + "/check")
    rc, text = wait_exit(app, log, 15)
    check("opening without a keyring service is refused", rc not in (0, -2), rc)
    check(
        "the refusal says the profile was left unchanged",
        "left unchanged" in text and "keyring" in text,
        text[-500:],
    )
    check("no window opened", "breadweb" not in title(), title())
    check("the profile is unchanged", tree_hash(profile) == before)
    check(
        "the v11 cookies are still there", len(v11(profile)) == saved, cookies(profile)
    )

    # Starting the keyring slowly must not lock the user out, and the saved
    # cookie still works once the keyring is ready.
    starter = threading.Thread(target=start_keyring, kwargs={"delay": 2.5}, daemon=True)
    starter.start()
    app, log = launch(profile, here + "/check")
    expect("a slow keyring still opens the profile", r"^known /check", 20)
    starter.join(5)
    # With breadweb already running, a second launch hands off to it instead
    # of refusing, even if the keyring service is gone by then.
    stop_keyring()
    second, second_log = launch(profile, here + "/check?handoff=1")
    rc2, text2 = wait_exit(second, second_log, 10)
    check("a second launch hands off to the running one", rc2 == 0, (rc2, text2[-200:]))
    expect(
        "the running window answers the hand-off with the saved login",
        r"^known /check\?handoff=1",
        10,
    )
    rc, _ = close_window(app, log)
    check("the slow start closes normally", rc == 0, rc)
    check("the cookie is still v11", len(v11(profile)) == saved, cookies(profile))
    stop_keyring()

    # A key that exists but differs must also refuse and leave the profile
    # alone.
    start_keyring()
    replace_key(b"another-made-up-key-here=")
    before = tree_hash(profile)
    app, log = launch(profile, here + "/check")
    rc, text = wait_exit(app, log, 15)
    check("a different keyring key is refused", rc not in (0, -2), rc)
    check(
        "the mismatch says with a different key",
        "different keyring" in text or "does not hold the key" in text,
        text[-500:],
    )
    check("the profile is unchanged after a key mismatch", tree_hash(profile) == before)
    check(
        "the v11 cookies survive a key mismatch",
        len(v11(profile)) == saved,
        cookies(profile),
    )
    stop_keyring()

    # Another app's Chromium keyring item can come before the profile's own
    # key; the guard must keep looking instead of refusing on the first one.
    start_keyring()
    replace_keys(
        [
            ("Teams Safe Storage", "teams-for-linux", b"another-made-up-key-here="),
            ("Chromium Safe Storage", "chromium", real_key_secret),
        ]
    )
    app, log = launch(profile, here + "/check")
    expect(
        "a decoy Chromium key item before the real key does not lock us out",
        r"^known /check",
        15,
    )
    rc, _ = close_window(app, log)
    check("the decoy key run closes normally", rc == 0, rc)
    stop_keyring()

    # A locked keyring must not open the profile or change its files.
    start_keyring(unlock=False)
    before = tree_hash(profile)
    app, log = launch(profile, here + "/check")
    rc, text = wait_exit(app, log, 30)
    check("a locked keyring is refused", rc not in (0, -2), rc)
    check(
        "the locked refusal is plain",
        "keyring" in text and "left unchanged" in text,
        text[-500:],
    )
    check(
        "the profile is unchanged after a locked keyring", tree_hash(profile) == before
    )
    check(
        "the v11 cookies survive a locked keyring",
        len(v11(profile)) == saved,
        cookies(profile),
    )


try:
    main()
finally:
    try:
        stop_keyring()
    except Exception:
        pass
    try:
        bus.terminate()
        bus.wait(5)
    except Exception:
        pass
    try:
        site.shutdown()
    except Exception:
        pass
sys.exit(bool(failures))
