#!/usr/bin/env python3
"""Managed by Portal: install official ChatGPT or Claude ARM64 .deb builds
as native pacman-tracked Arch Linux packages.

Only the two fixed allowlisted upstream targets (`chatgpt` and `claude`) are
accepted. Claude's repository metadata is verified with Anthropic's pinned PGP
key fingerprint and SHA-256 digests before any package is installed; ChatGPT's
package metadata and ETag/Last-Modified stamp match Portal's Debian path.
"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

CHATGPT_URL = (
    "https://persistent.oaistatic.com/codex-app-prod/linux/deb/latest/chatgpt_arm64.deb"
)
CHATGPT_STAMP = Path("/var/lib/localdesktop/chatgpt-deb.stamp")

CLAUDE_KEY_URL = "https://downloads.claude.ai/claude-desktop/key.asc"
CLAUDE_KEY_FPR = "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE"
CLAUDE_REPO_BASE = "https://downloads.claude.ai/claude-desktop/apt/stable"


def report_status(message: str) -> None:
    print(f"portal-arch-deb: {message}", flush=True)


def curl_download(url: str, dest: Path, headers_out: Path | None = None) -> None:
    cmd = [
        "curl",
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--retry",
        "3",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--output",
        str(dest),
    ]
    if headers_out is not None:
        cmd.extend(["--dump-header", str(headers_out)])
    cmd.append(url)
    subprocess.run(cmd, check=True)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def extract_deb_members(deb_path: Path, out_dir: Path) -> dict[str, Path]:
    """Stream ar members from a .deb directly to disk without buffering it in RAM."""
    members: dict[str, Path] = {}
    with deb_path.open("rb") as f:
        magic = f.read(8)
        if magic != b"!<arch>\n":
            raise RuntimeError(f"{deb_path} is not a valid Debian ar archive")
        while True:
            header = f.read(60)
            if not header:
                break
            if len(header) != 60 or header[58:60] != b"`\n":
                raise RuntimeError("Corrupt ar member header in .deb")
            name = header[0:16].decode("ascii", errors="replace").strip().rstrip("/")
            size = int(header[48:58].decode("ascii").strip())
            if name.startswith(("control.tar", "data.tar")):
                dest = out_dir / name
                remaining = size
                with dest.open("wb") as out:
                    while remaining > 0:
                        chunk = f.read(min(1 << 20, remaining))
                        if not chunk:
                            raise RuntimeError(f"Truncated ar member {name} in .deb")
                        out.write(chunk)
                        remaining -= len(chunk)
                members[name] = dest
            else:
                f.seek(size, os.SEEK_CUR)
            if size % 2 == 1:
                f.seek(1, os.SEEK_CUR)
    return members


def parse_deb_control(control_tar: Path, workdir: Path) -> dict[str, str]:
    ctrl_dir = workdir / "control"
    ctrl_dir.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["bsdtar", "-xf", str(control_tar), "-C", str(ctrl_dir)],
        check=True,
    )
    control_file = ctrl_dir / "control"
    if not control_file.is_file():
        raise RuntimeError("control.tar is missing ./control")
    text = control_file.read_text(encoding="utf-8", errors="replace")
    fields: dict[str, str] = {}
    last_key = None
    for line in text.splitlines():
        if line.startswith((" ", "\t")) and last_key:
            fields[last_key] += "\n" + line.strip()
        elif ":" in line:
            k, v = line.split(":", 1)
            last_key = k.strip()
            fields[last_key] = v.strip()
    return fields


def sanitize_pkgver(version: str) -> str:
    ver = re.sub(r"[^A-Za-z0-9.+_]", ".", version.strip())
    ver = re.sub(r"\.+", ".", ver).strip(".")
    return ver or "0"


def merge_dir(src: Path, dst: Path) -> None:
    dst.mkdir(parents=True, exist_ok=True)
    for item in list(src.iterdir()):
        target = dst / item.name
        if item.is_dir() and not item.is_symlink() and target.is_dir() and not target.is_symlink():
            merge_dir(item, target)
            item.rmdir()
        else:
            if target.exists() or target.is_symlink():
                if target.is_dir() and not target.is_symlink():
                    shutil.rmtree(target)
                else:
                    target.unlink()
            shutil.move(str(item), str(target))


def normalise_usr_merge(stage: Path) -> None:
    """Fold Debian /bin, /sbin, /usr/sbin, /lib, /lib64 into Arch's merged /usr."""
    for legacy, target in (
        ("bin", "usr/bin"),
        ("sbin", "usr/bin"),
        ("usr/sbin", "usr/bin"),
        ("lib", "usr/lib"),
        ("lib64", "usr/lib"),
        ("usr/lib64", "usr/lib"),
    ):
        src = stage / legacy
        if src.exists() and not src.is_symlink():
            merge_dir(src, stage / target)
            if src.exists():
                src.rmdir()


def dir_size_bytes(root: Path) -> int:
    total = 0
    for dirpath, _, filenames in os.walk(root):
        for fn in filenames:
            p = Path(dirpath) / fn
            if not p.is_symlink():
                try:
                    total += p.stat().st_size
                except OSError:
                    pass
    return total


def build_pacman_pkg(
    deb_path: Path, expected_pkg: str, workdir: Path
) -> tuple[Path, str]:
    members = extract_deb_members(deb_path, workdir)
    ctrl_path = next((p for n, p in members.items() if n.startswith("control.tar")), None)
    data_path = next((p for n, p in members.items() if n.startswith("data.tar")), None)
    if ctrl_path is None or data_path is None:
        raise RuntimeError(".deb is missing control.tar or data.tar")

    control = parse_deb_control(ctrl_path, workdir)
    if control.get("Package") != expected_pkg:
        raise RuntimeError(
            f"Unexpected package name {control.get('Package')!r} (expected {expected_pkg!r})"
        )
    if control.get("Architecture") != "arm64":
        raise RuntimeError(
            f"Unexpected architecture {control.get('Architecture')!r} (expected 'arm64')"
        )

    pkgver = sanitize_pkgver(control.get("Version", "1.0")) + "-1"
    pkgdesc = (
        control.get("Description", expected_pkg).splitlines()[0].strip()
        or expected_pkg
    )
    url = control.get("Homepage", "")

    stage = workdir / "stage"
    stage.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["bsdtar", "-xpf", str(data_path), "-C", str(stage)],
        check=True,
    )
    # Free the compressed payload as soon as it is unpacked to minimise peak disk usage.
    data_path.unlink(missing_ok=True)
    deb_path.unlink(missing_ok=True)

    normalise_usr_merge(stage)
    total_bytes = dir_size_bytes(stage)

    pkginfo = (
        f"pkgname = {expected_pkg}\n"
        f"pkgbase = {expected_pkg}\n"
        f"pkgver = {pkgver}\n"
        f"pkgdesc = {pkgdesc}\n"
        f"url = {url}\n"
        f"builddate = {int(time.time())}\n"
        f"packager = Portal Local Packager\n"
        f"size = {total_bytes}\n"
        f"arch = aarch64\n"
        f"license = custom\n"
    )
    (stage / ".PKGINFO").write_text(pkginfo, encoding="utf-8")

    pkg_tar = workdir / f"{expected_pkg}-{pkgver}-aarch64.pkg.tar"
    entries = [".PKGINFO"] + sorted(
        p.name for p in stage.iterdir() if p.name != ".PKGINFO"
    )
    subprocess.run(
        ["bsdtar", "--no-xattrs", "-cf", str(pkg_tar), "-C", str(stage), *entries],
        check=True,
    )
    shutil.rmtree(stage, ignore_errors=True)
    return pkg_tar, pkgver


def install_pacman_pkg(pkg_tar: Path) -> None:
    report_status(f"Installing {pkg_tar.name} via pacman")
    subprocess.run(
        ["pacman", "-U", "--noconfirm", "--needed", str(pkg_tar)],
        check=True,
    )


def install_chatgpt(workdir: Path) -> None:
    deb = workdir / "chatgpt_arm64.deb"
    headers = workdir / "chatgpt.headers"
    report_status("Downloading ChatGPT")
    curl_download(CHATGPT_URL, deb, headers_out=headers)
    report_status("Packaging ChatGPT for pacman")
    pkg_tar, _ = build_pacman_pkg(deb, "chatgpt", workdir)
    install_pacman_pkg(pkg_tar)
    try:
        header_text = headers.read_text(encoding="utf-8", errors="replace").replace(
            "\r", ""
        )
        etag = ""
        modified = ""
        for line in header_text.splitlines():
            low = line.lower()
            if low.startswith("etag:"):
                etag = line.split(":", 1)[1].strip()
            elif low.startswith("last-modified:"):
                modified = line.split(":", 1)[1].strip()
        CHATGPT_STAMP.parent.mkdir(parents=True, exist_ok=True)
        tmp_stamp = CHATGPT_STAMP.with_suffix(".stamp.part")
        tmp_stamp.write_text(f"{etag}\n{modified}\n", encoding="utf-8")
        tmp_stamp.replace(CHATGPT_STAMP)
    except OSError:
        pass


def verify_anthropic_key(key_asc: Path, gnupg_home: Path) -> Path:
    env = dict(os.environ, GNUPGHOME=str(gnupg_home))
    res = subprocess.run(
        ["gpg", "--batch", "--with-colons", "--show-keys", str(key_asc)],
        capture_output=True,
        text=True,
        check=True,
        env=env,
    )
    pubs = 0
    primary_fpr = ""
    for line in res.stdout.splitlines():
        parts = line.split(":")
        if parts[0] == "pub":
            pubs += 1
        elif parts[0] == "fpr" and not primary_fpr and len(parts) > 9:
            primary_fpr = parts[9].strip().upper()
    if pubs != 1 or primary_fpr != CLAUDE_KEY_FPR:
        raise RuntimeError(
            f"Anthropic signing key verification failed (keys={pubs}, fpr={primary_fpr})"
        )
    keyring = gnupg_home / "anthropic.gpg"
    subprocess.run(
        ["gpg", "--batch", "--yes", "--dearmor", "--output", str(keyring), str(key_asc)],
        check=True,
        env=env,
    )
    return keyring


def parse_deb822_stanzas(text: str) -> list[dict[str, str]]:
    stanzas: list[dict[str, str]] = []
    for block in text.strip().split("\n\n"):
        if not block.strip():
            continue
        item: dict[str, str] = {}
        last_key = None
        for line in block.splitlines():
            if line.startswith((" ", "\t")) and last_key:
                item[last_key] += "\n" + line.strip()
            elif ":" in line:
                k, v = line.split(":", 1)
                last_key = k.strip()
                item[last_key] = v.strip()
        if item:
            stanzas.append(item)
    return stanzas


def version_key(ver: str) -> list[tuple[int, int | str]]:
    parts: list[tuple[int, int | str]] = []
    for tok in re.split(r"([0-9]+)", ver):
        if not tok:
            continue
        parts.append((0, int(tok)) if tok.isdigit() else (1, tok))
    return parts


def install_claude(workdir: Path) -> None:
    gnupg_home = workdir / "gnupg"
    gnupg_home.mkdir(mode=0o700, exist_ok=True)
    key_asc = workdir / "claude-key.asc"
    report_status("Verifying Anthropic signing key")
    curl_download(CLAUDE_KEY_URL, key_asc)
    keyring = verify_anthropic_key(key_asc, gnupg_home)

    inrelease = workdir / "InRelease"
    release_text = ""
    try:
        curl_download(f"{CLAUDE_REPO_BASE}/dists/stable/InRelease", inrelease)
        subprocess.run(
            ["gpgv", "--keyring", str(keyring), str(inrelease)],
            check=True,
            capture_output=True,
        )
        release_text = inrelease.read_text(encoding="utf-8", errors="replace")
    except subprocess.CalledProcessError:
        release = workdir / "Release"
        release_gpg = workdir / "Release.gpg"
        curl_download(f"{CLAUDE_REPO_BASE}/dists/stable/Release", release)
        curl_download(f"{CLAUDE_REPO_BASE}/dists/stable/Release.gpg", release_gpg)
        subprocess.run(
            ["gpgv", "--keyring", str(keyring), str(release_gpg), str(release)],
            check=True,
            capture_output=True,
        )
        release_text = release.read_text(encoding="utf-8", errors="replace")

    in_sha256 = False
    packages_sha256: str | None = None
    packages_rel: str | None = None
    for line in release_text.splitlines():
        if line.startswith("SHA256:"):
            in_sha256 = True
            continue
        if in_sha256:
            if not line.startswith((" ", "\t")):
                in_sha256 = False
                continue
            fields = line.split()
            if len(fields) >= 3 and fields[2] == "main/binary-arm64/Packages":
                packages_sha256 = fields[0].lower()
                packages_rel = fields[2]
                break
    if not packages_sha256 or not packages_rel:
        raise RuntimeError("Verified Claude Release does not list main/binary-arm64/Packages")

    packages_path = workdir / "Packages"
    curl_download(f"{CLAUDE_REPO_BASE}/dists/stable/{packages_rel}", packages_path)
    if sha256_file(packages_path) != packages_sha256:
        raise RuntimeError("Claude Packages index failed SHA-256 verification")

    candidates = [
        s
        for s in parse_deb822_stanzas(packages_path.read_text(encoding="utf-8", errors="replace"))
        if s.get("Package") == "claude-desktop"
        and s.get("Architecture") == "arm64"
        and s.get("Filename")
        and s.get("SHA256")
    ]
    if not candidates:
        raise RuntimeError("No arm64 claude-desktop package found in Anthropic repository")
    chosen = max(candidates, key=lambda s: version_key(s.get("Version", "0")))

    deb = workdir / "claude-desktop.deb"
    report_status(f"Downloading Claude Desktop {chosen.get('Version', '')}")
    curl_download(f"{CLAUDE_REPO_BASE}/{chosen['Filename'].lstrip('/')}", deb)
    if sha256_file(deb) != chosen["SHA256"].strip().lower():
        raise RuntimeError("Claude Desktop .deb failed SHA-256 verification")

    report_status("Packaging Claude Desktop for pacman")
    pkg_tar, _ = build_pacman_pkg(deb, "claude-desktop", workdir)
    install_pacman_pkg(pkg_tar)


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1] not in ("chatgpt", "claude"):
        print("usage: portal-arch-deb-install.py <chatgpt|claude>", file=sys.stderr)
        return 2
    target = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix=f"portal-arch-{target}-") as tmp:
        workdir = Path(tmp)
        if target == "chatgpt":
            install_chatgpt(workdir)
        else:
            install_claude(workdir)
    return 0


if __name__ == "__main__":
    sys.exit(main())
