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


def windows_frame(pid):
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

    class MonitorInfo(c.Structure):
        _fields_ = [("size", w.DWORD), ("monitor", w.RECT), ("work", w.RECT), ("flags", w.DWORD)]

    user.MonitorFromWindow.restype = w.HANDLE
    info = MonitorInfo(c.sizeof(MonitorInfo))
    monitor = user.MonitorFromWindow(hwnd, 2)  # MONITOR_DEFAULTTONEAREST
    if not user.GetMonitorInfoW(w.HANDLE(monitor), c.byref(info)) or not user.GetWindowRect(hwnd, c.byref(rect)):
        raise c.WinError(c.get_last_error())
    scale = user.GetDpiForWindow(hwnd) / 96
    # Report logical dimensions, then insets from each edge of the work area.
    return tuple(n / scale for n in (
        rect.right - rect.left, rect.bottom - rect.top,
        rect.left - info.work.left, rect.top - info.work.top,
        info.work.right - rect.right, info.work.bottom - rect.bottom,
    ))


def macos_frame(pid):
    source = """
import AppKit
let screens = NSScreen.screens
let top = screens.first?.frame.maxY ?? 0
let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], 0) as? [[String:Any]] ?? []
for row in rows where row[kCGWindowOwnerPID as String] as? Int == PID {
  if let b = row[kCGWindowBounds as String] as? [String:Double], let w = b["Width"], w > 150, let h = b["Height"],
     let x = b["X"], let y = b["Y"] {
    let frame = NSRect(x: x, y: top-y-h, width: w, height: h)
    if let work = screens.first(where: { $0.frame.contains(NSPoint(x:frame.midX, y:frame.midY)) })?.visibleFrame {
      print(w, h, frame.minX-work.minX, work.maxY-frame.maxY, work.maxX-frame.maxX, frame.minY-work.minY)
    }
  }
}
"""
    sizes = subprocess.check_output(
        ["xcrun", "swift", "-e", source.replace("== PID", f"== {pid}")], text=True, timeout=60
    )
    return max((tuple(map(float, row.split())) for row in sizes.splitlines()), default=None)


def check_window(child, expanded, edge):
    if sys.platform == "linux":
        return  # the test X server has no window manager
    frame = windows_frame if sys.platform == "win32" else macos_frame
    deadline = time.monotonic() + 25
    while child.poll() is None:
        bounds = frame(child.pid)
        if bounds:
            width, height, left, top, right, bottom = bounds
            inside = min(left, top, right, bottom) >= -1
            docked = (abs(left-right) <= 3 and abs(top-6) <= 2 if edge == "top"
                      else abs(right-16) <= 2 and abs(bottom-14) <= 2)
            sized = (width >= 320 and height >= 240) if expanded else (205 <= width <= 225 and 32 <= height <= 40)
            if inside and docked and sized:
                print(f"Sidebar pid={child.pid}, expanded={expanded}, edge={edge}, frame={bounds}", flush=True)
                return
        if time.monotonic() > deadline:
            raise RuntimeError(f"Unexpected window bounds {bounds}, expanded={expanded}, edge={edge}")
        time.sleep(0.15)
    raise RuntimeError(f"Sidebar exited early with {child.returncode}")


def verify(archive, cli, tag=None):
    tag = tag or "sidebar-v0.1.0"
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    read = threading.Event()
    release_read = threading.Event()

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
                release_read.set()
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

    # Keep the installed Mac app out of the system temporary directory.
    parent = archive.parent if sys.platform == "darwin" else None
    with tempfile.TemporaryDirectory(dir=parent) as root, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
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
            check = lg("install", "sidebar", "--check", "--version", tag)
            if check["installed"] or not check["update_available"] or lg("sidebar", "status")["installed"]:
                raise RuntimeError("Checking a release must not install it")
            report = lg("install", "sidebar", "--version", tag)
            status = lg("sidebar", "status")
            if report["sha256"] != digest or not status["installed"] or status["manifest"]["tag"] != tag:
                raise RuntimeError("Installed release differs from the archive")
            exe = Path(status["manifest"]["executable_path"])
            if sys.platform == "darwin":
                subprocess.run(["codesign", "--verify", "--deep", "--strict", exe.parents[2]], check=True)

            # Other desktop apps can take focus while we measure the window.
            prefs = state / "sidebar" / "prefs.json"
            prefs.parent.mkdir(parents=True, exist_ok=True)
            prefs.write_text(json.dumps({"auto_collapse_on_blur": False}))
            args = ["--listen", address, "--lang", "en"]
            with tempfile.TemporaryFile() as errors, subprocess.Popen(
                [exe, "--state-dir", state, *args], env=env, stderr=errors
            ) as child:
                try:
                    if not read.wait(25):
                        raise RuntimeError(f"No authenticated gateway check, exit={child.poll()}")
                    edge = "top" if sys.platform == "darwin" else "bottom-right"
                    check_window(child, False, edge)
                    blocked = subprocess.run([cli, "uninstall", "sidebar", "--json"], env=env,
                                             capture_output=True, timeout=15)
                    if not blocked.returncode or not exe.is_file():
                        raise RuntimeError("A running installation was removable")
                    if lg("sidebar", "update", "--check", "--version", tag)["update_available"]:
                        raise RuntimeError("An identical release was marked as an update")
                    # No presentation flags. Reopening should reveal the original panel.
                    release_read.clear()
                    subprocess.run([cli, "sidebar", "--foreground", "--listen", address],
                                   check=True, timeout=25, env=env)
                    check_window(child, True, edge)
                    opposite = "bottom-right" if edge == "top" else "top"
                    subprocess.run([cli, "sidebar", "--install", "--foreground", "--expanded",
                                    "--edge", opposite, *args], check=True, timeout=25, env=env)
                    check_window(child, True, opposite)
                    if release_read.is_set():
                        raise RuntimeError("Opening an installed sidebar contacted the release server")
                    if child.poll() is not None:
                        raise RuntimeError("Original sidebar did not survive reactivation")
                finally:
                    child.terminate()
                    child.wait(timeout=10)
                    errors.seek(0)
                    diagnostics = errors.read()
                    sys.stderr.buffer.write(diagnostics)
                # A failed Flutter frame can leave a correctly sized but frozen window.
                if b"Unhandled Exception" in diagnostics or b"Resize timed out" in diagnostics:
                    raise RuntimeError("Sidebar failed while drawing or resizing its window")
            lg("uninstall", "sidebar")
            if exe.exists() or lg("sidebar", "status")["installed"]:
                raise RuntimeError("Uninstall left a launchable bundle")
        finally:
            server.shutdown()
    print("Verified check, install, gateway request, in-use lock, window reuse and uninstall")
