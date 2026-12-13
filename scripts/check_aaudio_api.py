#!/usr/bin/env python3
"""Check the runtime playback loader against the NDK's ARM64 export lists."""

import argparse
from pathlib import Path
import re
import subprocess


PLAYER = Path(__file__).resolve().parents[1] / "src/android/backend/aaudio_player.rs"


def check(toolchain):
    source = PLAYER.read_text(encoding="utf-8")
    names = set(re.findall(r'b"(AAudio\w+)\\0"', source))
    symbols = dict(re.findall(r'sym\(\s*&lib,\s*b"(AAudio\w+)\\0",?\s*\)\s*(\?|\.ok\(\))', source))
    if not symbols or set(symbols) != names:
        raise SystemExit("Could not classify all AAudio loader calls. Check the loader syntax.")
    required = {name for name, suffix in symbols.items() if suffix == "?"}
    for api in (26, 27, 28):
        library = toolchain / "sysroot/usr/lib/aarch64-linux-android" / str(api) / "libaaudio.so"
        output = subprocess.check_output(
            [toolchain / "bin/llvm-nm", "-D", "--defined-only", library], text=True
        )
        exported = set(re.findall(r"\bAAudio\w+", output))
        missing = names - exported
        if required & missing:
            raise SystemExit(f"Playback requires absent API {api} symbols: {sorted(required & missing)}")
        print(f"API {api} provides all {len(required)} required playback symbols, "
              f"{len(missing)} optional symbols absent")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("toolchain", type=Path, help="NDK toolchains/llvm/prebuilt/<host> directory")
    check(parser.parse_args().toolchain)
