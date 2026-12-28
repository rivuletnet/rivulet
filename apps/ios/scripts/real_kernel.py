"""What RealKernelTests need around the app: a provider, slow and endless answers, the two nodes
of its configuration, and a kernel on the app's own files, in the place of the VPN that the
Simulator does not have. Loopback only: the kernel is held to it, as Tailscale would tell its
control server about this Mac."""
import http.server, json, os, pathlib, shutil, signal, socketserver, subprocess, sys, threading, time, urllib.request

kernel, simulator, work = sys.argv[1], sys.argv[2], pathlib.Path(sys.argv[3])
WEB, SLOW, NODES, PROXY = 17880, 17881, {"Relay": 17997, "Backup": 17998}, 17891
LOOPBACK = '(version 1)(allow default)(deny network-outbound (remote ip "*:*"))(allow network-outbound (remote ip "localhost:*"))'
# The command line of the headscale that serves this address, if there is one.
CONTROL, headscale = "http://127.0.0.1:18080", os.environ.get("HEADSCALE", "").split()
used = {name: 0 for name in NODES}
running = None

PROFILE = """# name: 示例机场
proxies:
  - {name: Relay, type: http, server: 127.0.0.1, port: 17997}
  - {name: Backup, type: http, server: 127.0.0.1, port: 17998}
proxy-groups:
  - {name: Proxy, type: select, proxies: [Relay, Backup]}
rules:
  - DOMAIN,through.example,Proxy
  - MATCH,DIRECT
"""
MORE = """proxies:
  - {name: More 1, type: http, server: 127.0.0.1, port: 17997}
  - {name: More 2, type: http, server: 127.0.0.1, port: 17998}
"""


def files():
    """The app's directory for its kernel, as SharedPaths has it without an App Group."""
    out = subprocess.run(["xcrun", "simctl", "get_app_container", simulator, "dev.rivulet.ios", "data"], capture_output=True, text=True)
    # The first test comes before the app is installed.
    return pathlib.Path(out.stdout.strip()) / "Library/Application Support/Rivulet" if out.returncode == 0 else None


def rivulet(*args, **more):
    root = files()
    return [kernel, "--config-dir", root / "config", "--state-dir", root / "state", "--cache-dir", root / "Library/Caches/rivulet",
            "--runtime-dir", work / "phone", *args]


def start():
    """Starts it once the app has made a configuration, as the VPN would."""
    global running
    config = files() / "config/config.jsonc"
    for _ in range(200):
        if config.exists() or list(config.parent.glob("**/*.jsonc")):
            break
        time.sleep(0.1)
    device = files() / "state/device.jsonc"
    if not device.exists():
        device.parent.mkdir(parents=True, exist_ok=True)
        device.write_text(json.dumps({"proxy": {"name": "mixed-in", "port": PROXY}}))
    (work / "phone").mkdir(exist_ok=True)
    running = subprocess.Popen(["/usr/bin/sandbox-exec", "-p", LOOPBACK, *rivulet("run", "--config", config)], stdout=open(work / "phone.log", "ab"), stderr=subprocess.STDOUT)


def stop():
    global running
    if running:
        running.terminate()
        running.wait(20)
    running = None


def tailscale():
    out = subprocess.run(rivulet("tailscale", "status", "--json", "--show-secrets"), capture_output=True, text=True)
    return json.loads(out.stdout or "[]")


def control():
    """Has the Tailscale endpoints that are not logged in ask the headscale here."""
    patch = [{"op": "upsert", "section": "endpoints", "name": e["name"], "value": {"name": e["name"], "type": "tailscale", "control_url": CONTROL}}
             for e in tailscale() if e["state"] != "running"]
    out = subprocess.run(rivulet("config", "edit", "--inline", json.dumps(patch)), capture_output=True, text=True)
    return out.stdout + out.stderr


def log_in():
    """What the user does on the login page."""
    for e in tailscale():
        if e.get("login_url"):
            asked = e["login_url"].rsplit("/", 1)[1]
            out = subprocess.run([*headscale, "auth", "register", "--user", "test", "--auth-id", asked], capture_output=True, text=True)
            return out.stdout + out.stderr
    return "nothing waits for a login"


def visit(url):
    out = subprocess.run(["/usr/bin/curl", "-s", "-m", "20", "--noproxy", "", "-x", f"http://127.0.0.1:{PROXY}", url], capture_output=True, text=True)
    return out.stdout


class Web(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, text):
        body = text.encode()
        expire = int(time.time()) + 90 * 86400
        self.send_response(200)
        self.send_header("Subscription-Userinfo", f"upload=1073741824; download=5368709120; total=107374182400; expire={expire}")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path
        if path == "/held":
            self.send_response(200)
            self.end_headers()
            while True:
                self.wfile.write(b"held\n")
                self.wfile.flush()
                time.sleep(1)
        elif path == "/more":
            self.answer(MORE)
        elif path == "/second.yaml":
            self.answer(PROFILE.replace("示例机场", "备用机场"))
        elif path == "/phone/start":
            threading.Thread(target=start).start()
            self.answer("")
        elif path == "/phone/stop":
            stop()
            self.answer("")
        elif path == "/phone/forget":
            stop()
            if root := files():
                shutil.rmtree(root, ignore_errors=True)
            self.answer("")
        elif path == "/phone/slow":
            threading.Thread(target=visit, args=(f"https://127.0.0.1:{SLOW}/",)).start()
            self.answer("")
        elif path == "/phone/tailscale":
            self.answer(",".join(f"{e['name']} {e['state']}" for e in tailscale()))
        elif path == "/phone/control":
            self.answer(control())
        elif path == "/phone/log-in":
            self.answer(log_in())
        elif path == "/phone/overlays":
            out = subprocess.run(rivulet("overlays", "list", "--json"), capture_output=True, text=True)
            self.answer(str(len(json.loads(out.stdout))))
        elif path == "/phone/through":
            before = dict(used)
            visit("http://through.example/")
            self.answer(",".join(n for n in used if used[n] > before[n]))
        else:
            self.answer(PROFILE)


class Slow(socketserver.BaseRequestHandler):
    """A site that takes long over a TLS handshake: of other connections the kernel does not say
    where the time went."""

    def handle(self):
        self.request.recv(65536)
        time.sleep(3)
        self.request.sendall(bytes([21, 3, 3, 0, 2, 2, 40]))


def node(name):
    class Node(http.server.BaseHTTPRequestHandler):
        """An HTTP proxy that answers for every site itself, and counts."""

        def log_message(self, *_):
            pass

        def do_CONNECT(self):
            used[name] += 1
            self.send_response(200)
            self.end_headers()
            self.connection.recv(65536)
            self.connection.sendall(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            self.close_connection = True

    return Node


# The kernel ends with this, also when the script around it stops both.
signal.signal(signal.SIGTERM, lambda *_: sys.exit())
for name, port in NODES.items():
    threading.Thread(target=http.server.ThreadingHTTPServer(("127.0.0.1", port), node(name)).serve_forever, daemon=True).start()
threading.Thread(target=socketserver.ThreadingTCPServer(("127.0.0.1", SLOW), Slow).serve_forever, daemon=True).start()
try:
    http.server.ThreadingHTTPServer(("127.0.0.1", WEB), Web).serve_forever()
finally:
    stop()
