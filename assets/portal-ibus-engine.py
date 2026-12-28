#!/usr/bin/env python3
"""
Portal IBus engine: X11/GTK input-method bridge to the Android IME.

GTK3/X11 apps with GTK_IM_MODULE=ibus (Chromium/CEF/Electron on X11, GTK,
Qt XCB) open an IBus input context per editable widget. This engine receives
the real editable-focus lifecycle (FocusIn/FocusOut) and delivers host commits
arriving on /tmp/portal-ime-engine.fifo into the client.

Delivery, per what every IBus client implements:
  text       CommitText (the IM context's commit signal; any language)
  BackSpace  a real key press, asked of the host (KEY:14:<n> on the events
  Return     FIFO, KEY:28:1), which types it through the compositor
ForwardKeyEvent and DeleteSurroundingText are not used: GTK turns a forwarded
key into a synthetic GdkEvent that Chromium/CEF (Steam) ignore, and Chromium
ignores DeleteSurroundingText from IBus, so text, deletes and Enter vanished
there. Host commands run strictly in order: text after a key request waits
until the key has passed through this engine's ProcessKeyEvent (or a short
timeout), so a correction's "delete 3, type the" cannot land as "the" then
three deletes.

Host protocol on the command FIFO (same vocabulary as portal-ime-bridge):
  COMMIT:<base64 utf-8>   commit text (UTF-8, any language; "\n" = Return)
  DELETE:<n>              delete n chars before cursor
  ENTER                   Return key press+release
  PREEDIT:<base64 utf-8>  update preedit (empty hides): the word Android is
                          composing; committed by IBus on focus-out/reset
  FLUSH                   commit the current preedit
  SYNC:<number>           answer SYNCED:ibus:<token>:<number> on the events
                          FIFO once everything before it is with the client

Focus is reported to the host on /tmp/portal-ime-events.fifo
(ACTIVATE:ibus/DEACTIVATE:ibus), reusing the existing Portal IME show/hide
path. The :ibus tag keeps this focus separate from the Wayland bridge's, so
a focus hop between an X11 and a Wayland field cannot race the keyboard off.
FIELD, AROUND and RESET lines describe the focused field; portal-ime-bridge
lists them.

Physical keys always pass through (ProcessKeyEvent returns False), so an
attached hardware keyboard keeps working and IBus never swallows typing.
"""
import base64
import os
import select
import signal
import sys
import threading
import time

ENGINE_FIFO = "/tmp/portal-ime-engine.fifo"
EVENTS_FIFO = "/tmp/portal-ime-events.fifo"

# Only static event categories may reach diagnostics. Never log commands,
# key values, client data or exceptions (which may contain decoded input).
def log(event):
    if os.environ.get("PORTAL_IME_DEBUG") == "1":
        print(f"[{time.monotonic():.3f}] {event}", file=sys.stderr)


def write_events(val):
    try:
        fd = os.open(EVENTS_FIFO, os.O_RDWR | os.O_NONBLOCK)
        try:
            os.write(fd, val)
            log("Notified Portal")
        finally:
            os.close(fd)
        return True
    except Exception as e:
        log("Could not write events FIFO")
        return False


def notify_portal(active, token=0, private=False):
    kind = "ACTIVATE" if active else "DEACTIVATE"
    write_events(f"{kind}:ibus:{token}:{int(private)}\n".encode())


# Host key requests: evdev code -> the keysyms its press arrives as.
KEY_BACKSPACE = 14
KEY_ENTER = 28
KEY_SYMS = {KEY_BACKSPACE: (0xFF08,), KEY_ENTER: (0xFF0D, 0xFF8D)}
MAX_KEYS_PER_REQUEST = 64
# How long text waits for a requested key to come back through
# ProcessKeyEvent before going anyway (a client that does not route keys
# through IBus), and how long it waits after the last one so the client has
# applied it: the engine sees a key before the client handles it.
KEY_TIMEOUT_MS = 400
KEY_SETTLE_MS = 40


# Limits keep an AROUND line inside one atomic FIFO write.
AROUND_BEFORE = 240
AROUND_AFTER = 80
# A client sends the surrounding text and the purpose of a new field in no
# fixed order; text waits this long so that a password is known as one.
FOCUS_HOLD_S = 0.1
# IBus.InputPurpose and IBus.InputHints, which are numbered unlike Wayland's.
KINDS = {2: "number", 3: "number", 4: "phone", 5: "url", 6: "email", 7: "name",
         8: "password", 9: "password", 10: "terminal"}
HINT_SPELLCHECK = 1 << 0
HINT_NO_SPELLCHECK = 1 << 1
HINT_LOWERCASE = 1 << 3
HINT_UPPERCASE_CHARS = 1 << 4
HINT_UPPERCASE_WORDS = 1 << 5
HINT_PRIVATE = 1 << 11


def field_kind(purpose):
    return KINDS.get(purpose, "text")


def field_flags(hints):
    """A client that sends no hints says nothing about them. IBus has no hint
    for a field with several lines."""
    flags = []
    if hints & HINT_NO_SPELLCHECK and not hints & HINT_SPELLCHECK:
        flags.append("nocorrect")
    if hints & HINT_LOWERCASE:
        flags.append("nocaps")
    if hints & HINT_UPPERCASE_CHARS:
        flags.append("uppercase")
    if hints & HINT_UPPERCASE_WORDS:
        flags.append("titlecase")
    return ",".join(flags)


def is_private(purpose, hints):
    return field_kind(purpose) == "password" or bool(hints & HINT_PRIVATE)


def text_around(text, cursor, anchor):
    """(selected, before, after) for text with character offsets. A selection
    belongs to neither side: typing replaces it."""
    start, end = sorted((min(cursor, len(text)), min(anchor, len(text))))
    return start != end, text[:start][-AROUND_BEFORE:], text[end:][:AROUND_AFTER]


def around_fields(text, cursor, anchor):
    selected, before, after = text_around(text, cursor, anchor)
    encoded = (base64.b64encode(part.encode("utf-8", errors="ignore")).decode()
               for part in (before, after))
    return ":".join((str(int(selected)), *encoded))


def main():
    from gi import require_version
    require_version('IBus', '1.0')
    from gi.repository import IBus, GLib, GObject

    IBus.init()

    class PortalEngine(IBus.EngineSimple):
        __gtype_name__ = 'PortalEngine'
        _bus_connection = None
        _next_path = "/org/freedesktop/IBus/Engine/Portal/0"

        def __init__(self):
            # has_focus_id: modern FocusIn(object_path, client) variant.
            super().__init__(connection=PortalEngine._bus_connection,
                             object_path=PortalEngine._next_path,
                             has_focus_id=True)
            self.private = False
            self.token = 0
            self.focused = False
            self.preedit = ""
            self.field = "text:"
            self.sent_field = None
            self.sent_around = None
            self.held_around = None
            self.focus_time = 0.0

        # --- what Portal's keyboard wants to know about the field ---
        def report_field(self):
            if self.focused and self.field != self.sent_field:
                self.sent_field = self.field
                write_events(f"FIELD:ibus:{self.token}:{self.field}\n".encode())

        def report_around(self, token=None):
            # As a timer, only for the field that started it.
            around, self.held_around = self.held_around, None
            if (self.focused and token in (None, self.token) and not self.private
                    and around is not None):
                fields = around_fields(*around)
                if fields != self.sent_around:
                    self.sent_around = fields
                    write_events(f"AROUND:ibus:{self.token}:{fields}\n".encode())
            return False

        def do_set_surrounding_text(self, text, cursor_pos, anchor_pos):
            try:
                IBus.EngineSimple.do_set_surrounding_text(self, text, cursor_pos, anchor_pos)
            except Exception:
                log("Surrounding text not kept")
            if not self.focused:
                return
            waiting = self.held_around is not None
            self.held_around = (text.get_text(), cursor_pos, anchor_pos)
            left = self.focus_time + FOCUS_HOLD_S - time.monotonic()
            if left <= 0:
                self.report_around()
            elif not waiting:
                GLib.timeout_add(int(left * 1000) + 1, self.report_around, self.token)

        def do_focus_in(self):
            self.do_focus_in_id('', '')

        def do_focus_in_id(self, object_path, client):
            # The daemon also emits probe FocusIns ('fake' = focus where input
            # is impossible, '' = warmup) that must not steal focus state or
            # summon the keyboard: only a real client context arms commits.
            if client in ('fake', ''):
                # With IBus's shared engine a real context losing focus
                # arrives as this FocusIn, not FocusOut (Chromium/Steam blur
                # the editable on every click elsewhere). Keeping the old
                # focus made every tap summon the keyboard.
                if self.focused:
                    log("FocusIn probe")
                    self.do_focus_out()
                else:
                    log("FocusIn probe ignored")
                return
            log("FocusIn")
            self.focused = True
            self.focus_client = client
            self.preedit = ""
            self.token = time.monotonic_ns()
            self.focus_time = time.monotonic()
            self.sent_field = None
            self.sent_around = None
            self.held_around = None
            notify_portal(True, self.token, self.private)
            self.report_field()
            try:
                # Asking once makes the client send it from now on.
                self.get_surrounding_text()
            except Exception:
                log("No surrounding text")

        def do_focus_out(self):
            log("FocusOut")
            self.focused = False
            # PreeditFocusMode.COMMIT: the daemon commits the preedit itself.
            self.preedit = ""
            try:
                self.hide_preedit_text()
            except Exception:
                pass
            notify_portal(False, self.token)
            self.private = False
            self.field = "text:"
            self.held_around = None

        def do_enable(self):
            log("Enable")

        def do_disable(self):
            log("Disable")
            # Portal must hear it too, or a stale ACTIVATE:ibus re-shows the
            # keyboard on every tap.
            if self.focused:
                self.do_focus_out()

        def do_reset(self):
            log("Reset")
            if self.focused:
                write_events(f"RESET:ibus:{self.token}\n".encode())
            self.preedit = ""
            try:
                self.hide_preedit_text()
            except Exception:
                pass

        def do_process_key_event(self, keyval, keycode, state):
            # Never consume physical keys: hardware keyboards and Portal's
            # evdev key path keep working untouched.
            if not state & IBus.ModifierType.RELEASE_MASK:
                queue.key_seen(keyval)
            return False

        def do_set_cursor_location(self, x, y, w, h):
            log("command")

        def do_set_content_type(self, purpose, hints):
            self.private = is_private(int(purpose), int(hints))
            self.field = f"{field_kind(int(purpose))}:{field_flags(int(hints))}"
            if self.focused:
                write_events(f"PRIVATE:ibus:{self.token}:{int(self.private)}\n".encode())
                self.report_field()

        def do_set_capabilities(self, caps):
            log("SetCapabilities")

        # --- host-driven actions (called on the main loop) ---
        def clear_preedit(self):
            if not self.preedit:
                return
            self.preedit = ""
            try:
                self.update_preedit_text_with_mode(
                    IBus.Text.new_from_string(""), 0, False,
                    IBus.PreeditFocusMode.CLEAR)
            except Exception as e:
                log("Preedit clear failed")

        def host_sync(self, number):
            try:
                # Signals leave on GDBus's own thread.
                self.get_connection().flush_sync(None)
            except Exception:
                log("Flush failed")
            write_events(f"SYNCED:ibus:{self.token}:{number}\n".encode())

        def host_flush(self):
            if self.focused and self.preedit:
                text = self.preedit
                self.clear_preedit()
                self.host_commit(text)

        def host_commit(self, text):
            if not self.focused:
                log("commit ignored, no focus")
                return
            log("CommitText")
            self.clear_preedit()
            try:
                self.commit_text(IBus.Text.new_from_string(text))
            except Exception as e:
                log("CommitText failed")

        def host_preedit(self, text):
            if not self.focused:
                return
            if not text:
                self.clear_preedit()
                return
            try:
                # COMMIT mode: a focus-out or toolkit reset (click elsewhere)
                # commits the word instead of dropping it, like KWin does.
                self.update_preedit_text_with_mode(
                    IBus.Text.new_from_string(text), len(text), True,
                    IBus.PreeditFocusMode.COMMIT)
                self.preedit = text
                log("UpdatePreeditText")
            except Exception as e:
                log("Preedit failed")

    class PortalFactory(IBus.Factory):
        __gtype_name__ = 'PortalFactory'

        def __init__(self, bus):
            super().__init__(connection=bus.get_connection(),
                             object_path=IBus.PATH_FACTORY)
            self.bus = bus
            self.counter = 0

        def do_create_engine(self, engine_name):
            self.counter += 1
            PortalEngine._bus_connection = self.bus.get_connection()
            PortalEngine._next_path = (
                f"/org/freedesktop/IBus/Engine/Portal/{self.counter}")
            log("CreateEngine")
            engine = PortalEngine()
            active.append(engine)
            return engine

    active = []

    bus = IBus.Bus()
    if not bus.is_connected():
        log("FATAL: cannot connect to IBus daemon")
        sys.exit(1)

    # Outliving the daemon (session ended) left an engine that still read the
    # shared command FIFO and swallowed every other line meant for the next
    # session's engine.
    def on_disconnected(_bus):
        log("IBus daemon connection lost; exiting")
        for engine in active:
            if engine.focused:
                notify_portal(False, engine.token)
        os._exit(0)

    bus.connect("disconnected", on_disconnected)

    # An engine that died with a field focused never sent DEACTIVATE, which
    # left Portal summoning the keyboard for a field nobody has. A new engine
    # has no focus; one being stopped gives its focus up.
    # GLib's handler, not signal.signal: Python runs those only between
    # bytecodes, and the main loop below blocks inside GLib.
    def on_term():
        log("Terminated; exiting")
        for engine in active:
            if engine.focused:
                notify_portal(False, engine.token)
        os._exit(0)

    GLib.unix_signal_add(GLib.PRIORITY_HIGH, signal.SIGTERM, on_term)
    notify_portal(False)

    exec_by_ibus = "--ibus" in sys.argv
    factory = PortalFactory(bus)
    if exec_by_ibus:
        # Launched on demand by ibus-daemon.
        bus.request_name("org.freedesktop.IBus.Portal", 0)
        log("running as daemon-spawned engine")
    else:
        component = IBus.Component(
            name="org.freedesktop.IBus.Portal",
            description="Portal Android IME bridge",
            version="1.0",
            license="GPL-3.0",
            author="Portal",
            homepage="",
            textdomain="portal")
        engine_desc = IBus.EngineDesc(
            name="portal",
            longname="Portal",
            description="Portal Android IME bridge (X11/GTK)",
            language="en",
            license="GPL-3.0",
            author="Portal",
            icon="",
            layout="us")
        component.add_engine(engine_desc)
        bus.register_component(component)
        log("component registered (standalone)")

    def fifo_loop():
        try:
            fd = os.open(ENGINE_FIFO, os.O_RDWR | os.O_NONBLOCK)
        except Exception as e:
            log("FATAL: cannot open")
            return
        buf = b""
        while True:
            # Block until the host writes; polling the empty FIFO woke this
            # thread five times a second for the whole session.
            try:
                select.select([fd], [], [])
                chunk = os.read(fd, 4096)
            except (BlockingIOError, InterruptedError):
                continue
            except Exception:
                time.sleep(0.2)
                continue
            if chunk:
                buf += chunk
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    if len(line) <= 4096:
                        GLib.idle_add(handle_command, line.decode("utf-8", errors="ignore").strip())
                if len(buf) > 4096:
                    buf = b""
            else:
                # O_RDWR keeps a writer open, so EOF should never happen;
                # never let it turn into a busy loop.
                time.sleep(0.1)

    def focused_engine():
        # Each GTK editable gets its own engine; target the focused one.
        return next((e for e in reversed(active) if e.focused), None)

    class HostQueue:
        """Host commands in arrival order, run on the main loop. A key
        request holds everything after it until the key is seen or times
        out."""

        def __init__(self):
            self.items = []
            self.waiting = None  # [evdev code, presses still expected]
            self.timer = 0

        def push(self, item):
            engine = focused_engine()
            if not engine:
                return False
            item.append(engine.token)
            # A run of the same key (a held-down delete) still queued becomes
            # one request.
            last = self.items[-1] if self.items else None
            if (item[0] == "key" and last and last[0] == "key"
                    and last[-1] == item[-1] and last[1] == item[1]
                    and last[2] + item[2] <= MAX_KEYS_PER_REQUEST):
                last[2] += item[2]
            else:
                self.items.append(item)
            self.run()
            return False

        def key_seen(self, keyval):
            if not self.waiting or keyval not in KEY_SYMS[self.waiting[0]]:
                return
            self.waiting[1] -= 1
            if self.waiting[1] <= 0:
                self.rearm(KEY_SETTLE_MS)

        def rearm(self, delay):
            if self.timer:
                GLib.source_remove(self.timer)
            self.timer = GLib.timeout_add(delay, self.release)

        def release(self):
            if self.waiting and self.waiting[1] > 0:
                log("key timeout")
            self.timer = 0
            self.waiting = None
            self.run()
            return False

        def run(self):
            while self.items and not self.waiting:
                item = self.items.pop(0)
                eng = focused_engine()
                if eng is None or item[-1] != eng.token:
                    log("command")
                    continue
                kind = item[0]
                if kind == "key":
                    code = item[1]
                    count = min(item[2], MAX_KEYS_PER_REQUEST)
                    eng.clear_preedit()
                    log("command")
                    if write_events(f"REQUEST:ibus:{eng.token}:KEY:{code}:{count}\n".encode()):
                        self.waiting = [code, count]
                        self.rearm(KEY_TIMEOUT_MS)
                elif kind == "commit":
                    eng.host_commit(item[1])
                elif kind == "preedit":
                    eng.host_preedit(item[1])
                elif kind == "flush":
                    eng.host_flush()
                elif kind == "sync":
                    eng.host_sync(item[1])

    queue = HostQueue()

    def enqueue(*items):
        for item in items:
            queue.push(list(item))

    def commit_items(text):
        # A line break is the Return key: CommitText of "\n" is dropped or
        # inserted literally depending on the widget.
        text = text.replace("\r\n", "\n").replace("\r", "\n")
        items = []
        for i, part in enumerate(text.split("\n")):
            if i:
                items.append(("key", KEY_ENTER, 1))
            if part:
                items.append(("commit", part))
        return items

    def handle_command(line):
        if not line:
            return
        prefix, _, line = line.partition(":")
        engine = focused_engine()
        if not engine or prefix != f"@{engine.token}":
            return
        if line.startswith("COMMIT:") or line.startswith("COMMITKEYS:"):
            try:
                text = base64.b64decode(line.split(":", 1)[1]).decode(
                    "utf-8", errors="ignore")
            except Exception as e:
                log("COMMIT decode failed")
                return
            enqueue(*commit_items(text))
        elif line.startswith("DELETE:"):
            try:
                count = int(line[7:])
            except Exception:
                count = 1
            if count > 0:
                for start in range(0, min(count, 65536), MAX_KEYS_PER_REQUEST):
                    enqueue(("key", KEY_BACKSPACE, min(count - start, MAX_KEYS_PER_REQUEST)))
        elif line == "ENTER" or line.startswith("ENTER:"):
            enqueue(("key", KEY_ENTER, 1))
        elif line.startswith("PREEDIT:"):
            try:
                text = base64.b64decode(line[8:]).decode("utf-8", errors="ignore")
            except Exception:
                text = ""
            enqueue(("preedit", text))
        elif line == "FLUSH":
            enqueue(("flush",))
        elif line.startswith("SYNC:"):
            number = line[5:]
            if number.isascii() and number.isdigit() and len(number) <= 20:
                enqueue(("sync", number))
        else:
            log("unknown command")

    for path in (ENGINE_FIFO,):
        try:
            if not os.path.exists(path):
                os.mkfifo(path, 0o666)
            os.chmod(path, 0o666)
        except Exception:
            pass

    t = threading.Thread(target=fifo_loop, daemon=True)
    t.start()

    log("portal-ibus-engine ready")
    # NOTE: plain context iteration instead of GLib.MainLoop().run(): the gi
    # MainLoop.run override installs a SIGINT wakeup fd (signal.set_wakeup_fd)
    # that fails under this supervised/proot fd environment (ENOENT). Pumping
    # the default context directly is equivalent here (fifo thread posts via
    # GLib.idle_add onto the same context).
    ctx = GLib.main_context_default()
    while True:
        ctx.iteration(True)


if __name__ == "__main__":
    main()
