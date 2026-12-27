#!/usr/bin/env python3
"""Build one independently versioned Liftgate Sidebar release archive."""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
UI = ROOT / "sidebar"
TARGETS = {
    "aarch64-apple-darwin": ("macos", "arm64"),
    "x86_64-apple-darwin": ("macos", "x86_64"),
    "x86_64-pc-windows-msvc": ("windows", "x64"),
    "aarch64-unknown-linux-gnu": ("linux", "arm64"),
    "x86_64-unknown-linux-gnu": ("linux", "x64"),
}


def run(*args, cwd=ROOT):
    subprocess.run(args, cwd=cwd, check=True)


def rust_output(target):
    metadata = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version=1", "--locked"], cwd=ROOT
    )
    return Path(json.loads(metadata)["target_directory"]) / target / "release"


def require(path):
    if not path.is_file() or not path.stat().st_size:
        raise SystemExit(f"Missing sidebar component {path.name}")
    return path


def include_link_license(directory):
    shutil.copy2(require(ROOT / "deps/isthmus-link/LICENSE"), directory / "LICENSE-Isthmus.txt")


def macos(stage, output, arch):
    app = stage / "Liftgate Sidebar.app"
    source = UI / "build/macos/Build/Products/Release/liftgate_sidebar.app"
    shutil.copytree(source, app, symlinks=True)
    include_link_license(app / "Contents/Resources")
    frameworks = app / "Contents/Frameworks"
    ffi = frameworks / "libliftgate_sidebar_ffi.dylib"
    shutil.copy2(require(output / ffi.name), ffi)

    # A universal host with a single-arch FFI can start in the wrong
    # architecture. Thin the runner and every nested framework together.
    def thin(binary):
        binary = require(binary).resolve()
        archs = subprocess.check_output(["lipo", "-archs", binary], text=True).split()
        if arch not in archs:
            raise SystemExit(f"{binary.name} has {archs}, expected {arch}")
        if len(archs) > 1:
            run("lipo", binary, "-thin", arch, "-output", binary)

    thin(ffi)
    run("install_name_tool", "-id", f"@rpath/{ffi.name}", ffi)
    run("codesign", "--force", "--sign", "-", ffi)
    thin(app / "Contents/MacOS/liftgate_sidebar")
    for name in ("App", "FlutterMacOS", "cnativeapi"):
        require(frameworks / f"{name}.framework" / name)
    for framework in frameworks.glob("*.framework"):
        thin(framework / framework.stem)
        run("codesign", "--force", "--sign", "-", framework)
    run("codesign", "--force", "--sign", "-", app)
    run("codesign", "--verify", "--deep", "--strict", app)
    return app


def windows_runtime(bundle):
    # App-local redistributables allow a clean PC to run the app without VS.
    vswhere = Path(os.environ["ProgramFiles(x86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    install = subprocess.check_output(
        [vswhere, "-latest", "-products", "*", "-requires",
         "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath",
         "-utf8"], encoding="utf-8"
    ).strip()
    paths = (Path(install) / "VC/Redist/MSVC").glob("*/x64/Microsoft.VC*.CRT")
    crt = max(paths, key=lambda p: p.parent.parent.stat().st_mtime)
    for dll in crt.glob("*.dll"):
        shutil.copy2(dll, bundle)
    for dll in ("msvcp140.dll", "vcruntime140.dll", "vcruntime140_1.dll"):
        require(bundle / dll)


def package(target, output, destination):
    system, arch = TARGETS[target]
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        root = stage / "liftgate-sidebar"
        prefix = destination / f"liftgate-sidebar-{target}"
        if system == "windows":
            shutil.copytree(UI / f"build/windows/{arch}/runner/Release", root)
            shutil.copy2(require(output / "liftgate_sidebar_ffi.dll"), root)
            windows_runtime(root)
            include_link_license(root)
            for file in ("liftgate_sidebar.exe", "flutter_windows.dll", "data/app.so", "data/icudtl.dat"):
                require(root / file)
            return Path(shutil.make_archive(str(prefix), "zip", stage, root.name))

        if system == "macos":
            root = macos(stage, output, arch)
        else:
            shutil.copytree(UI / f"build/linux/{arch}/release/bundle", root, symlinks=True)
            include_link_license(root)
            shutil.copy2(require(output / "libliftgate_sidebar_ffi.so"), root / "lib")
            for file in ("liftgate_sidebar", "lib/libflutter_linux_gtk.so", "lib/libapp.so", "data/icudtl.dat"):
                require(root / file)
        archive = prefix.with_suffix(".tar.gz")
        with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
            tar.add(root, arcname=root.name)
        return archive


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", choices=TARGETS)
    parser.add_argument("--out", type=Path, default=ROOT / "dist")
    parser.add_argument("--verify", action="store_true", help="also build lg and exercise the installer")
    parser.add_argument("--tag", help="sidebar-vX.Y.Z or sidebar-vX.Y.Z-prerelease")
    args = parser.parse_args()
    system, arch = TARGETS[args.target]
    if {"macos": "darwin", "windows": "win32", "linux": "linux"}[system] != sys.platform:
        parser.error("build on the target operating system")
    if system != "macos" and (platform.machine().lower() in ("arm64", "aarch64")) != (arch == "arm64"):
        parser.error("build on the target architecture")
    version = []
    if args.tag:
        match = re.fullmatch(r"sidebar-v([0-9]+\.[0-9]+\.[0-9]+)(?:-[A-Za-z0-9]+(?:[.-][A-Za-z0-9]+)*)?", args.tag)
        if not match:
            parser.error("expected sidebar-vX.Y.Z with an optional prerelease suffix")
        version = ["--build-name", match[1], f"--dart-define=SIDEBAR_VERSION={args.tag.removeprefix('sidebar-v')}"]
    flutter = shutil.which("flutter")
    if not flutter:
        parser.error("Flutter SDK not on PATH")
    run(flutter, "pub", "get", "--enforce-lockfile", cwd=UI)
    run(flutter, "build", system, "--release", "--no-pub", *version, cwd=UI)
    cli = ["-p", "liftgate", "--bin", "lg"] if args.verify else []
    run("cargo", "build", "--release", "--locked", "--target", args.target,
        "-p", "liftgate-sidebar-ffi", "--lib", *cli)
    output = rust_output(args.target)
    archive = package(args.target, output, args.out.resolve())
    print(f"Built {archive.name} ({archive.stat().st_size:,} bytes)", flush=True)
    if args.verify:
        from verify_sidebar import verify
        verify(archive, output / ("lg.exe" if system == "windows" else "lg"), args.tag)


if __name__ == "__main__":
    main()
