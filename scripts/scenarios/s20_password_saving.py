"""Saved logins: a persistent Camoufox profile offers to save a login and fills it next time.

camoufox.cfg switches Firefox's password manager off; Owl turns it back on
in a persistent profile's user.js (PASSWORD_PREFS in camoufox_manager.rs).
This runs the Camoufox build the app downloaded directly, headless, in a
throwaway profile, so no app is needed and no window opens: once with the
build's own prefs (no offer expected) and once with Owl's.
"""
import glob
import http.server
import json
import os
import re
import shutil
import socket
import subprocess
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
results = []


def check(name, ok, detail=""):
    results.append(ok)
    print(("PASS " if ok else "FAIL ") + name + ("" if ok else f"  [{detail}]"))


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def camoufox_binary():
    support = os.path.expanduser("~/Library/Application Support")
    found = sorted(glob.glob(f"{support}/Antidetect*/binaries/camoufox/*/Camoufox.app/Contents/MacOS/camoufox"),
                   key=os.path.getmtime)
    if not found:
        raise SystemExit("no Camoufox build: launch a Camoufox profile in Owl once")
    return found[-1]


def owl_password_prefs():
    source = open(os.path.join(ROOT, "src-tauri/src/camoufox_manager.rs"), encoding="utf-8").read()
    block = re.search(r"const PASSWORD_PREFS[^=]*=\s*\[(.*?)\];", source, re.S).group(1)
    return re.findall(r'\("([^"]+)",\s*"([^"]+)"\)', block)


PAGE = b"""<!doctype html><title>Sign in</title>
<form method="post" action="/done"><input id="user" name="user" autocomplete="username">
<input id="pass" name="pass" type="password" autocomplete="current-password">
<button>Sign in</button></form>"""


class Site(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(PAGE)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        self.wfile.write(b"<!doctype html><p>Signed in</p>")

    def log_message(self, *args):
        pass


def run(binary, profile, url, mode):
    port = free_port()
    browser = subprocess.Popen(
        [binary, "-profile", profile, "--headless", "-no-remote",
         f"--remote-debugging-port={port}", "--remote-allow-system-access", "about:blank"],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        env={**os.environ, "MOZ_REMOTE_ALLOW_SYSTEM_ACCESS": "1"})
    try:
        out = subprocess.run(["node", "password-saving.mjs", f"ws://127.0.0.1:{port}/session", url, mode],
                             cwd=HERE, capture_output=True, text=True, timeout=90)
        try:
            return json.loads(out.stdout.strip().splitlines()[-1])
        except (ValueError, IndexError):
            return {"error": out.stdout + out.stderr}
    finally:
        browser.terminate()
        try:
            browser.wait(15)
        except subprocess.TimeoutExpired:
            browser.kill()


site_port = free_port()
server = http.server.ThreadingHTTPServer(("127.0.0.1", site_port), Site)
threading.Thread(target=server.serve_forever, daemon=True).start()
url = f"http://127.0.0.1:{site_port}/login"
binary = camoufox_binary()
prefs = owl_password_prefs()
check("Owl turns the password manager on", ("signon.rememberSignons", "true") in prefs, str(prefs))

stock = tempfile.mkdtemp(prefix="owl-s20-stock-")
owl = tempfile.mkdtemp(prefix="owl-s20-owl-")
try:
    found = run(binary, stock, url, "save")
    check("the build alone offers nothing", found.get("offered") is False, str(found))

    with open(os.path.join(owl, "user.js"), "w") as f:
        for key, value in prefs:
            f.write(f'user_pref("{key}", {value});\n')
    found = run(binary, owl, url, "save")
    check("entering a login offers to save it", found.get("offered") is True, str(found))
    check("the login is saved", {"origin": f"http://127.0.0.1:{site_port}", "user": "owl.tester",
                                 "pass": "S3cret-pass"} in found.get("logins", []), str(found))
    # Firefox 159 keeps logins in logins.db (logins.json before), sealed with key4.db.
    stores = [f for f in ("logins.db", "logins.json") if os.path.exists(os.path.join(owl, f))]
    check("the profile keeps it on disk", stores and os.path.exists(os.path.join(owl, "key4.db")),
          str(os.listdir(owl)))

    filled = run(binary, owl, url, "fill")
    check("after a restart the form is filled", filled == {"user": "owl.tester", "pass": "S3cret-pass"},
          str(filled))
finally:
    server.shutdown()
    shutil.rmtree(stock, ignore_errors=True)
    shutil.rmtree(owl, ignore_errors=True)

print(f"\n{sum(results)}/{len(results)} passed")
raise SystemExit(0 if all(results) else 1)
