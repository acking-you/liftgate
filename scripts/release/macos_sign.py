#!/usr/bin/env python3
"""Sign and notarize macOS release archives on a clean runner. Never run their code."""

import argparse
import base64
from contextlib import contextmanager
import json
import os
from pathlib import Path
import plistlib
import re
import secrets
import shlex
import shutil
import subprocess
import tarfile
import tempfile
import time
from uuid import UUID

from verify_archive import verify as verify_cli

ARCH = {"aarch64-apple-darwin": "arm64", "x86_64-apple-darwin": "x86_64"}
APP = "Liftgate Sidebar.app"
BUNDLE = "dev.liftgate.liftgateSidebar"
ENTITLEMENTS = Path(__file__).resolve().parents[2] / "sidebar/macos/Runner/Release.entitlements"


def run(*args):
    return subprocess.check_output(args, stderr=subprocess.STDOUT, text=True).strip()


def required(name, pattern=None):
    value = os.environ.pop(name, "")
    if not value or pattern and not re.fullmatch(pattern, value):
        raise ValueError(f"Missing or invalid {name}")
    return value


def security(command, *args):
    # security -i accepts a command on stdin. Keep passwords out of argv,
    # diagnostics and exception text, including when the import fails.
    line = shlex.join([command, *map(str, args)])
    if "\n" in line or "\r" in line:
        raise ValueError("Unexpected newline in keychain parameters")
    result = subprocess.run(["/usr/bin/security", "-i"], input=line + "\n",
                            capture_output=True, text=True)
    if result.returncode:
        raise RuntimeError(f"security {command} failed")


@contextmanager
def credentials(work, identity, team):
    if not os.environ.get("GITHUB_ACTIONS") and os.environ.get("APPLE_NOTARY_PROFILE"):
        yield [], ["--keychain-profile", required("APPLE_NOTARY_PROFILE")]
        return

    p12 = work / "identity.p12"
    key = work / "notary.p8"
    keychain = work / "ci.keychain-db"
    password = required("MACOS_CERTIFICATE_PASSWORD")
    p12.touch(mode=0o600)
    key.touch(mode=0o600)
    p12.write_bytes(base64.b64decode(required("MACOS_CERTIFICATE_P12_BASE64").strip(), validate=True))
    key.write_text(required("APPLE_NOTARY_PRIVATE_KEY"))
    auth = ["--key", key, "--key-id", required("APPLE_NOTARY_KEY_ID", r"[A-Z0-9]{10}"),
            "--issuer", str(UUID(required("APPLE_NOTARY_ISSUER_ID")))]
    unlock = secrets.token_urlsafe(32)
    try:
        security("create-keychain", "-p", unlock, keychain)
        security("unlock-keychain", "-p", unlock, keychain)
        security("import", p12, "-k", keychain, "-P", password, "-T", "/usr/bin/codesign")
        p12.unlink()
        security("set-key-partition-list", "-S", "apple-tool:,apple:,codesign:", "-s", "-k", unlock, keychain)
        # codesign also uses the user search list for the certificate chain.
        # Only replace it on the disposable GitHub-hosted signing runner.
        hosted = os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
        if hosted:
            run("security", "list-keychains", "-d", "user", "-s", keychain)
        identities = run("security", "find-identity", "-v", "-p", "codesigning", keychain)
        if not re.search(rf'{identity} "Developer ID Application: .+ \({team}\)"', identities):
            raise RuntimeError("Missing expected Developer ID Application identity")
        yield ([] if hosted else ["--keychain", keychain]), auth
    finally:
        if keychain.exists():
            security("delete-keychain", keychain)


def notarize(archive, auth):
    result = subprocess.run(["xcrun", "notarytool", "submit", archive, *auth, "--wait",
                             "--timeout", "2h", "--output-format", "json"], capture_output=True, text=True)
    try:
        data = json.loads(result.stdout)
        submission = UUID(data["id"])
    except (ValueError, KeyError):
        raise RuntimeError(f"Apple submission failed without an ID (exit {result.returncode})") from None
    status = data.get("status")
    print(f"Apple submission {submission} — {status}", flush=True)
    if result.returncode or status != "Accepted":
        raise RuntimeError("Notarization did not succeed. Check the submission with notarytool log.")


def ticket(action, app):
    for delay in (5, 15, 45, None):
        try:
            return run("xcrun", "stapler", action, app)
        except subprocess.CalledProcessError as error:
            if delay is None or not re.search(r"NSURLErrorDomain Code=-(100[134569])\b", error.output):
                raise
            time.sleep(delay)


def audit(binary, arch, minimum=None):
    if run("lipo", "-archs", binary) != arch:
        raise ValueError(f"Expected only {arch} in {binary.name}")
    for line in run("otool", "-L", binary).splitlines()[1:]:
        if not line.strip().startswith(("@rpath/", "@loader_path/", "@executable_path/",
                                        "/usr/lib/", "/System/Library/")):
            raise ValueError(f"Non-portable dependency in {binary.name}")
    if minimum:
        versions = re.findall(r"\bcmd LC_(?:BUILD_VERSION|VERSION_MIN_MACOSX)\n"
                              r"(?:[ \t]+(?:cmdsize|platform) .+\n)+\s*(?:minos|version) ([\d.]+)",
                              run("otool", "-l", binary))

        def version(value):
            return (tuple(map(int, value.split("."))) + (0, 0))[:3]
        if not versions or max(map(version, versions)) > version(minimum):
            raise ValueError(f"Check deployment target for {binary.name}")


def components(app):
    frameworks = app / "Contents/Frameworks"
    ffi = frameworks / "libliftgate_sidebar_ffi.dylib"
    yield ffi, ffi, ["--identifier", BUNDLE + ".ffi"]
    for name in ("App", "FlutterMacOS", "cnativeapi"):
        framework = frameworks / f"{name}.framework"
        yield framework, framework / name, []
    yield app, app / "Contents/MacOS/liftgate_sidebar", ["--entitlements", ENTITLEMENTS]


def unpack(archive, stage, sidebar):
    if not sidebar:
        verify_cli(archive)
    stage.mkdir()
    with tarfile.open(archive, "r:gz") as tar:
        tar.extractall(stage, filter="data")
    root = stage / (APP if sidebar else archive.name.removesuffix(".tar.gz"))
    if list(stage.iterdir()) != [root] or root.is_symlink() or not root.is_dir():
        raise ValueError(f"Unexpected structure in {archive.name}")
    return root


def check_signature(path, identity, team):
    requirement = f'=anchor apple generic and certificate leaf = H"{identity}"'
    run("codesign", "--verify", "--strict", "-R" + requirement, path)
    details = run("codesign", "--display", "--verbose=4", path)
    if not all(s in details for s in ("Authority=Developer ID Application:", "Timestamp=",
                                      "TeamIdentifier=" + team, "(runtime)")):
        raise ValueError(f"Unexpected signature on {path.name}")


def process(product, target, source, output, work, identity, team, signing, auth):
    sidebar = product == "sidebar"
    packages = ["liftgate-sidebar"] if sidebar else ["liftgate", "lg-bench"]
    archives = {name: source / f"{name}-{target}.tar.gz" for name in packages}
    roots = {name: unpack(path, work / name, sidebar) for name, path in archives.items()}

    def sign(path, *options):
        # This command has no credentials. Surface its diagnostics on failure.
        subprocess.run(["codesign", "--force", "--sign", identity, "--timestamp", "--options", "runtime",
                        *signing, *options, path], check=True)
        check_signature(path, identity, team)

    upload = work / "upload.zip"
    if sidebar:
        app = roots["liftgate-sidebar"]
        run("codesign", "--verify", "--deep", "--strict", app)
        info = plistlib.loads((app / "Contents/Info.plist").read_bytes())
        if info["CFBundleIdentifier"] != BUNDLE or info["CFBundleExecutable"] != "liftgate_sidebar":
            raise ValueError("Unexpected Sidebar bundle")
        for item, binary, options in components(app):
            audit(binary, ARCH[target], info["LSMinimumSystemVersion"])
            sign(item, *options)
        run("codesign", "--verify", "--strict", "--deep", app)
        run("ditto", "-c", "-k", "--keepParent", "--norsrc", app, upload)
    else:
        bins = work / "executables"
        bins.mkdir()
        for name, root in roots.items():
            audit(root / name, ARCH[target])
            sign(root / name, "--identifier", f"dev.liftgate.{name}")
            shutil.copy2(root / name, bins)
            if name == "liftgate":
                # The CLI and its short alias must remain byte-identical.
                shutil.copy2(root / name, root / "lg")
                shutil.copy2(root / "lg", bins)
        run("ditto", "-c", "-k", "--norsrc", bins, upload)
    notarize(upload, auth)
    if sidebar:
        ticket("staple", app)
        (app / "Contents/CodeResources").chmod(0o644)

    output.mkdir()
    for name, root in roots.items():
        archive = output / archives[name].name
        with tarfile.open(archive, "w:gz", compresslevel=6) as tar:
            tar.add(root, arcname=root.name, filter=lambda info: info.replace(
                uid=0, gid=0, uname="", gname="", deep=False))
        installed = unpack(archive, work / ("check-" + root.name), sidebar)
        if sidebar:
            for item, _, _ in components(installed):
                check_signature(item, identity, team)
            run("codesign", "--verify", "--deep", "--strict", installed)
            ticket("validate", installed)
            run("syspolicy_check", "distribution", installed)
            run("spctl", "--assess", "--type", "execute", installed)
        else:
            # Apple registers standalone executables online. They cannot be stapled.
            for binary in ([name, "lg"] if name == "liftgate" else [name]):
                check_signature(installed / binary, identity, team)
                run("codesign", "--verify", "--strict", "--check-notarization", "-R=notarized", installed / binary)
        print(f"Verified Developer ID and notarization for {archive.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("product", choices=["cli", "sidebar"])
    parser.add_argument("target", choices=ARCH)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    if args.output.exists():
        parser.error("Output directory already exists")
    identity = required("MACOS_SIGNING_IDENTITY", r"[A-Fa-f0-9]{40}").upper()
    team = required("APPLE_TEAM_ID", r"[A-Z0-9]{10}")
    with tempfile.TemporaryDirectory(prefix="liftgate-sign-", dir=os.environ.get("RUNNER_TEMP")) as tmp:
        work = Path(tmp)
        with credentials(work, identity, team) as (signing, auth):
            process(args.product, args.target, args.source, args.output, work, identity, team, signing, auth)


if __name__ == "__main__":
    main()
