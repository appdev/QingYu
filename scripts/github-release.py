"""Check the release version and collect only the public downloads from CI artifacts."""

import argparse
import hashlib
from pathlib import Path
import re
import shutil


def version():
    versions = set()
    for root in (Path("."), Path("crates/core"), Path("crates/cli")):
        manifest = root / "Cargo.toml"
        match = re.search(r'^version = "([^"]+)"$', manifest.read_text(), re.MULTILINE)
        if not match or not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", match[1]):
            raise SystemExit(f"Expected a stable X.Y.Z version in {manifest}")
        versions.add(match[1])
    if len(versions) != 1:
        raise SystemExit("Version mismatch between Cargo.toml, crates/core and crates/cli")
    return versions.pop()


def collect(source, output, release, macos):
    suffixes = ["windows-x64-setup.exe", "linux-x86_64.tar.gz", "x86_64.AppImage",
                "x86_64.AppImage.zsync", "android-arm64.apk"]
    if macos:
        suffixes += [f"macos-{arch}.{ext}" for arch in ("arm64", "x86_64") for ext in ("dmg", "zip")]
    output.mkdir()
    sums = []
    for suffix in suffixes:
        name = f"quiet-md-{release}-{suffix}"
        matches = list(source.rglob(name))
        if len(matches) != 1 or not matches[0].is_file() or not matches[0].stat().st_size:
            raise SystemExit(f"Expected one nonempty {name}")
        package = matches[0]
        digest = hashlib.sha256()
        with package.open("rb") as stream:
            for chunk in iter(lambda: stream.read(1024 * 1024), b""):
                digest.update(chunk)
        checksum = digest.hexdigest()
        if Path(str(package) + ".sha256").read_text().split() != [checksum, name]:
            raise SystemExit(f"Checksum mismatch for {name}")
        shutil.copyfile(package, output / name)
        sums.append(f"{checksum}  {name}\n")
        (output / (name + ".sha256")).write_text(sums[-1])
    (output / "SHA256SUMS").write_text("".join(sums))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", default="")
    parser.add_argument("--collect", type=Path)
    parser.add_argument("--macos", action="store_true")
    args = parser.parse_args()
    release = version()
    if args.version and args.version not in (release, "v" + release):
        parser.error(f"Requested version does not match v{release}")
    if args.collect:
        collect(args.collect, Path("downloads"), release, args.macos)
    print(release)
