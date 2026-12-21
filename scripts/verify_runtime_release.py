#!/usr/bin/env python3
"""Check every pinned public workspace image before building a release APK."""
import json
import os
import urllib.request
from pathlib import Path


ASSETS = Path(__file__).resolve().parent.parent / "assets"
RUNTIMES = (
    ("debian", "Retrorerr/Portal"),
    ("arch", "Retrorerr/ArchPortal"),
    ("omarchy", "Retrorerr/ArchPortal"),
)


def verify_image(repository, manifest):
    tag = "runtime-" + manifest["version"]
    prefix = f"https://github.com/{repository}/releases/download/{tag}/"
    # The first part is also the primary URL, but the root digest and size
    # describe the concatenated image. GitHub only has per-part digests.
    parts = manifest.get("parts", [manifest])
    if not parts or parts[0]["url"] != manifest["url"]:
        raise RuntimeError(f"{tag} has an invalid first download")
    if sum(part["compressed_bytes"] for part in parts) != manifest["compressed_bytes"]:
        raise RuntimeError(f"{tag} download sizes do not match the complete image")
    for index, part in enumerate(parts):
        url = part["url"]
        if not url.startswith(prefix) or "/" in url[len(prefix):]:
            raise RuntimeError(f"{tag} must use a versioned {repository} release asset")
        if "parts" in manifest and not url.endswith(f".part{index:02}"):
            raise RuntimeError(f"{tag} parts are missing or out of order")

    headers = {"Accept": "application/vnd.github+json", "User-Agent": "Portal-release-verifier"}
    # Authenticate API calls on shared CI runners. The actual APK downloads
    # must work anonymously, so their requests never receive this header.
    if os.environ.get("GITHUB_TOKEN"):
        headers["Authorization"] = "Bearer " + os.environ["GITHUB_TOKEN"]
    request = urllib.request.Request(
        f"https://api.github.com/repos/{repository}/releases/tags/{tag}", headers=headers
    )
    with urllib.request.urlopen(request, timeout=30) as response:
        release = json.load(response)
    assets = {asset["browser_download_url"]: asset for asset in release["assets"]}
    for part in parts:
        url = part["url"]
        asset = assets.get(url)
        if not asset:
            raise RuntimeError(f"Missing published runtime asset {url}")
        if (asset["size"] != part["compressed_bytes"]
                or asset.get("digest") != "sha256:" + part["sha256"]):
            raise RuntimeError(f"Published digest or size differs from APK manifest for {url}")
        with urllib.request.urlopen(urllib.request.Request(url, method="HEAD"), timeout=30) as response:
            if response.status != 200 or int(response.headers.get("Content-Length", -1)) != asset["size"]:
                raise RuntimeError(f"Public runtime download failed for {url}")
    print(f"Verified {tag} ({manifest['compressed_bytes']} bytes)")


def verify():
    for distro, repository in RUNTIMES:
        path = ASSETS / f"{distro}-runtime.json"
        verify_image(repository, json.loads(path.read_text(encoding="utf-8")))


if __name__ == "__main__":
    verify()
