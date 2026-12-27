#!/usr/bin/env python3
"""A person signs in, the agent carries on. Standard library only; run from the repository root.

It starts a small shop on your own machine, a headless browser with a throwaway profile, and periscope.
Then it plays the agent over MCP. You play the person in the web UI. Ctrl+C ends everything.

Needs: cargo build -p periscope, (cd ui && npm ci && npm run build), and CHROMIUM_BIN set to a Chromium or Chrome.
"""
import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SERVER = ROOT / "target/debug/periscope"
UI = ROOT / "ui/dist/periscope/browser"

LOGIN = """<!doctype html><title>Sign in</title><h1>Sign in</h1>
<form method=post action=/login>
<p><label>Email <input name=email type=email required></label></p>
<p><label>Password <input name=password type=password required></label></p>
<p><button>Sign in</button></p></form>"""
ORDERS = """<!doctype html><title>Your orders</title><h1>Your orders</h1>
<ul><li>Order 1041: two notebooks, shipped</li><li>Order 1042: one desk lamp, packing</li></ul>"""
ACCOUNT = "<!doctype html><title>Account</title><h1>You are signed in</h1>"


class Shop(BaseHTTPRequestHandler):
    def page(self, body, status=200, **headers):
        self.send_response(status)
        self.send_header("Content-Type", "text/html")
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        self.wfile.write(body.encode())

    def do_GET(self):
        signed_in = "session=ok" in self.headers.get("Cookie", "")
        if self.path in ("/account", "/orders") and not signed_in:
            return self.page("", 303, Location="/login")
        pages = {"/login": LOGIN, "/account": ACCOUNT, "/orders": ORDERS}
        self.page(pages.get(self.path, "not found"), 200 if self.path in pages else 404)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        self.page("", 303, Location="/account", Set_Cookie="session=ok; HttpOnly; Path=/")

    def log_message(self, *args):
        pass


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Agent:
    """The few MCP messages an agent sends."""

    def __init__(self, base, token):
        self.url, self.token, self.mcp_session, self.id = base + "/mcp", token, None, 0
        self.send("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                 "clientInfo": {"name": "demo", "version": "0"}})
        self.send("notifications/initialized", None, reply=False)

    def send(self, method, params, reply=True):
        message = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        if reply:
            self.id += 1
            message["id"] = self.id
        headers = {"Authorization": "Bearer " + self.token, "X-Periscope-Agent": "demo-agent",
                   "Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if self.mcp_session:
            headers["Mcp-Session-Id"] = self.mcp_session
        request = urllib.request.Request(self.url, json.dumps(message).encode(), headers)
        with urllib.request.urlopen(request) as response:
            self.mcp_session = response.headers.get("Mcp-Session-Id", self.mcp_session)
            if not reply:
                return None
            for line in response:
                if line.startswith(b"data: {"):
                    data = json.loads(line[6:])
                    if data.get("id") == self.id:
                        return data
        raise RuntimeError("no answer to " + method)

    def call(self, tool, **arguments):
        data = self.send("tools/call", {"name": tool, "arguments": arguments})
        if "error" in data:
            return data["error"]["message"]
        return "\n".join(c["text"] for c in data["result"]["content"] if c["type"] == "text")


def ref(snapshot, role, name):
    """The ref (such as e3) of one element in a snapshot."""
    for line in snapshot.splitlines():
        words = line.strip().lstrip("-+~ ")
        if words.startswith(role) and f'"{name}"' in words and "[" in words:
            return words.split("[", 1)[1].split("]", 1)[0].removeprefix("ref=")
    raise RuntimeError(f"no {role} {name!r} in:\n{snapshot}")


def show(step, text):
    lines = [l for l in text.splitlines() if l and not l.startswith("tokens:")]
    print(f"\n> {step}\n" + "\n".join("  " + l for l in lines), flush=True)


def main():
    chromium = os.environ.get("CHROMIUM_BIN")
    if not chromium:
        sys.exit("set CHROMIUM_BIN to a Chromium or Chrome")
    if not SERVER.exists() or not (UI / "index.html").exists():
        sys.exit("build first: cargo build -p periscope && (cd ui && npm ci && npm run build)")

    scratch = Path(tempfile.mkdtemp(prefix="periscope-demo-"))
    children = []
    try:
        shop = ThreadingHTTPServer(("127.0.0.1", 0), Shop)
        threading.Thread(target=shop.serve_forever, daemon=True).start()
        site = f"127.0.0.1:{shop.server_port}"

        profile = scratch / "browser"
        children.append(subprocess.Popen(
            # --no-sandbox so it also starts in containers; the demo only visits the shop above.
            [chromium, "--headless=new", "--no-sandbox", "--disable-gpu", "--disable-dev-shm-usage",
             "--no-first-run", "--remote-debugging-port=0", f"--user-data-dir={profile}", "about:blank"],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
        port_file = profile / "DevToolsActivePort"
        wait_until(lambda: port_file.exists() and len(port_file.read_text().split()) == 2)
        port, path = port_file.read_text().split()

        listen = f"127.0.0.1:{os.environ.get('DEMO_PORT') or free_port()}"
        owner, act = secrets.token_hex(24), secrets.token_hex(24)
        env = dict(os.environ, PERISCOPE_LISTEN=listen, PERISCOPE_DATA_DIR=str(scratch / "data"),
                   PERISCOPE_WWWROOT=str(UI), PERISCOPE_OWNER_TOKEN=owner, PERISCOPE_ACT_TOKEN=act,
                   PERISCOPE_ENGINE_CHROMIUM=f"ws://127.0.0.1:{port}{path}",
                   PERISCOPE_EGRESS_PORT=str(free_port()),
                   # The shop is on your own machine and speaks http. Both are refused without these two.
                   PERISCOPE_ALLOW_PRIVATE_HOSTS=site, PERISCOPE_ALLOW_HTTP="1",
                   RUST_LOG=os.environ.get("RUST_LOG", "error"))
        children.append(subprocess.Popen([SERVER], env=env))
        base = "http://" + listen
        wait_until(lambda: urllib.request.urlopen(base + "/healthz").status == 200)

        agent = Agent(base, act)
        opened = agent.call("session_open", purpose="list my orders", engine="chromium", policy="act")
        session = opened.split("session: ", 1)[1].split()[0]

        show("navigate /login", agent.call("navigate", session=session, url=f"http://{site}/login"))
        page = agent.call("snapshot", session=session, full=True)
        show("type the password",
             agent.call("type", session=session, ref=ref(page, "textbox", "Password"), text="guess"))

        print(f"\nYour turn. Open {base}/ and sign in with the owner token\n  {owner}\n"
              "Open the session that needs you, click into the page, type any email and password,\n"
              "press Sign in, then press Hand back to the agent.", flush=True)
        show("handoff (returns when you hand back)",
             agent.call("handoff", session=session, reason="type your password to sign in"))

        show("navigate /orders", agent.call("navigate", session=session, url=f"http://{site}/orders"))
        agent.call("session_close", session=session)
    finally:
        for child in reversed(children):
            child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
        shutil.rmtree(scratch, ignore_errors=True)


def wait_until(ready, seconds=60):
    deadline = time.monotonic() + seconds
    while True:
        try:
            if ready():
                return
        except OSError:
            pass
        if time.monotonic() > deadline:
            raise TimeoutError("a part of the demo did not start")
        time.sleep(0.1)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        pass
