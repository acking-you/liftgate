"""Select Rust packages for a crate-only PR; ambiguous or shared changes run all."""
from collections import defaultdict, deque
from pathlib import Path
import json
import re
import subprocess
import sys

ALL = "all"
PACKAGE_NAME = re.compile(r"[A-Za-z0-9_-]+")


def crate_changes(paths):
    """Only known independent web/docs changes may accompany a scoped Rust change."""
    selected = []
    for path in paths:
        if path.endswith(("Cargo.toml", "Cargo.lock")):
            return None
        if path.startswith("crates/"):
            selected.append(path)
        elif not (path.startswith(("web/", "docs/")) or path in
                  {"README.md", "README.zh-CN.md", "CHANGELOG.md", "AGENTS.md"}):
            return None
    return selected or None


def affected_packages(metadata, changed):
    """Include all transitive workspace reverse dependencies, regardless of edge kind."""
    members = set(metadata["workspace_members"])
    workspace = Path(metadata["workspace_root"])
    packages = {
        Path(p["manifest_path"]).parent: p
        for p in metadata["packages"] if p["id"] in members
    }
    if len(packages) != len(members):
        return ALL
    roots = sorted(packages, key=lambda root: len(root.parts), reverse=True)
    reverse = defaultdict(set)
    for root, package in packages.items():
        for dep in package["dependencies"]:
            if dep.get("path"):
                dependency = Path(dep["path"])
                if dependency not in packages and dependency.is_relative_to(workspace):
                    return ALL  # a local dependency outside the workspace graph
                reverse[dependency].add(root)

    selected = set()
    for path in changed:
        full = workspace / path
        owner = next((root for root in roots if full.is_relative_to(root)), None)
        if owner is None:
            return ALL
        selected.add(owner)

    pending = deque(selected)
    while pending:
        for consumer in reverse[pending.popleft()] - selected:
            selected.add(consumer)
            pending.append(consumer)

    names = sorted(packages[root]["name"] for root in selected)
    return " ".join(names) if names and all(PACKAGE_NAME.fullmatch(n) for n in names) else ALL


def main(base):
    try:
        diff = subprocess.check_output(
            ["git", "diff", "--no-renames", "--name-only", "-z", base, "HEAD", "--"],
            text=True,
        )
        changed = crate_changes(path for path in diff.split("\0") if path)
        if changed is None:
            return ALL
        output = subprocess.check_output(
            ["cargo", "+stable", "metadata", "--no-deps", "--locked", "--format-version", "1"],
            text=True,
        )
        return affected_packages(json.loads(output), changed)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as err:
        print(f"Cannot establish a safe Rust scope; checking the workspace: {err}", file=sys.stderr)
        return ALL


if __name__ == "__main__":
    print(main(sys.argv[1]))
