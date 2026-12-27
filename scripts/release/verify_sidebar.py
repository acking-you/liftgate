"""Smoke-test a packaged sidebar through the actual CLI with a loopback-only fixture."""

import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time


def windows_size(pid):
    import ctypes as c
    from ctypes import wintypes as w

    user = c.WinDLL("user32", use_last_error=True)
    user.SetThreadDpiAwarenessContext(c.c_void_p(-4))  # per-monitor v2
    rect = w.RECT()
    found = []

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def visit(hwnd, _):
        owner = w.DWORD()
        user.GetWindowThreadProcessId(w.HWND(hwnd), c.byref(owner))
        if owner.value == pid and user.IsWindowVisible(w.HWND(hwnd)):
            name = c.create_unicode_buffer(100)
            user.GetClassNameW(w.HWND(hwnd), name, len(name))
            if name.value == "LiftgateSidebarWindow":
                found.append(w.HWND(hwnd))
        return True

    user.EnumWindows(visit, 0)
    if not found:
        return None
    hwnd, = found
    style = user.GetWindowLongW(hwnd, -20)
    if style & 0x88 != 0x88:  # WS_EX_TOOLWINDOW | WS_EX_TOPMOST
        raise RuntimeError("Expected a topmost tool window")
    user.GetWindowRect(hwnd, c.byref(rect))
    scale = user.GetDpiForWindow(hwnd) / 96
    return (rect.right - rect.left) / scale, (rect.bottom - rect.top) / scale


def macos_size(pid):
    source = """
import CoreGraphics
let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String:Any]] ?? []
for row in rows where row[kCGWindowOwnerPID as String] as? Int == PID {
  if let b = row[kCGWindowBounds as String] as? [String:Double], let w = b["Width"], w > 150, let h = b["Height"] {
    print(w,h)
  }
}
"""
    sizes = subprocess.check_output(
        ["xcrun", "swift", "-e", source.replace("== PID", f"== {pid}")], text=True, timeout=60
    )
    return max((tuple(map(float, row.split())) for row in sizes.splitlines()), default=None)


def check_window(child, expanded):
    if sys.platform == "linux":
        return  # the test X server has no window manager
    size = windows_size if sys.platform == "win32" else macos_size
    deadline = time.monotonic() + 25
    while child.poll() is None:
        bounds = size(child.pid)
        if bounds and (bounds[1] > 240) == expanded and bounds[1] >= 35:
            print(f"Sidebar pid={child.pid}, expanded={expanded}, size={bounds}", flush=True)
            return
        if time.monotonic() > deadline:
            raise RuntimeError(f"Unexpected window bounds {bounds}, expanded={expanded}")
        time.sleep(0.15)
    raise RuntimeError(f"Sidebar exited early with {child.returncode}")


def verify(archive, cli, tag=None):
    tag = tag or "sidebar-v0.1.0"
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    read = threading.Event()

    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path == "/api/telemetry/snapshot":
                self.send_error(401)
                read.set()
                return
            if self.path.endswith(archive.name):
                self.send_response(200)
                self.send_header("Content-Length", str(archive.stat().st_size))
                self.end_headers()
                with archive.open("rb") as stream:
                    shutil.copyfileobj(stream, self.wfile)
                return
            if self.path.endswith("/SHA256SUMS"):
                body = f"{digest}  {archive.name}\n".encode()
            elif self.path.startswith("/repos/acking-you/liftgate/releases"):
                release = {"tag_name": tag, "assets": [
                    {"name": name, "browser_download_url": f"http://{address}/{name}"}
                    for name in ("SHA256SUMS", archive.name)
                ]}
                body = json.dumps(release if "/tags/" in self.path else [release]).encode()
            else:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    with tempfile.TemporaryDirectory() as root, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        address = f"127.0.0.1:{server.server_port}"
        threading.Thread(target=server.serve_forever, daemon=True).start()
        state = Path(root) / "Sidebar 测试"
        env = {k: v for k, v in os.environ.items()
               if not k.upper().startswith(("LIFTGATE_", "AGY_", "GITHUB_", "GH_"))}
        env.update(LIFTGATE_HOME=str(state), LIFTGATE_SIDEBAR_RELEASE_BASE_URL=f"http://{address}",
                   HOME=root, USERPROFILE=root, NO_PROXY="127.0.0.1", no_proxy="127.0.0.1")

        def lg(*args):
            return json.loads(subprocess.check_output([cli, *args, "--json"], env=env, timeout=90))

        try:
            lg("install", "sidebar", "--check", "--version", tag)
            report = lg("install", "sidebar", "--version", tag)
            status = lg("sidebar", "status")
            if report["sha256"] != digest or not status["installed"] or status["manifest"]["tag"] != tag:
                raise RuntimeError("Installed release differs from the archive")
            exe = Path(status["manifest"]["executable_path"])
            if sys.platform == "darwin":
                subprocess.run(["codesign", "--verify", "--deep", "--strict", exe.parents[2]], check=True)

            args = ["--listen", address, "--lang", "en"]
            with subprocess.Popen([exe, "--state-dir", state, *args], env=env) as child:
                try:
                    if not read.wait(25):
                        raise RuntimeError(f"No authenticated gateway check, exit={child.poll()}")
                    check_window(child, False)
                    subprocess.run([cli, "sidebar", "--foreground", "--expanded", *args],
                                   check=True, timeout=25, env=env)
                    check_window(child, True)
                    if child.poll() is not None:
                        raise RuntimeError("Original sidebar did not survive reactivation")
                finally:
                    child.terminate()
                    child.wait(timeout=10)
            lg("uninstall", "sidebar")
            if exe.exists() or lg("sidebar", "status")["installed"]:
                raise RuntimeError("Uninstall left a launchable bundle")
        finally:
            server.shutdown()
    print("Verified install, gateway request, window reuse and uninstall")
