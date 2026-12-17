"""Validate downloadable packages without executing or extracting their contents."""

from hashlib import file_digest
from pathlib import Path
import sys
import tarfile
import zipfile


def verify(path):
    windows = path.name.endswith("-windows-msvc.zip")
    extension = ".zip" if windows else ".tar.gz"
    if not path.name.startswith("liftgate-") or not path.name.endswith(extension):
        raise ValueError(f"unexpected release asset {path.name}")
    root = path.name.removesuffix(extension)
    suffix = ".exe" if windows else ""
    names = ("lg" + suffix, "liftgate" + suffix)
    expected = {
        *names, "LICENSE-APACHE", "LICENSE-MIT", "LICENSE-mimalloc",
        "LICENSE-better_mimalloc_rs", "README.md", "README.zh-CN.md", "CHANGELOG.md",
    }
    files = {}

    def check(member, handle):
        name = member.removeprefix(root + "/")
        if name == member or name not in expected or name in files:
            raise ValueError(f"{path.name} contains an unexpected or duplicate member {member!r}")
        with handle:
            files[name] = file_digest(handle, "sha256").digest()

    if windows:
        with zipfile.ZipFile(path) as archive:
            for info in archive.infolist():
                if info.is_dir() and info.filename == root + "/":
                    continue
                if not info.file_size:
                    raise ValueError(f"empty ZIP member {info.filename}")
                check(info.filename, archive.open(info))
    else:
        with tarfile.open(path, "r|gz") as archive:
            for info in archive:
                if info.isdir() and info.name == root:
                    continue
                if not info.isfile() or not info.size:
                    raise ValueError(f"empty or non-regular tar member {info.name}")
                if info.name.rsplit("/", 1)[-1] in names and not info.mode & 0o100:
                    raise ValueError(f"missing execute bit on {info.name}")
                check(info.name, archive.extractfile(info))
    if missing := expected - files.keys():
        raise ValueError(f"{path.name} missing {sorted(missing)}")
    if files[names[0]] != files[names[1]]:
        raise ValueError(f"{path.name} contains mismatched CLI binaries")
    print(f"{path.name} OK")


if __name__ == "__main__":
    for argument in sys.argv[1:]:
        verify(Path(argument))
