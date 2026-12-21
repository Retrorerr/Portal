#!/usr/bin/env python3
"""Open the default KWallet at login, as kwallet-pam does on a native desktop.

Chromium, Electron (Claude, ChatGPT, VS Code) and KDE apps keep secrets in
KWallet. Without a wallet the first such app stops on KWallet's setup
wizard, and with a password-protected one every session asks for it. Portal
has no login password for kwallet-pam to reuse, so this helper does what
pam_kwallet5 does with it: it hands kwalletd the PBKDF2-SHA512 key of the
(empty) login password through pamOpen, which creates "kdewallet" on first
use and opens it silently afterwards. KWallet 6.32 (Arch) keeps wallets in
ksecretd and takes the key only when ksecretd starts with --pam-login, so
there the helper starts ksecretd that way instead. The wallet stays a normal encrypted
wallet; KWalletManager opens it with an empty password, and a user who sets
a real password there simply gets KWallet's usual prompt from then on.
"""

import contextlib
import hashlib
import os
import re
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path

WALLET = "kdewallet"
# kwallet's PBKDF2_SHA512_{SALTSIZE,KEYSIZE,ITERATIONS}, shared with kwallet-pam.
SALT_SIZE = 56
KEY_SIZE = 56
ITERATIONS = 50000
WALLET_DIR = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share")) / "kwalletd"


def wallet_salt():
    wallet = WALLET_DIR / f"{WALLET}.kwl"
    salt = WALLET_DIR / f"{WALLET}.salt"
    if salt.is_file() and salt.stat().st_size == SALT_SIZE:
        return salt.read_bytes()
    if wallet.exists():
        # A wallet without a PBKDF2 salt predates it or was made elsewhere;
        # leave it to KWallet's own prompt.
        return None
    WALLET_DIR.mkdir(parents=True, exist_ok=True)
    os.chmod(WALLET_DIR, 0o700)
    data = os.urandom(SALT_SIZE)
    fd = os.open(salt, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as out:
        out.write(data)
    return data


def first_use_defaults():
    # Skip the first-run wizard only while no wallet exists; never override
    # choices made later in System Settings.
    if (WALLET_DIR / f"{WALLET}.kwl").exists():
        return
    config = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "kwalletrc"
    text = config.read_text() if config.exists() else ""
    if "First Use" in text:
        return
    config.parent.mkdir(parents=True, exist_ok=True)
    with open(config, "a") as out:
        out.write(
            ("\n" if text and not text.endswith("\n") else "")
            + "[Wallet]\nDefault Wallet=kdewallet\nEnabled=true\nFirst Use=false\n"
        )


# busctl is part of the base desktop. Older runtime images acquire
# python3-gi asynchronously for IBus, after this autostart has run.
# Wallet creation must not depend on that background package repair.
BUS = ["busctl", "--user", "--timeout=60", "call", "org.kde.kwalletd6",
       "/modules/kwalletd6", "org.kde.KWallet"]


def wallet_open():
    opened = subprocess.run([*BUS, "isOpen", "s", WALLET], capture_output=True,
                            text=True, timeout=65)
    return opened.returncode == 0 and opened.stdout.strip() == "b true"


def collection_unlocked():
    # kwalletd6 is only a Secret Service client of ksecretd there, and its
    # isOpen counts client handles; the collection's lock state is the truth.
    locked = subprocess.run(["busctl", "--user", "--timeout=60", "get-property",
                             "org.freedesktop.secrets",
                             f"/org/freedesktop/secrets/collection/{WALLET}",
                             "org.freedesktop.Secret.Collection", "Locked"],
                            capture_output=True, text=True, timeout=65)
    return locked.returncode == 0 and locked.stdout.strip() == "b false"


def ksecretd_pids():
    pids = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        try:
            if (entry / "comm").read_text().strip() == "ksecretd":
                pids.append(int(entry.name))
        except OSError:
            pass
    return pids


def ksecretd_pam_open(key):
    """Start ksecretd the way kwallet-pam does since KWallet moved its
    backend out of kwalletd6 and dropped pamOpen from D-Bus (Arch).

    ksecretd reads the key from a pipe, then accepts one connection on a
    listening socket and reads environment lines from it before opening the
    wallet with the key. A D-Bus-activated instance that started first holds
    the wallet locked, so it is stopped and the PAM instance takes its place
    (it also asks D-Bus to replace the name).
    """
    ksecretd = shutil.which("ksecretd")
    if ksecretd is None:
        return False
    for pid in ksecretd_pids():
        with contextlib.suppress(ProcessLookupError):
            os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + 5
    while ksecretd_pids() and time.monotonic() < deadline:
        time.sleep(0.1)
    runtime = Path(os.environ.get("XDG_RUNTIME_DIR") or tempfile.gettempdir())
    path = runtime / f"portal-kwallet-{os.getpid()}.socket"
    with contextlib.suppress(FileNotFoundError):
        path.unlink()
    read_end, write_end = os.pipe()
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        listener.bind(str(path))
        listener.listen(1)
        environment = dict(os.environ, PAM_KWALLET5_LOGIN=str(path))
        subprocess.Popen([ksecretd, "--pam-login", str(read_end), str(listener.fileno())],
                         pass_fds=(read_end, listener.fileno()), env=environment,
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True)
        os.close(read_end)
        read_end = -1
        os.write(write_end, key)
        os.close(write_end)
        write_end = -1
        # The session environment already reached ksecretd through exec;
        # an empty stream ends its wait for startplasma's copy.
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
            client.settimeout(30)
            client.connect(str(path))
    finally:
        for fd in (read_end, write_end):
            if fd >= 0:
                os.close(fd)
        listener.close()
        with contextlib.suppress(FileNotFoundError):
            path.unlink()
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        if collection_unlocked():
            return True
        time.sleep(0.5)
    return False


def other_secret_service():
    """Whether another keyring (gnome-keyring, KeePassXC) already serves secrets."""
    owner = subprocess.run(["busctl", "--user", "--timeout=10", "status",
                            "org.freedesktop.secrets"],
                           capture_output=True, text=True, timeout=15)
    comm = re.search(r"^Comm=(.*)$", owner.stdout, re.MULTILINE)
    return owner.returncode == 0 and comm is not None and "secretd" not in comm[1] and "wallet" not in comm[1]


def main():
    if not (shutil.which("ksecretd") or shutil.which("kwalletd6")):
        return 0
    try:
        if other_secret_service():
            return 0
    except (OSError, subprocess.TimeoutExpired):
        pass
    first_use_defaults()
    salt = wallet_salt()
    if salt is None:
        return 0
    key = hashlib.pbkdf2_hmac("sha512", b"", salt, ITERATIONS, KEY_SIZE)
    try:
        result = subprocess.run([*BUS, "pamOpen", "sayi", WALLET, str(len(key)),
                                 *map(str, key), "0"], capture_output=True, text=True, timeout=65)
        if result.returncode and ("No such method" in result.stderr or "UnknownMethod" in result.stderr):
            # No pamOpen method on kwalletd6: newer KWallet keeps wallets in
            # ksecretd, which only takes a login key at its own start.
            opened = collection_unlocked() or ksecretd_pam_open(key)
        elif result.returncode:
            print(f"portal-kwallet-unlock: {result.stderr.strip()}", file=sys.stderr)
            return 0
        else:
            # pamOpen has no D-Bus return value. A successful method call
            # alone does not prove that the wallet opened.
            opened = wallet_open()
        if not opened:
            print("portal-kwallet-unlock: wallet remains locked; keeping its password and settings", file=sys.stderr)
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"portal-kwallet-unlock: {type(error).__name__}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
