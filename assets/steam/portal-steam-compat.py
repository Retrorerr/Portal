#!/usr/bin/env python3
# Managed by Portal: prepares Steam's library for games on ARM64.
#
# Proton: Steam does not fetch Proton for a custom compatibility tool, so the
# first Windows game would fail for want of it. Before the client starts, this
# records Proton 11.0 (ARM64) as an app whose download is due, and Steam
# downloads it like any update once someone signs in. A game started before it
# is ready waits in play_when_ready() and then starts by itself.
#
# Box64: Steam's ARM64 client runs native Linux titles through Steam Linux Runtime
# with Valve's FEX tool beneath it, which cannot start here. Before the
# client starts, this adds a per-game compatibility mapping (the same entry
# "Force the use of a specific compatibility tool" writes) for every installed
# game whose own binary is x86 Linux: Box64 for a 64-bit one. Its 32-bit
# support is young, so Proton gets a 32-bit one and Steam fetches the Windows
# version. A mapping the user chose is never changed.
import glob
import os
import re
import select
import shutil
import subprocess
import sys
import time

BOX64_TOOL = "portal-box64"
PROTON_TOOL = "portal-proton-arm64"
EM_386, EM_X86_64 = 0x03, 0x3E
PROTON_APPID = "4628740"
PROTON_NAME = "Proton 11.0 (ARM64)"
# Steam's EAppState: an update is required, and it has been started.
STATE_UPDATE_DUE = "1026"
STATE_INSTALLED_BIT = 4
# The launcher's pipe for games that wait for Proton; there while Steam runs.
PLAY_LATER = os.path.expanduser("~/.steam/portal-play-later")
SKIP_DIRS = ("Proton", "SteamLinuxRuntime", "FEX-Emu", "Steamworks Shared", "Steam Controller Configs")


def library_folders(root):
    yield root
    try:
        with open(os.path.join(root, "steamapps", "libraryfolders.vdf"), encoding="utf-8") as vdf:
            for match in re.finditer(r'^\s*"path"\s*"(.*)"\s*$', vdf.read(), re.M):
                path = match.group(1).replace("\\\\", "\\")
                if os.path.realpath(path) != os.path.realpath(root):
                    yield path
    except OSError:
        pass


def acf_value(text, key):
    match = re.search(r'^\s*"%s"\s*"(.*)"\s*$' % key, text, re.M)
    return match.group(1) if match else None


def elf_machine(path):
    try:
        with open(path, "rb") as handle:
            head = handle.read(20)
    except OSError:
        return None
    if len(head) < 20 or head[:4] != b"\x7fELF":
        return None
    return int.from_bytes(head[18:20], "little")


def x86_linux_tool(directory):
    """The tool for a game with an x86 ELF program at the top level or one
    directory down and no Windows executable beside it, or None."""
    candidates = []
    try:
        top = list(os.scandir(directory))
    except OSError:
        return None
    for entry in top:
        if entry.is_file() and entry.name.lower().endswith(".exe"):
            return None
    for entry in top:
        if entry.is_dir(follow_symlinks=False):
            try:
                candidates.extend(e for e in os.scandir(entry.path) if e.is_file())
            except OSError:
                pass
        elif entry.is_file():
            candidates.append(entry)
    tool = None
    for entry in candidates:
        name = entry.name
        if ".so" in name or name.endswith((".debug", ".dbg")):
            continue
        machine = elf_machine(entry.path)
        if machine == EM_X86_64:
            return BOX64_TOOL
        if machine == EM_386:
            tool = PROTON_TOOL
    return tool


def installed_x86_games(root):
    """The app ID and tool of every installed x86 Linux game."""
    for library in library_folders(root):
        steamapps = os.path.join(library, "steamapps")
        try:
            names = os.listdir(steamapps)
        except OSError:
            continue
        for name in names:
            if not (name.startswith("appmanifest_") and name.endswith(".acf")):
                continue
            try:
                with open(os.path.join(steamapps, name), encoding="utf-8", errors="replace") as acf:
                    text = acf.read()
            except OSError:
                continue
            appid, installdir = acf_value(text, "appid"), acf_value(text, "installdir")
            if not appid or not installdir or installdir.startswith(SKIP_DIRS):
                continue
            tool = x86_linux_tool(os.path.join(steamapps, "common", installdir))
            if tool:
                yield appid, tool


def block_bounds(text, start):
    """Index just after the "{" opening the block that follows `start`, and
    the index of its matching "}"."""
    open_index = text.index("{", start)
    depth = 0
    for index in range(open_index, len(text)):
        if text[index] == "{":
            depth += 1
        elif text[index] == "}":
            depth -= 1
            if depth == 0:
                return open_index + 1, index
    raise ValueError("unbalanced config.vdf")


def add_mappings(config_path, tools):
    with open(config_path, encoding="utf-8") as handle:
        text = handle.read()
    match = re.search(r'"CompatToolMapping"', text)
    if not match:
        steam = re.search(r'"Steam"\s*\{', text)
        if not steam:
            return 0
        insert_at = steam.end()
        text = text[:insert_at] + '\n\t\t\t\t"CompatToolMapping"\n\t\t\t\t{\n\t\t\t\t}' + text[insert_at:]
        match = re.search(r'"CompatToolMapping"', text)
    body_start, body_end = block_bounds(text, match.end())
    body = text[body_start:body_end]
    mapped = set(re.findall(r'^\s*"(\d+)"\s*$', body, re.M))
    new = [appid for appid in sorted(tools) if appid not in mapped]
    if not new:
        return 0
    indent = "\t\t\t\t\t"
    entries = "".join(
        f'{indent}"{appid}"\n{indent}{{\n{indent}\t"name"\t\t"{tools[appid]}"\n'
        f'{indent}\t"config"\t\t""\n{indent}\t"priority"\t\t"250"\n{indent}}}\n'
        for appid in new
    )
    head = text[:body_end].rstrip("\t")
    text = head + entries + "\t\t\t\t" + text[body_end:]
    temporary = config_path + ".portal-tmp"
    with open(temporary, "w", encoding="utf-8") as handle:
        handle.write(text)
    os.replace(temporary, config_path)
    return len(new)


def proton_installed(root):
    """Any Proton for ARM64 that can start, in any library folder."""
    return any(
        glob.glob(os.path.join(glob.escape(library), "steamapps", "common", pattern, "proton"))
        for library in library_folders(root)
        for pattern in ("Proton*ARM64*", "Proton*arm64*")
    )


def proton_manifest(root):
    """The text of Steam's record for Proton 11.0 (ARM64), or None."""
    for library in library_folders(root):
        path = os.path.join(library, "steamapps", f"appmanifest_{PROTON_APPID}.acf")
        try:
            with open(path, encoding="utf-8", errors="replace") as acf:
                return acf.read()
        except OSError:
            continue
    return None


def queue_proton(root):
    """Have Steam download Proton at its next start. Done once: someone who
    removes Proton afterwards has decided against it."""
    marker = os.path.join(root, "config", "portal-proton-queued")
    if os.path.exists(marker):
        return False
    queued = False
    if not proton_installed(root) and proton_manifest(root) is None:
        steamapps = os.path.join(root, "steamapps")
        os.makedirs(steamapps, exist_ok=True)
        path = os.path.join(steamapps, f"appmanifest_{PROTON_APPID}.acf")
        with open(path + ".portal-tmp", "w", encoding="utf-8") as acf:
            acf.write(
                '"AppState"\n{\n'
                f'\t"appid"\t\t"{PROTON_APPID}"\n'
                '\t"Universe"\t\t"1"\n'
                f'\t"name"\t\t"{PROTON_NAME}"\n'
                f'\t"StateFlags"\t\t"{STATE_UPDATE_DUE}"\n'
                f'\t"installdir"\t\t"{PROTON_NAME}"\n'
                '}\n'
            )
        os.replace(path + ".portal-tmp", path)
        queued = True
    os.makedirs(os.path.dirname(marker), exist_ok=True)
    with open(marker, "w", encoding="utf-8"):
        pass
    return queued


def proton_ready(root):
    """Whether a game can use Proton. Steam has put the files in place before
    it marks the app as installed."""
    text = proton_manifest(root)
    flags = acf_value(text, "StateFlags") if text else None
    if flags and flags.isdigit() and not int(flags) & STATE_INSTALLED_BIT:
        return False
    return proton_installed(root)


def last_asked_for(game_id, pipe):
    """The last of the games started while the first one waited: `pipe` has
    their IDs. This empties it, so that they do not each wait again."""
    asked = b""
    while select.select([pipe], [], [], 0)[0]:
        data = os.read(pipe, 4096)
        if not data:
            break
        asked += data
    return next((line for line in reversed(asked.decode("ascii", "replace").split()) if line.isdigit()), game_id)


def play_when_ready(root, game_id, pipe):
    """Wait for Proton behind a window that says so, then start the game that
    asked for it. Runs outside the game's own process tree: Steam pauses
    downloads for as long as a game runs."""
    if not game_id.isdigit():
        return
    if proton_manifest(root) is None and not proton_installed(root):
        subprocess.run(["steam", f"steam://install/{PROTON_APPID}"], check=False)
    window = None
    if shutil.which("zenity"):
        # Steam shows how far the download is; its records do not.
        window = subprocess.Popen(
            ["zenity", "--progress", "--pulsate", "--title=Steam", "--width=440",
             "--text=Steam is downloading Proton, which runs Windows games.\n"
             "Your game starts by itself when it is ready."],
            stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
    ready = False
    # Without the pipe Steam was closed, and should stay closed. Without the
    # window someone cancelled, and the download is left to Steam.
    while os.path.exists(PLAY_LATER) and (window is None or window.poll() is None):
        ready = proton_ready(root)
        if ready:
            break
        time.sleep(2)
    if window is not None:
        window.terminate()
        window.wait()
    game_id = last_asked_for(game_id, pipe)
    if ready:
        subprocess.run(["steam", f"steam://rungameid/{game_id}"], check=False)


def main():
    if len(sys.argv) == 4 and sys.argv[1] == "--play-when-ready":
        play_when_ready(sys.argv[2], sys.argv[3], sys.stdin.fileno())
        return
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/.local/share/Steam")
    if queue_proton(root):
        print(f"portal-steam-compat: queued {PROTON_NAME}", file=sys.stderr)
    config_path = os.path.join(root, "config", "config.vdf")
    if not os.path.isfile(config_path):
        return
    games = dict(installed_x86_games(root))
    if games:
        added = add_mappings(config_path, games)
        if added:
            print(f"portal-steam-compat: mapped {added} x86 Linux game(s)", file=sys.stderr)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:  # never block Steam from starting
        print(f"portal-steam-compat: {error}", file=sys.stderr)
