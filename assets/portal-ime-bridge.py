#!/usr/bin/env python3
"""
Portal IME Bridge for KWin 6.x and Hyprland.
- Under KWin (WAYLAND_SOCKET set): speaks zwp_input_method_v1.
- Under Hyprland (WAYLAND_DISPLAY): speaks zwp_input_method_v2 plus
  zwp_virtual_keyboard_v1 for BackSpace and Return.
Relays text field activate/deactivate events to /tmp/portal-ime-events.fifo.
Reads text commit and delete commands from /tmp/portal-ime-commands.fifo and
forwards them directly into the focused guest Wayland client.

Deletes are BackSpace keys only. KWin turns delete_surrounding_text into a
text-input-v3 delete that Qt clients (LibreOffice, verified) ignore while GTK
and Chromium apply it, so sending both double-deleted there. Qt in turn
applies a forwarded key after text-input events that arrive behind it in the
same burst, so text following a key waits KEY_SETTLE_S before going out.
"""
import array
import base64
import os
import select
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

EVENTS_FIFO = "/tmp/portal-ime-events.fifo"
COMMANDS_FIFO = "/tmp/portal-ime-commands.fifo"
LEGACY_FIFO = "/tmp/portal-ime.fifo"
# Verified on LibreOffice: a BackSpace keysym and the commit right behind it
# reorder; spaced by human typing intervals they do not.
KEY_SETTLE_S = 0.06

# Only static event categories may reach diagnostics. Never log commands,
# key values, client data or exceptions (which may contain decoded input).
def log(event):
    if os.environ.get("PORTAL_IME_DEBUG") == "1":
        print(f"[{time.monotonic():.3f}] {event}", file=sys.stderr)


def notify_portal(active, token, private=None):
    kind = "PRIVATE" if private is not None else ("ACTIVATE" if active else "DEACTIVATE")
    val = f"{kind}:wayland:{token}:{int(bool(private))}\n".encode()
    legacy_val = b"1\n" if active else b"0\n"

    # Write to both the events FIFO and legacy FIFO for compatibility
    for path, payload in ((EVENTS_FIFO, val), (LEGACY_FIFO, legacy_val)):
        try:
            fd = os.open(path, os.O_RDWR | os.O_NONBLOCK)
            try:
                os.write(fd, payload)
                log("Notified Portal")
            finally:
                os.close(fd)
        except Exception:
            log("Could not write to FIFO")


def set_tablet_mode(mode: str):
    """Follow Android's input devices: tablet mode without a keyboard or pointer.

    This bridge runs inside the Plasma session, so kwriteconfig6 writes this
    user's kwinrc and --notify tells KWin (and Plasma) to apply it now.
    """
    if mode not in ("on", "off"):
        log("Ignoring invalid tablet mode")
        return
    try:
        # Rare (accessory hotplug) and quick; waiting also reaps the child.
        subprocess.run(
            ["kwriteconfig6", "--file", "kwinrc", "--group", "Input",
             "--key", "TabletMode", mode, "--notify"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, timeout=5, check=True,
        )
        log("Tablet mode set")
    except Exception:
        log("Failed to set tablet mode")


# Minimal XKB keymap for zwp_virtual_keyboard_v1 covering BackSpace (evdev 14,
# XKB 22) and Return (evdev 28, XKB 36).
MINIMAL_XKB_KEYMAP = (
    b'xkb_keymap {\n'
    b'  xkb_keycodes "(unnamed)" {\n'
    b'    minimum = 8;\n'
    b'    maximum = 255;\n'
    b'    <BKSP> = 22;\n'
    b'    <RTRN> = 36;\n'
    b'  };\n'
    b'  xkb_types "(unnamed)" {\n'
    b'    virtual_modifiers NumLock;\n'
    b'    type "ONE_LEVEL" {\n'
    b'      modifiers = none;\n'
    b'      level_name[Level1] = "Any";\n'
    b'    };\n'
    b'  };\n'
    b'  xkb_compatibility "(unnamed)" {\n'
    b'    interpret Any+AnyOf(all) { action = SetMods(modifiers=modMapMods,clearLocks); };\n'
    b'  };\n'
    b'  xkb_symbols "(unnamed)" {\n'
    # Shells show the active layout by this name.
    b'    name[Group1] = "English (US)";\n'
    b'    key <BKSP> { [ BackSpace ] };\n'
    b'    key <RTRN> { [ Return ] };\n'
    b'  };\n'
    b'};\n\0'
)


def wl_string(value: str) -> bytes:
    utf8_bytes = value.encode("utf-8")
    str_len = len(utf8_bytes) + 1  # include null terminator
    pad_len = ((str_len + 3) // 4) * 4
    return struct.pack("<I", str_len) + utf8_bytes + b"\0" * (pad_len - len(utf8_bytes))


def bind_global(s: socket.socket, global_name: int, iface: str, version: int, new_id: int):
    iface_bytes = iface.encode("utf-8") + b"\0"
    pad_bytes = b"\0" * (((len(iface_bytes) + 3) // 4) * 4 - len(iface_bytes))
    body = (
        struct.pack("<II", global_name, len(iface_bytes))
        + iface_bytes
        + pad_bytes
        + struct.pack("<II", version, new_id)
    )
    req_size = 8 + len(body)
    s.sendall(struct.pack("<II", 2, (req_size << 16) | 0) + body)


def open_command_fifo():
    for path in (EVENTS_FIFO, COMMANDS_FIFO, LEGACY_FIFO):
        try:
            if not os.path.exists(path):
                os.mkfifo(path, 0o666)
            os.chmod(path, 0o666)
        except Exception:
            pass
    try:
        fd = os.open(COMMANDS_FIFO, os.O_RDWR | os.O_NONBLOCK)
        log("Opened command FIFO")
        return fd
    except Exception:
        log("Failed to open command FIFO")
        return None


def connect_wayland_display() -> socket.socket:
    display = os.environ.get("WAYLAND_DISPLAY")
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if not display:
        log("No WAYLAND_SOCKET or WAYLAND_DISPLAY provided")
        sys.exit(1)
    path = display if display.startswith("/") else os.path.join(runtime, display)
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    for _ in range(40):
        try:
            s.connect(path)
            return s
        except OSError:
            time.sleep(0.05)
    log("Failed to connect to WAYLAND_DISPLAY")
    sys.exit(1)


def run_v2():
    s = connect_wayland_display()
    log("portal-ime-bridge started with WAYLAND_DISPLAY (v2)")
    cmd_fd = open_command_fifo()

    # 1. wl_display.get_registry(new_id=2) and wl_display.sync(new_id=3)
    s.sendall(struct.pack("<III", 1, (12 << 16) | 1, 2))
    s.sendall(struct.pack("<III", 1, (12 << 16) | 0, 3))

    seat_global = None
    im_mgr_global = None
    vk_mgr_global = None
    seat_id = 4
    im_mgr_id = 5
    im_id = 6
    vk_mgr_id = 7
    vk_id = 8
    ready_sync_id = 9
    vk_ready = False
    ready_file = os.environ.get("PORTAL_IME_READY_FILE", "")

    active = False
    pending_active = None
    saw_deactivate = False
    pending_private = None
    serial = 0
    current_preedit = ""
    last_key_time = 0.0
    wayland_buf = b""
    token = 0
    cmd_buf = b""

    def settle():
        wait = last_key_time + KEY_SETTLE_S - time.monotonic()
        if wait > 0:
            time.sleep(wait)

    def send_im_commit():
        body = struct.pack("<I", serial)
        s.sendall(struct.pack("<II", im_id, (12 << 16) | 3) + body)

    def send_preedit(text: str):
        nonlocal current_preedit
        if not active:
            return
        settle()
        try:
            cursor = len(text.encode("utf-8"))
            # Opcode 1: set_preedit_string(text, cursor_begin, cursor_end)
            body = wl_string(text) + struct.pack("<ii", cursor, cursor)
            s.sendall(struct.pack("<II", im_id, ((8 + len(body)) << 16) | 1) + body)
            send_im_commit()
            current_preedit = text
            log("Sent v2 preedit_string")
        except Exception:
            log("Failed to send v2 preedit_string")

    def send_commit_string(text: str):
        nonlocal current_preedit
        if not active:
            log("Warning: commit_string requested with no active v2 context")
            return
        settle()
        try:
            # Opcode 0: commit_string(text) + Opcode 3: commit(serial)
            # Omitting set_preedit_string clears any active preedit atomically.
            body = wl_string(text)
            s.sendall(struct.pack("<II", im_id, ((8 + len(body)) << 16) | 0) + body)
            send_im_commit()
            current_preedit = ""
            log("Sent v2 commit_string")
        except Exception:
            log("Failed to send v2 commit_string")

    def send_vkey(evdev_code: int):
        nonlocal last_key_time
        if not vk_ready:
            log("Warning: virtual keyboard unavailable")
            return
        try:
            now_ms = int(time.monotonic() * 1000) & 0xFFFFFFFF
            # Opcode 1 on zwp_virtual_keyboard_v1: key(time, key, state)
            press = struct.pack("<IIIII", vk_id, (20 << 16) | 1, now_ms, evdev_code, 1)
            rel = struct.pack("<IIIII", vk_id, (20 << 16) | 1, (now_ms + 10) & 0xFFFFFFFF, evdev_code, 0)
            s.sendall(press + rel)
            last_key_time = time.monotonic()
            log("Sent v2 virtual key")
        except Exception:
            log("Failed to send v2 virtual key")

    def send_enter():
        send_vkey(28)  # KEY_ENTER

    def send_delete(count: int):
        if not active:
            return
        if current_preedit:
            send_preedit("")
        for _ in range(count):
            send_vkey(14)  # KEY_BACKSPACE

    def setup_virtual_keyboard():
        nonlocal vk_ready
        if vk_mgr_global is None or seat_global is None:
            return
        bind_global(s, vk_mgr_global, "zwp_virtual_keyboard_manager_v1", 1, vk_mgr_id)
        # Opcode 0: create_virtual_keyboard(seat, id)
        s.sendall(struct.pack("<IIII", vk_mgr_id, (16 << 16) | 0, seat_id, vk_id))
        with tempfile.TemporaryFile() as tmp:
            tmp.write(MINIMAL_XKB_KEYMAP)
            tmp.flush()
            tmp.seek(0)
            # Opcode 0: keymap(format=1, fd via SCM_RIGHTS, size)
            msg = struct.pack("<IIII", vk_id, (16 << 16) | 0, 1, len(MINIMAL_XKB_KEYMAP))
            s.sendmsg([msg], [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [tmp.fileno()]))])
        vk_ready = True
        log("Initialized zwp_virtual_keyboard_v1")

    def process_command(line: str):
        line = line.strip()
        if not line or line.startswith("TABLET_MODE:"):
            return
        prefix, _, line = line.partition(":")
        if not active or prefix != f"@{token}" or len(line) > 4050:
            return
        log("v2 command")
        if line == "ENTER" or line.startswith("ENTER:"):
            send_enter()
        elif line.startswith("COMMIT:"):
            try:
                text = base64.b64decode(line[7:]).decode("utf-8", errors="ignore")
                if text == "\n" or text == "\r\n":
                    send_enter()
                else:
                    send_commit_string(text)
            except Exception:
                log("Failed to decode COMMIT payload")
        elif line.startswith("DELETE:"):
            try:
                count = int(line[7:])
            except Exception:
                count = 1
            send_delete(count)
        elif line.startswith("PREEDIT:"):
            try:
                send_preedit(base64.b64decode(line[8:]).decode("utf-8", errors="ignore"))
            except Exception:
                log("Failed to decode PREEDIT payload")
        elif line == "FLUSH":
            if current_preedit:
                send_commit_string(current_preedit)
        else:
            log("Unknown v2 command")

    poll_fds = [s]
    if cmd_fd is not None:
        poll_fds.append(cmd_fd)

    try:
        while True:
            try:
                rlist, _, _ = select.select(poll_fds, [], [])
            except Exception:
                log("select error")
                break

            if s in rlist:
                try:
                    data = s.recv(4096)
                except Exception:
                    log("recv error")
                    break
                if not data:
                    log("EOF on WAYLAND_DISPLAY")
                    break
                wayland_buf += data
                while len(wayland_buf) >= 8:
                    obj_id, size_opcode = struct.unpack("<II", wayland_buf[:8])
                    size = size_opcode >> 16
                    opcode = size_opcode & 0xFFFF
                    if size < 8 or len(wayland_buf) < size:
                        break
                    msg_body = wayland_buf[8:size]
                    wayland_buf = wayland_buf[size:]

                    if obj_id == 1 and opcode == 0:
                        log("Wayland display error")
                        return
                    elif obj_id == 2 and opcode == 0:  # wl_registry.global
                        name = struct.unpack("<I", msg_body[:4])[0]
                        str_len = struct.unpack("<I", msg_body[4:8])[0]
                        iface_name = msg_body[8 : 8 + str_len - 1].decode("utf-8", errors="ignore")
                        if iface_name == "wl_seat" and seat_global is None:
                            seat_global = name
                        elif iface_name == "zwp_input_method_manager_v2" and im_mgr_global is None:
                            im_mgr_global = name
                        elif iface_name == "zwp_virtual_keyboard_manager_v1" and vk_mgr_global is None:
                            vk_mgr_global = name
                    elif obj_id == 3 and opcode == 0:  # wl_callback.done
                        if seat_global is None or im_mgr_global is None:
                            log("Required input-method-v2 globals missing")
                            return
                        bind_global(s, seat_global, "wl_seat", 1, seat_id)
                        bind_global(s, im_mgr_global, "zwp_input_method_manager_v2", 1, im_mgr_id)
                        # Opcode 0: get_input_method(seat, input_method)
                        s.sendall(struct.pack("<IIII", im_mgr_id, (16 << 16) | 0, seat_id, im_id))
                        setup_virtual_keyboard()
                        # Round-trip so a compositor rejection (unavailable) arrives before readiness.
                        s.sendall(struct.pack("<III", 1, (12 << 16) | 0, ready_sync_id))
                        log("Bound zwp_input_method_v2")
                    elif obj_id == ready_sync_id and opcode == 0:  # wl_callback.done
                        if ready_file:
                            try:
                                tmp = ready_file + ".tmp"
                                with open(tmp, "wb") as marker:
                                    marker.write(b"1\n")
                                os.replace(tmp, ready_file)
                            except OSError:
                                log("Failed to write IME readiness marker")
                    elif obj_id == im_id:
                        if opcode == 0:  # activate
                            pending_active = True
                        elif opcode == 1:  # deactivate
                            saw_deactivate = True
                            pending_active = False
                        elif opcode == 4:  # content_type(hint, purpose)
                            hint, purpose = struct.unpack("<II", msg_body[:8])
                            # text-input-v3: password(8), pin(9), hidden_text(0x20), sensitive_data(0x40)
                            pending_private = purpose in (8, 9) or bool(hint & 0x60)
                        elif opcode == 5:  # done
                            serial = (serial + 1) & 0xFFFFFFFF
                            if pending_active is True:
                                if not active or saw_deactivate:
                                    active = True
                                    current_preedit = ""
                                    token = max(token + 1, time.monotonic_ns())
                                    log("IME v2 ACTIVATE")
                                    notify_portal(True, token)
                                    if pending_private:
                                        notify_portal(True, token, True)
                                elif pending_private is not None:
                                    notify_portal(True, token, pending_private)
                            elif pending_active is False:
                                if active:
                                    active = False
                                    current_preedit = ""
                                    log("IME v2 DEACTIVATE")
                                    notify_portal(False, token)
                            elif active and pending_private is not None:
                                notify_portal(True, token, pending_private)
                            pending_active = None
                            saw_deactivate = False
                            pending_private = None
                        elif opcode == 6:  # unavailable
                            log("zwp_input_method_v2 unavailable")
                            return

            if cmd_fd is not None and cmd_fd in rlist:
                try:
                    chunk = os.read(cmd_fd, 4096)
                    if chunk:
                        cmd_buf += chunk
                        while b"\n" in cmd_buf:
                            raw_line, cmd_buf = cmd_buf.split(b"\n", 1)
                            process_command(raw_line.decode("utf-8", errors="ignore"))
                        if len(cmd_buf) > 4096:
                            cmd_buf = b""
                except Exception:
                    log("cmd_fd read error")
    finally:
        if active:
            notify_portal(False, token)


def main():
    sock_fd_str = os.environ.get("WAYLAND_SOCKET")
    if not sock_fd_str:
        run_v2()
        return

    try:
        sock_fd = int(sock_fd_str)
        s = socket.fromfd(sock_fd, socket.AF_UNIX, socket.SOCK_STREAM)
    except Exception:
        log("Failed to wrap WAYLAND_SOCKET")
        sys.exit(1)

    log("portal-ime-bridge started with WAYLAND_SOCKET")
    cmd_fd = open_command_fifo()

    # 1. Send get_registry on wl_display (id=1, opcode=1, size=12, new_id=2)
    s.sendall(struct.pack("<III", 1, (12 << 16) | 1, 2))
    # 2. Send sync on wl_display (id=1, opcode=0, size=12, new_id=3)
    s.sendall(struct.pack("<III", 1, (12 << 16) | 0, 3))
    log("Sent get_registry(id=2) and sync(id=3)")

    im_global_name = None
    im_obj_id = 4
    active_context_id = None
    latest_serial = 0
    current_preedit = ""
    last_key_time = 0.0
    wayland_buf = b""
    token = 0
    cmd_buf = b""

    def on_terminate(_signum, _frame):
        # KWin stops this bridge when the user picks another input method, and
        # starts that one only after this process has exited.
        if active_context_id is not None:
            notify_portal(False, token)
        try:
            subprocess.run(
                ["bash", "-c", ". /usr/local/lib/portal/input-method-choice.sh && portal_release_ibus"],
                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL, timeout=5,
            )
        except Exception:
            log("Could not release IBus")
        os._exit(0)

    signal.signal(signal.SIGTERM, on_terminate)

    def settle():
        wait = last_key_time + KEY_SETTLE_S - time.monotonic()
        if wait > 0:
            time.sleep(wait)

    def wl_string(value: str) -> bytes:
        utf8_bytes = value.encode("utf-8")
        str_len = len(utf8_bytes) + 1  # include null terminator
        pad_len = ((str_len + 3) // 4) * 4
        return struct.pack("<I", str_len) + utf8_bytes + b"\0" * (pad_len - len(utf8_bytes))

    def send_preedit(text: str):
        # The word Android is still composing. commit=text makes KWin commit it
        # if focus moves or the user taps into the window before Android does.
        nonlocal current_preedit
        if active_context_id is None:
            return
        settle()
        try:
            # Opcode 4: preedit_cursor(index) applies to the next preedit_string.
            body = struct.pack("<i", len(text.encode("utf-8")))
            s.sendall(struct.pack("<II", active_context_id, ((8 + len(body)) << 16) | 4) + body)
            # Opcode 2: preedit_string(serial, text, commit)
            body = struct.pack("<I", latest_serial) + wl_string(text) + wl_string(text)
            s.sendall(struct.pack("<II", active_context_id, ((8 + len(body)) << 16) | 2) + body)
            current_preedit = text
            log("Sent preedit_string")
        except Exception:
            log("Failed to send preedit_string")

    def send_commit_string(text: str):
        nonlocal active_context_id, latest_serial, s, current_preedit
        if active_context_id is None:
            log("Warning: commit_string requested with no active context")
            return
        settle()
        try:
            utf8_bytes = text.encode("utf-8")
            str_len = len(utf8_bytes) + 1  # include null terminator
            pad_len = ((str_len + 3) // 4) * 4
            padded_str = utf8_bytes + b"\0" * (pad_len - len(utf8_bytes))
            body = struct.pack("<II", latest_serial, str_len) + padded_str
            req_size = 8 + len(body)
            # Opcode 1 on active_context_id: commit_string(serial, text)
            msg = struct.pack("<II", active_context_id, (req_size << 16) | 1) + body
            s.sendall(msg)
            # KWin replaces the preedit with the commit in one text-input frame.
            current_preedit = ""
            log("Sent commit_string")
        except Exception:
            log("Failed to send commit_string")

    def send_keysym(sym: int):
        nonlocal active_context_id, latest_serial, s, last_key_time
        if active_context_id is None:
            log("Warning: keysym requested with no active context")
            return
        try:
            now_ms = int(time.time() * 1000) & 0xFFFFFFFF
            # state = 1 (pressed)
            k_body_press = struct.pack("<IIIII", latest_serial, now_ms, sym, 1, 0)
            k_msg_press = struct.pack("<II", active_context_id, (28 << 16) | 8) + k_body_press
            s.sendall(k_msg_press)
            # state = 0 (released)
            k_body_rel = struct.pack("<IIIII", latest_serial, (now_ms + 10) & 0xFFFFFFFF, sym, 0, 0)
            k_msg_rel = struct.pack("<II", active_context_id, (28 << 16) | 8) + k_body_rel
            s.sendall(k_msg_rel)
            last_key_time = time.monotonic()
            log("Sent keysym")
        except Exception:
            log("Failed to send keysym")

    def send_enter():
        # XKB_KEY_Return is 0xff0d
        send_keysym(0xff0d)

    def send_delete(count: int):
        if active_context_id is None:
            log("Warning: delete requested with no active context")
            return
        if current_preedit:
            send_preedit("")
        for _ in range(count):
            send_keysym(0xff08)  # XKB_KEY_BackSpace

    def process_command(line: str):
        line = line.strip()
        if not line:
            return
        if not line.startswith("TABLET_MODE:"):
            prefix, _, line = line.partition(":")
            if not active_context_id or prefix != f"@{token}" or len(line) > 4050:
                return
        log("command")
        if line == "ENTER" or line.startswith("ENTER:"):
            send_enter()
        elif line.startswith("COMMIT:"):
            b64_data = line[7:]
            try:
                raw_bytes = base64.b64decode(b64_data)
                text = raw_bytes.decode("utf-8", errors="ignore")
                if text == "\n" or text == "\r\n":
                    send_enter()
                else:
                    send_commit_string(text)
            except Exception:
                log("Failed to decode COMMIT payload")
        elif line.startswith("DELETE:"):
            try:
                count = int(line[7:])
            except Exception:
                count = 1
            send_delete(count)
        elif line.startswith("PREEDIT:"):
            try:
                send_preedit(base64.b64decode(line[8:]).decode("utf-8", errors="ignore"))
            except Exception:
                log("Failed to decode PREEDIT payload")
        elif line == "FLUSH":
            # Android dropped its composing state while the field kept focus.
            if current_preedit:
                send_commit_string(current_preedit)
        elif line.startswith("TABLET_MODE:"):
            set_tablet_mode(line[12:])
        else:
            log("Unknown command")

    poll_fds = [s]
    if cmd_fd is not None:
        poll_fds.append(cmd_fd)

    while True:
        try:
            rlist, _, _ = select.select(poll_fds, [], [])
        except Exception:
            log("select error")
            break

        # Handle Wayland events from KWin
        if s in rlist:
            try:
                data = s.recv(4096)
            except Exception:
                log("recv error")
                break

            if not data:
                log("EOF on WAYLAND_SOCKET from KWin")
                break

            wayland_buf += data

            while len(wayland_buf) >= 8:
                obj_id, size_opcode = struct.unpack("<II", wayland_buf[:8])
                size = size_opcode >> 16
                opcode = size_opcode & 0xFFFF
                if len(wayland_buf) < size:
                    break
                msg_body = wayland_buf[8:size]
                wayland_buf = wayland_buf[size:]

                if obj_id == 2:  # wl_registry
                    if opcode == 0:  # global(name, interface, version)
                        name = struct.unpack("<I", msg_body[:4])[0]
                        str_len = struct.unpack("<I", msg_body[4:8])[0]
                        pad_len = ((str_len + 3) // 4) * 4
                        iface_name = msg_body[8 : 8 + str_len - 1].decode("utf-8", errors="ignore")
                        version = struct.unpack("<I", msg_body[8 + pad_len : 12 + pad_len])[0]
                        if iface_name == "zwp_input_method_v1":
                            im_global_name = name
                            log("Found zwp_input_method_v1 name")
                elif obj_id == 3:  # wl_callback
                    if opcode == 0:  # done
                        log("Sync completed by KWin")
                        if im_global_name is not None:
                            iface_bytes = b"zwp_input_method_v1\0"
                            pad_bytes = b"\0" * (((len(iface_bytes) + 3) // 4) * 4 - len(iface_bytes))
                            body = (
                                struct.pack("<II", im_global_name, len(iface_bytes))
                                + iface_bytes
                                + pad_bytes
                                + struct.pack("<II", 1, im_obj_id)
                            )
                            req_size = 8 + len(body)
                            s.sendall(struct.pack("<II", 2, (req_size << 16) | 0) + body)
                            log("Sent bind zwp_input_method_v1 obj_id")
                        else:
                            log("zwp_input_method_v1 was not advertised by KWin!")
                elif obj_id == im_obj_id:
                    if opcode == 0:  # activate(new_id<zwp_input_method_context_v1>)
                        context_id = struct.unpack("<I", msg_body[:4])[0]
                        active_context_id = context_id
                        # A preedit of the previous field (whose deactivate may
                        # come later and is then skipped) must not land here.
                        current_preedit = ""
                        log("KWin ACTIVATE")
                        token = time.monotonic_ns()
                        notify_portal(True, token)
                    elif opcode == 1:  # deactivate(object<zwp_input_method_context_v1>)
                        context_id = struct.unpack("<I", msg_body[:4])[0]
                        log("KWin DEACTIVATE")
                        if active_context_id is not None and context_id != active_context_id:
                            # A late deactivate of a replaced context must not
                            # drop the field that has focus now.
                            continue
                        active_context_id = None
                        # KWin commits a pending preedit itself on focus changes.
                        current_preedit = ""
                        notify_portal(False, token)
                elif active_context_id is not None and obj_id == active_context_id:
                    # zwp_input_method_context_v1 events:
                    # 0: surrounding_text(text, cursor, anchor)
                    # 1: reset
                    # 2: content_type(hint, purpose)
                    # 3: invoke_action(button, index)
                    # 4: commit_state(serial)
                    # 5: preferred_language(language)
                    if opcode == 1:  # reset: KWin committed or dropped the preedit
                        current_preedit = ""
                    elif opcode == 2:
                        hint, purpose = struct.unpack("<II", msg_body[:8])
                        # text-input-v1 password, hidden text or sensitive data.
                        notify_portal(True, token, purpose == 8 or bool(hint & 0xc0))
                    elif opcode == 4:  # commit_state
                        latest_serial = struct.unpack("<I", msg_body[:4])[0]
                        log("Updated latest_serial")

        # Handle Portal command FIFO
        if cmd_fd is not None and cmd_fd in rlist:
            try:
                chunk = os.read(cmd_fd, 4096)
                if chunk:
                    cmd_buf += chunk
                    while b"\n" in cmd_buf:
                        raw_line, cmd_buf = cmd_buf.split(b"\n", 1)
                        process_command(raw_line.decode("utf-8", errors="ignore"))
                    if len(cmd_buf) > 4096:
                        cmd_buf = b""
            except Exception:
                log("cmd_fd read error")

if __name__ == "__main__":
    main()
