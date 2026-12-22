#!/usr/bin/env python3
"""Portal's graphics driver: what each system gets, and moving it forward.

  graphics_driver.py status          the source, the releases and every system
  graphics_driver.py pin <version>   make new Debian installs use a published
                                     driver (mesa_layer.rs and its tests)
  graphics_driver.py vet <version>   approve a published driver for installed
                                     copies: Debian, Flatpak apps, Arch, Omarchy

pin and vet only edit files; the change takes effect once main is pushed.
patches/mesa/README.md describes the whole path. Needs the gh command.
"""

import argparse
import io
import json
import re
import subprocess
import sys
import tarfile
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
REPO = "Retrorerr/Portal"
ARCH_DB = "https://github.com/Retrorerr/ArchPortal/releases/download/repo-aarch64/portal.db"
LAYER = ROOT / "src/android/guest/mesa_layer.rs"
PIN_FILES = (LAYER, ROOT / "tests/android_integration_policy.rs", ROOT / "tests/mesa_layer_transaction.rs")
POLICY = ROOT / "assets/update-policy.json"
VERSION = re.compile(r"\d+\.\d+\.\d+-\d{8}")


def source() -> dict[str, str]:
    text = (ROOT / "patches/mesa/source.env").read_text(encoding="utf-8")
    return dict(line.split("=", 1) for line in text.splitlines() if line and not line.startswith("#"))


def release_tag(version: str) -> str:
    mesa, date = version.rsplit("-", 1)
    return f"mesa-{mesa}-devel-portal-{date}"


def gh(*args: str) -> str:
    return subprocess.run(["gh", *args], check=True, capture_output=True, text=True, encoding="utf-8").stdout


def assets(version: str) -> dict[str, dict]:
    data = json.loads(gh("release", "view", release_tag(version), "-R", REPO, "--json", "assets"))
    return {asset["name"]: asset for asset in data["assets"]}


def debian_asset(version: str) -> dict:
    found = [a for n, a in assets(version).items() if n.endswith("_debian_trixie_arm64.tar.gz")]
    if len(found) != 1 or not re.fullmatch(r"sha256:[0-9a-f]{64}", found[0].get("digest") or ""):
        raise SystemExit(f"{release_tag(version)} has no Debian driver with a checksum")
    return found[0]


def pinned() -> dict[str, str]:
    text = LAYER.read_text(encoding="utf-8")
    names = {"version": "LAYER_VERSION", "url": "LAYER_URL", "size": "LAYER_COMPRESSED_BYTES", "sha256": "LAYER_SHA256"}
    return {key: re.search(rf'const {name}: \S+ = "?([^";]+)"?;', text)[1] for key, name in names.items()}


def newest(versions: list[str]) -> str:
    return max(versions, key=lambda v: (v.rsplit("-", 1)[1], [int(n) for n in v.split("-")[0].split(".")]))


def arch_version() -> str:
    with urllib.request.urlopen(ARCH_DB, timeout=60) as response:
        data = response.read()
    with tarfile.open(fileobj=io.BytesIO(data)) as db:
        for name in db.getnames():
            found = re.fullmatch(r"mesa-(\d+:)?([^-]+)-([^-]+)", name)
            if found:
                return f"{found[2]}-{found[3]}"
    return "missing"


def status() -> None:
    env = source()
    tags = json.loads(gh("release", "list", "-R", REPO, "--limit", "200", "--json", "tagName"))
    released = {t["tagName"] for t in tags}
    layer = json.loads(POLICY.read_text(encoding="utf-8"))["mesa_layer"]
    approved = [v for v in layer["vetted"] if v not in layer["blocked"]]
    version = env["DRIVER_VERSION"]
    rows = [
        ("Source", f"{version} on {env['MESA_TAG']}"),
        ("Released", "yes" if release_tag(version) in released else "no"),
        ("New Debian installs", pinned()["version"]),
        ("Installed Debian copies", f"{newest(approved)} (newest approved)"),
        ("Arch and Omarchy", arch_version()),
    ]
    width = max(len(name) for name, _ in rows)
    for name, value in rows:
        print(f"{name:<{width}}  {value}")


def pin(version: str) -> None:
    asset, old = debian_asset(version), pinned()
    new = {
        "version": version,
        "url": asset["url"],
        "size": str(asset["size"]),
        "sha256": asset["digest"].removeprefix("sha256:"),
    }
    # The tests name the archive without its URL.
    swaps = [(old[key], new[key]) for key in ("url", "sha256", "size")]
    swaps += [(old["url"].rsplit("/", 1)[1], new["url"].rsplit("/", 1)[1]), (old["version"], new["version"])]
    for path in PIN_FILES:
        text = path.read_bytes().decode()
        for before, after in swaps:
            text = text.replace(before, after)
        path.write_bytes(text.encode())
    if pinned() != new:
        raise SystemExit(f"could not write the pin: {pinned()}")
    print(f"New Debian installs: {old['version']} -> {version}")


def vet(version: str) -> None:
    names = assets(version)
    debian_asset(version)
    missing = [n for n in (f"portal-mesa-{version}.tar.xz", "portal-driver.release") if n not in names]
    if missing:
        raise SystemExit(f"{release_tag(version)} has no {', '.join(missing)}: Arch could not follow it")
    text = POLICY.read_bytes().decode()
    policy = json.loads(text)["mesa_layer"]
    if version in policy["blocked"]:
        raise SystemExit(f"{version} is blocked in {POLICY.name}")
    if version in policy["vetted"]:
        print(f"{version} is already approved")
        return
    last = json.dumps(policy["vetted"][-1])
    text, count = re.subn(rf'("vetted": \[[^\]]*{re.escape(last)})', rf'\g<1>, "{version}"', text)
    if count != 1 or version not in json.loads(text)["mesa_layer"]["vetted"]:
        raise SystemExit(f"could not edit {POLICY.name}")
    POLICY.write_bytes(text.encode())
    print(f"Approved {version}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("status")
    for name in ("pin", "vet"):
        commands.add_parser(name).add_argument("version")
    args = parser.parse_args()
    if args.command == "status":
        status()
        return
    if not VERSION.fullmatch(args.version):
        sys.exit(f"not a driver version: {args.version} (expected like {source()['DRIVER_VERSION']})")
    {"pin": pin, "vet": vet}[args.command](args.version)


if __name__ == "__main__":
    main()
