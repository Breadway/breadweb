#!/usr/bin/env python3
"""Run with scripts/hidden.sh python3 scripts/test-wakeup.py [binary]."""

import os
import sys

args = sys.argv[1:]
del sys.argv[1:]
source = open(os.path.join(os.path.dirname(__file__), "smoke.py")).read()
exec(source.split('os.environ["BREADWEB_STATS"]')[0])

# No periodic stats timer: it could mask a missing event loop wakeup.
os.environ.pop("BREADWEB_STATS", None)
os.environ["BREADWEB_ADBLOCK_OFFLINE"] = "1"
LOG = open(os.environ["HOME"] + "/breadweb.log", "w")
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
server.seen = []
port = server.server_port
threading.Thread(target=server.serve_forever, daemon=True).start()
pointer = Input()
app = subprocess.Popen(
    [
        *(args or [f"{ROOT}/target/release/breadweb"]),
        "--password-store=basic",
        f"http://localhost:{port}/width",
    ],
    stderr=LOG,
)
try:
    expect("initial HTTP and JavaScript", r"^width \d+", 10)
    visit("fedcm")
    expect("no native account dialog in windowless CEF", "^secure true fedcm undefined")
    for path in ("field", "width"):
        time.sleep(3)
        visit(path)
        expect("new tab after idle", "^" + path)
finally:
    stop(app)
    server.shutdown()
sys.exit(bool(failures))
