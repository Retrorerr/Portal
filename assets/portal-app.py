#!/usr/bin/python3
"""Portal, as an app on the Linux desktop.

Everything the Portal screen and the capsule offer, in a window of its own:
updates, workspaces, Portal's settings, the keyboard, files and controls. It
asks Portal over the control socket Portal opens for this desktop.
"""

import json
import os
import socket
import threading

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, GLib, Gtk, Pango  # noqa: E402

APP_ID = "app.polarbear.PortalApp"
NAME_FILE = "/usr/local/lib/portal/control-socket"
ICON = "/usr/local/share/portal/portal.svg"
REFRESH_MS = 2500

CSS = b"""
window.portal { background-color: #17151c; color: #efe9df; }
window.portal * { color: #efe9df; }
.portal .title { font-size: 26px; font-weight: 600; }
.portal .subtitle { color: #a59fae; }
.portal .heading { font-size: 13px; font-weight: 700; color: #a59fae; letter-spacing: 1px; }
.portal .card { background-color: #221f29; border-radius: 16px; border: 1px solid #2f2b38; }
.portal .row { padding: 12px 16px; border-bottom: 1px solid #2b2733; }
.portal .row.last { border-bottom: none; }
.portal .row-title { font-size: 15px; }
.portal .row-detail { color: #a59fae; font-size: 13px; }
.portal .accent { color: #ee7a45; }
.portal .badge { background-color: #3a2a24; color: #ee7a45; border-radius: 8px; padding: 2px 8px; font-size: 12px; }
.portal button {
  background-image: none; background-color: #2c2834; border: 1px solid #3a3544;
  border-radius: 12px; padding: 8px 16px; box-shadow: none; text-shadow: none;
}
.portal button:hover { background-color: #36313f; }
.portal button:active { background-color: #403a4a; }
.portal button.primary { background-color: #e8673c; border-color: #e8673c; }
.portal button.primary:hover { background-color: #f07a50; }
.portal button.primary label { color: #ffffff; font-weight: 600; }
.portal button.tool { padding: 14px 10px; border-radius: 14px; }
.portal button.tool .tool-label { font-size: 13px; }
.portal switch { background-image: none; background-color: #3a3544; border: none; border-radius: 14px; }
.portal switch:checked { background-color: #e8673c; }
.portal switch slider { background-image: none; background-color: #efe9df; border: none; border-radius: 12px; min-width: 22px; min-height: 22px; }
.portal combobox button { padding: 4px 10px; }
.portal .error { color: #ff8a80; }
.portal scrolledwindow, .portal viewport { background-color: transparent; border: none; }
"""

SETTINGS = [
    ("openStraightToDesktop", "Hide the Portal screen",
     "Portal opens straight to Linux. This app has everything it offered."),
    ("hideCapsule", "Hide the capsule",
     "Open the keyboard and controls from this app instead."),
    ("portalKeyboard", "Portal keyboard",
     "Portal's own keyboard instead of Android's."),
    ("hideCursor", "Hide the Android cursor",
     "Show only Linux's pointer over the desktop."),
    ("androidScreenTimeout", "Android screen timeout",
     "Let the screen turn off as Android's setting says."),
    ("lowLatencyAudio", "Low-latency audio",
     "Faster sound for games, without Android's sound effects."),
]

TOOLS = [
    ("input-keyboard-symbolic", "Keyboard", "keyboard"),
    ("folder-symbolic", "Files", "files"),
    ("input-gaming-symbolic", "Game controls", "game"),
    ("preferences-system-symbolic", "All settings", "settings"),
    ("dialog-warning-symbolic", "Report a problem", "report"),
    ("go-home-symbolic", "Portal screen", "screen"),
]


def socket_name():
    name = os.environ.get("PORTAL_CONTROL_SOCKET", "").strip()
    if name:
        return name
    try:
        with open(NAME_FILE) as source:
            return source.read().strip()
    except OSError:
        return ""


def ask(request):
    """One request, one JSON reply. Raises OSError when Portal can't be reached."""
    name = socket_name()
    if not name:
        raise OSError("Portal is not running this desktop")
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as connection:
        connection.settimeout(6)
        connection.connect("\0" + name)
        connection.sendall(json.dumps(request).encode() + b"\n")
        data = b""
        while not data.endswith(b"\n"):
            chunk = connection.recv(65536)
            if not chunk:
                break
            data += chunk
    if not data:
        raise OSError("Portal did not answer")
    return json.loads(data)


def label(text, *classes, xalign=0.0, wrap=False):
    widget = Gtk.Label(label=text, xalign=xalign)
    if wrap:
        widget.set_line_wrap(True)
        widget.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
    for name in classes:
        widget.get_style_context().add_class(name)
    return widget


def styled(widget, *classes):
    for name in classes:
        widget.get_style_context().add_class(name)
    return widget


class PortalWindow(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="Portal")
        styled(self, "portal")
        self.set_default_size(620, 820)
        try:
            self.set_icon_from_file(ICON)
        except GLib.Error:
            pass
        self.state = None
        self.busy = False
        self.updating_switches = False

        scroller = Gtk.ScrolledWindow()
        scroller.set_policy(Gtk.PolicyType.NEVER, Gtk.PolicyType.AUTOMATIC)
        self.add(scroller)
        column = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=14)
        column.set_margin_top(24)
        column.set_margin_bottom(28)
        column.set_margin_start(18)
        column.set_margin_end(18)
        column.set_hexpand(True)
        scroller.add(column)
        self.column = column

        # Header
        header = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=14)
        if os.path.exists(ICON):
            try:
                from gi.repository import GdkPixbuf
                pixbuf = GdkPixbuf.Pixbuf.new_from_file_at_size(ICON, 52, 52)
                header.pack_start(Gtk.Image.new_from_pixbuf(pixbuf), False, False, 0)
            except GLib.Error:
                pass
        titles = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        titles.set_valign(Gtk.Align.CENTER)
        titles.pack_start(label("Portal", "title"), False, False, 0)
        self.subtitle = label("Connecting…", "subtitle")
        titles.pack_start(self.subtitle, False, False, 0)
        header.pack_start(titles, True, True, 0)
        column.pack_start(header, False, False, 4)

        self.error = label("", "error", wrap=True)
        self.error.set_no_show_all(True)
        column.pack_start(self.error, False, False, 0)

        # Tools
        tools = Gtk.FlowBox()
        tools.set_selection_mode(Gtk.SelectionMode.NONE)
        tools.set_homogeneous(True)
        tools.set_min_children_per_line(3)
        tools.set_max_children_per_line(6)
        tools.set_column_spacing(8)
        tools.set_row_spacing(8)
        for icon, text, target in TOOLS:
            button = styled(Gtk.Button(), "tool")
            inner = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
            inner.pack_start(Gtk.Image.new_from_icon_name(icon, Gtk.IconSize.LARGE_TOOLBAR), False, False, 0)
            inner.pack_start(label(text, "tool-label", xalign=0.5), False, False, 0)
            button.add(inner)
            button.connect("clicked", lambda _b, t=target: self.open_target(t))
            tools.add(button)
        column.pack_start(tools, False, False, 0)

        # Updates
        column.pack_start(label("UPDATES", "heading"), False, False, 6)
        self.updates_card = styled(Gtk.Box(orientation=Gtk.Orientation.VERTICAL), "card")
        column.pack_start(self.updates_card, False, False, 0)

        # Workspaces
        column.pack_start(label("WORKSPACES", "heading"), False, False, 6)
        self.workspaces_card = styled(Gtk.Box(orientation=Gtk.Orientation.VERTICAL), "card")
        column.pack_start(self.workspaces_card, False, False, 0)

        # Settings
        column.pack_start(label("SETTINGS", "heading"), False, False, 6)
        settings_card = styled(Gtk.Box(orientation=Gtk.Orientation.VERTICAL), "card")
        self.switches = {}
        for index, (key, title, detail) in enumerate(SETTINGS):
            row = styled(Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12), "row")
            text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            text.pack_start(label(title, "row-title"), False, False, 0)
            text.pack_start(label(detail, "row-detail", wrap=True), False, False, 0)
            row.pack_start(text, True, True, 0)
            switch = Gtk.Switch()
            switch.set_valign(Gtk.Align.CENTER)
            switch.set_sensitive(False)
            switch.connect("notify::active", self.on_switch, key)
            row.pack_end(switch, False, False, 0)
            self.switches[key] = switch
            settings_card.pack_start(row, False, False, 0)
        fkeys = styled(Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12), "row", "last")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        text.pack_start(label("Function keys", "row-title"), False, False, 0)
        text.pack_start(label("Hold this key with the number row for F1–F12.", "row-detail", wrap=True), False, False, 0)
        fkeys.pack_start(text, True, True, 0)
        self.fkeys = Gtk.ComboBoxText()
        self.fkeys.set_valign(Gtk.Align.CENTER)
        self.fkeys.set_sensitive(False)
        self.fkeys.connect("changed", self.on_fkeys)
        fkeys.pack_end(self.fkeys, False, False, 0)
        settings_card.pack_start(fkeys, False, False, 0)
        column.pack_start(settings_card, False, False, 0)

        self.show_all()
        self.refresh()
        GLib.timeout_add(REFRESH_MS, self.tick)

    # --- talking to Portal -------------------------------------------------

    def request(self, payload, after=None):
        def work():
            try:
                reply = ask(payload)
            except (OSError, ValueError) as error:
                reply = {"ok": False, "error": str(error), "unreachable": True}
            GLib.idle_add(self.on_reply, reply, after)

        threading.Thread(target=work, daemon=True).start()

    def on_reply(self, reply, after):
        if reply.get("ok") is False:
            self.show_error(reply.get("error") or "Portal couldn't do that")
        else:
            self.show_error(None)
        if "settings" in reply:
            self.apply(reply)
        if after:
            after(reply)
        return False

    def refresh(self):
        if self.busy:
            return
        self.busy = True

        def done(_reply):
            self.busy = False

        self.request({"get": "state"}, done)

    def tick(self):
        if self.is_active() or self.state is None:
            self.refresh()
        return True

    def open_target(self, target):
        self.request({"open": target})

    def show_error(self, text):
        if text:
            self.error.set_text(text)
            self.error.show()
        else:
            self.error.hide()

    # --- drawing the state -------------------------------------------------

    def apply(self, state):
        self.state = state
        version = state.get("version") or ""
        workspaces = state.get("workspaces", {})
        active = next((w for w in workspaces.get("items", []) if w.get("active")), None)
        parts = []
        if active:
            parts.append(f"{active['name']} · {active['distro']}")
        if version:
            parts.append(f"Portal {version}")
        self.subtitle.set_text("  ·  ".join(parts) or "Your desktop is running")
        self.draw_updates(state.get("updates", {}))
        self.draw_workspaces(workspaces)
        self.updating_switches = True
        try:
            for key, switch in self.switches.items():
                value = bool(state["settings"].get(key))
                if switch.get_active() != value:
                    switch.set_active(value)
                switch.set_sensitive(True)
            options = state.get("functionKeyOptions", [])
            current = state["settings"].get("functionKeys")
            ids = [o["id"] for o in options]
            if getattr(self, "_fkey_ids", None) != ids:
                self.fkeys.remove_all()
                for option in options:
                    self.fkeys.append(option["id"], option["label"])
                self._fkey_ids = ids
            if current and self.fkeys.get_active_id() != current:
                self.fkeys.set_active_id(current)
            self.fkeys.set_sensitive(bool(options))
        finally:
            self.updating_switches = False

    def clear(self, box):
        for child in box.get_children():
            box.remove(child)

    def draw_updates(self, updates):
        signature = json.dumps(updates, sort_keys=True)
        if getattr(self, "_updates_sig", None) == signature:
            return
        self._updates_sig = signature
        card = self.updates_card
        self.clear(card)
        row = styled(Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12), "row", "last")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
        count = updates.get("count", 0)
        if updates.get("running"):
            title = updates.get("message") or "Updating"
            detail = f"{updates.get('progress', 0)}%"
        elif count:
            title = f"{count} update{'s' if count != 1 else ''} available"
            names = [c["title"] for c in updates.get("components", [])]
            names += [p["name"] for p in updates.get("packageList", [])[:6]]
            detail = ", ".join(names)
            if updates.get("packages", 0) > 6:
                detail += f" and {updates['packages'] - 6} more"
            if updates.get("security"):
                detail = f"{updates['security']} security fixes. " + detail
        else:
            title = "Everything is up to date"
            detail = "Portal checks for updates by itself."
        heading = label(title, "row-title")
        if count and not updates.get("running"):
            heading.get_style_context().add_class("accent")
        text.pack_start(heading, False, False, 0)
        text.pack_start(label(detail, "row-detail", wrap=True), False, False, 0)
        row.pack_start(text, True, True, 0)
        if count or updates.get("running"):
            button = styled(Gtk.Button(label="Show" if updates.get("running") else "Review"), "primary")
            button.set_valign(Gtk.Align.CENTER)
            button.connect("clicked", lambda _b: self.open_target("updates"))
            row.pack_end(button, False, False, 0)
        card.pack_start(row, False, False, 0)
        card.show_all()

    def draw_workspaces(self, workspaces):
        signature = json.dumps(workspaces, sort_keys=True)
        if getattr(self, "_spaces_sig", None) == signature:
            return
        self._spaces_sig = signature
        card = self.workspaces_card
        self.clear(card)
        items = workspaces.get("items", [])
        switching = workspaces.get("switching")
        for item in items:
            row = styled(Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12), "row")
            text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=2)
            text.pack_start(label(item["name"], "row-title"), False, False, 0)
            detail = item["distro"]
            if item.get("needsSetup"):
                detail += " · not set up yet"
            text.pack_start(label(detail, "row-detail"), False, False, 0)
            row.pack_start(text, True, True, 0)
            if item.get("active"):
                row.pack_end(label("Open now", "badge"), False, False, 0)
            elif switching == item["id"]:
                row.pack_end(label("Opening…", "badge"), False, False, 0)
            else:
                button = Gtk.Button(label="Set up" if item.get("needsSetup") else "Switch")
                button.set_valign(Gtk.Align.CENTER)
                button.connect("clicked", lambda _b, w=item: self.switch_to(w))
                row.pack_end(button, False, False, 0)
            card.pack_start(row, False, False, 0)
        manage = styled(Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=12), "row", "last")
        manage.pack_start(label("New, rename or delete workspaces", "row-detail", wrap=True), True, True, 0)
        button = Gtk.Button(label="Manage")
        button.set_valign(Gtk.Align.CENTER)
        button.connect("clicked", lambda _b: self.open_target("workspaces"))
        manage.pack_end(button, False, False, 0)
        card.pack_start(manage, False, False, 0)
        if workspaces.get("error"):
            card.pack_start(styled(label(workspaces["error"], "error", wrap=True), "row", "last"), False, False, 0)
        card.show_all()

    # --- actions -----------------------------------------------------------

    def switch_to(self, workspace):
        if workspace.get("needsSetup"):
            self.open_target("workspaces")
            return
        dialog = Gtk.MessageDialog(
            transient_for=self,
            modal=True,
            message_type=Gtk.MessageType.QUESTION,
            buttons=Gtk.ButtonsType.NONE,
            text=f"Switch to {workspace['name']}?",
        )
        dialog.format_secondary_text("This desktop closes, with its open apps. Save your work first.")
        dialog.add_button("Cancel", Gtk.ResponseType.CANCEL)
        dialog.add_button("Switch", Gtk.ResponseType.OK)
        dialog.set_default_response(Gtk.ResponseType.OK)
        response = dialog.run()
        dialog.destroy()
        if response == Gtk.ResponseType.OK:
            self.request({"switch": workspace["id"]})

    def on_switch(self, switch, _param, key):
        if self.updating_switches:
            return
        self.request({"set": key, "value": switch.get_active()})

    def on_fkeys(self, combo):
        if self.updating_switches or combo.get_active_id() is None:
            return
        self.request({"set": "functionKeys", "value": combo.get_active_id()})


class PortalApp(Gtk.Application):
    def __init__(self):
        super().__init__(application_id=APP_ID)
        self.window = None

    def do_startup(self):
        Gtk.Application.do_startup(self)
        provider = Gtk.CssProvider()
        provider.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_screen(
            Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )

    def do_activate(self):
        if self.window is None:
            self.window = PortalWindow(self)
        self.window.present()


if __name__ == "__main__":
    GLib.set_prgname("portal-menu")
    raise SystemExit(PortalApp().run(None))
