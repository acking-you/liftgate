import unittest

from affected_rust_packages import ALL, affected_packages, crate_changes


def metadata():
    edges = {"base": [], "middle": ["base"], "top": ["middle"], "unrelated": []}
    return {
        "workspace_root": "/workspace",
        "workspace_members": list(edges),
        "packages": [
            {
                "id": name,
                "name": name,
                "manifest_path": f"/workspace/crates/{name}/Cargo.toml",
                # Optional, target-specific, dev and build edges must all count.
                "dependencies": [
                    {"path": f"/workspace/crates/{dep}", "optional": True,
                     "kind": "dev", "target": "cfg(windows)"}
                    for dep in dependencies
                ],
            }
            for name, dependencies in edges.items()
        ],
    }


class AffectedRustPackagesTests(unittest.TestCase):
    def test_transitive_reverse_dependencies_exclude_unrelated_crates(self):
        paths = crate_changes(["crates/base/src/lib.rs", "docs/architecture.md"])
        self.assertEqual(affected_packages(metadata(), paths), "base middle top")

    def test_change_in_leaf_does_not_test_unchanged_dependencies(self):
        self.assertEqual(affected_packages(metadata(), ["crates/top/build.rs"]), "top")

    def test_multiple_changes_union_the_scopes(self):
        paths = ["crates/middle/src/lib.rs", "crates/unrelated/src/lib.rs"]
        self.assertEqual(affected_packages(metadata(), paths), "middle top unrelated")

    def test_shared_changes_use_full_workspace(self):
        for shared in ("Cargo.lock", "crates/base/Cargo.toml", ".cargo/config.toml",
                       "rust-toolchain.toml", "scripts/ci/check-rust.sh"):
            with self.subTest(shared=shared):
                self.assertIsNone(crate_changes(["crates/top/src/lib.rs", shared]))

    def test_deleted_or_unowned_crate_uses_full_workspace(self):
        self.assertEqual(affected_packages(metadata(), ["crates/old/src/lib.rs"]), ALL)

    def test_non_member_local_dependency_uses_full_workspace(self):
        data = metadata()
        data["packages"][0]["dependencies"] = [{"path": "/workspace/local-helper"}]
        self.assertEqual(affected_packages(data, ["crates/top/src/lib.rs"]), ALL)


if __name__ == "__main__":
    unittest.main()
