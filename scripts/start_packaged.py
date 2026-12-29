"""Start a packaged XAFSView, go from loading a spectrum to a fit, and save a
picture of every step.

usage: start_packaged.py EXE PICTURES_DIR
"""
import base64
import json
import os
import subprocess
import sys
import time
import urllib.request

EXE, PICTURES = map(os.path.abspath, sys.argv[1:3])
DATA = os.path.join(os.path.dirname(__file__), "../crates/feffit/tests/data")
PORT = 8787
STEPS = ["Folders", "Data", "Normalize", "Background", "FT", "Atoms", "Feff", "Paths", "Fit", "Result", "Report"]
DESKTOP = """
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$all = [System.Windows.Forms.SystemInformation]::VirtualScreen
$picture = New-Object System.Drawing.Bitmap $all.Width, $all.Height
[System.Drawing.Graphics]::FromImage($picture).CopyFromScreen($all.Location, [System.Drawing.Point]::Empty, $all.Size)
$picture.Save($env:PICTURE)
"""


class Client:
    session = None
    sent = 0

    def post(self, body):
        headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream"}
        if self.session:
            headers["Mcp-Session-Id"] = self.session
        request = urllib.request.Request(f"http://127.0.0.1:{PORT}/mcp", json.dumps(body).encode(), headers)
        with urllib.request.urlopen(request, timeout=300) as reply:
            self.session = reply.headers.get("mcp-session-id") or self.session
            for line in reply.read().decode().splitlines():
                line = line.removeprefix("data:").strip()
                if line.startswith("{"):
                    return json.loads(line)

    def ask(self, method, **params):
        self.sent += 1
        return self.post({"jsonrpc": "2.0", "id": self.sent, "method": method, "params": params})

    def tool(self, name, **arguments):
        reply = self.ask("tools/call", name=name, arguments=arguments)
        result = reply.get("result")
        if result is None or result.get("isError"):
            sys.exit(f"{name} {arguments}: {reply}")
        print(name, [part["text"][:200] for part in result["content"] if part["type"] == "text"], flush=True)
        return result["content"]


sys.stdout.reconfigure(encoding="utf-8")
env = dict(os.environ)
if sys.platform == "win32":
    # Only what every Windows has, so that a library left out of the package is missed.
    env["PATH"] = os.path.join(env["SYSTEMROOT"], "System32")
os.makedirs(PICTURES, exist_ok=True)
app = subprocess.Popen([EXE, "--mcp", str(PORT)], env=env)
try:
    client = Client()
    for attempt in range(120):
        if app.poll() is not None:
            sys.exit(f"the program ended with {app.returncode:#x}")
        try:
            client.ask(
                "initialize",
                protocolVersion="2025-03-26",
                capabilities={},
                clientInfo={"name": "start_packaged", "version": "1"},
            )
            break
        except OSError:
            time.sleep(0.5)
    else:
        sys.exit("the program does not answer")
    client.post({"jsonrpc": "2.0", "method": "notifications/initialized"})

    client.tool("load_data", path=os.path.abspath(f"{DATA}/cu.xmu"))
    client.tool("run_autobk")
    for n in (1, 2, 3):
        client.tool("add_path", path=os.path.abspath(f"{DATA}/feff000{n}.dat"))
    client.tool("run_fit", mode="fit")
    for n, step in enumerate(STEPS, 1):
        client.tool("set_tab", tab=step)
        time.sleep(0.5)
        picture = next(part for part in client.tool("screenshot") if part["type"] == "image")
        with open(f"{PICTURES}/{n:02}-{step}.png", "wb") as file:
            file.write(base64.b64decode(picture["data"]))
    if sys.platform == "win32":
        shot = dict(os.environ, PICTURE=os.path.join(PICTURES, "desktop.png"))
        subprocess.run(["powershell", "-NoProfile", "-Command", DESKTOP], env=shot, check=True)
    if app.poll() is not None:
        sys.exit(f"the program ended with {app.returncode:#x}")
finally:
    app.kill()
