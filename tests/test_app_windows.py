import importlib.util
import tempfile
import types
import unittest
from pathlib import Path

ASSETS = Path(__file__).resolve().parents[1] / "assets"


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace("-", "_"), ASSETS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


open_apps = load("portal-open-apps")
app_windows = load("portal-app-windows")

INSTALLED = [
    ("org.kde.konsole", "Konsole", None),
    ("firefox", "Firefox", "firefox"),
    ("htop", "Htop", None),
    ("org.gimp.GIMP", "GIMP", None),
]


class OwnerTests(unittest.TestCase):
    def owner(self, names, app, waiting=False, launched="", **more):
        return app_windows.owner(names, 1, app, INSTALLED, open_apps.match, waiting, lambda pid: launched, **more)

    def test_by_its_names(self):
        self.assertEqual(self.owner(["firefox"], "firefox"), "firefox")
        self.assertEqual(self.owner(["gimp"], "org.gimp.GIMP"), "org.gimp.GIMP")
        self.assertEqual(self.owner(["org.kde.konsole"], "firefox"), "org.kde.konsole")

    def test_a_program_in_a_terminal_is_the_app_that_was_asked_for(self):
        self.assertEqual(self.owner(["org.kde.konsole"], "htop", waiting=True, launched="htop"), "htop")
        self.assertEqual(self.owner(["org.kde.konsole"], "htop", launched="org.kde.konsole"), "org.kde.konsole")

    def test_a_browser_is_not_its_launcher(self):
        for waiting in (True, False):
            self.assertEqual(
                self.owner(["firefox"], "htop", waiting=waiting, launched="htop", launcher=True), "firefox")

    def test_a_window_nobody_knows(self):
        self.assertEqual(self.owner(["", None], "firefox", waiting=True), "firefox")
        self.assertEqual(self.owner(["", None], "firefox"), "")
        self.assertEqual(self.owner(["updater"], "firefox", launched="org.gimp.GIMP"), "org.gimp.GIMP")


class Desktop:
    """KWin or Hyprland."""

    def __init__(self):
        self.saved, self.ids, self.done_with = {}, {}, []

    def show(self, app, run):
        self.shown = app, run
        return True

    def desktop(self):
        self.shown = None, None

    def done(self, name):
        self.done_with.append(name)


class AppWindowsTests(unittest.TestCase):
    def setUp(self):
        self.sent = []
        self.browser = None
        self.windows = windows = app_windows.AppWindows.__new__(app_windows.AppWindows)
        windows.lock = app_windows.threading.RLock()
        windows.turn = app_windows.threading.Lock()
        windows.link = self
        windows.open_apps = self
        windows.match = open_apps.match
        windows.desktop = self.desktop = Desktop()
        windows.app, windows.run, windows.open, windows.waiting = None, 0, 0, False
        windows.last, windows.GLib = None, types.SimpleNamespace(Error=RuntimeError)
        windows.launched, windows.addresses, windows.environment, windows.installed = {}, [], {}, []
        windows.browser = None
        self.opened = app_windows.threading.Event()
        self.launches = []

    def send(self, message):
        self.sent.append((message["app"], message["state"]))

    def installed(self):
        return INSTALLED

    def launch(self, app, addresses, environment):
        self.launches.append((app, addresses))
        self.opened.set()

    def takes(self, app, address):
        return app == "firefox" and address.startswith("https:")

    def browser_behind(self, app):
        return self.browser

    def started_by_bus(self, app):
        return app == "org.gimp.GIMP"

    def replace(self, name, value):
        self.addCleanup(setattr, app_windows, name, getattr(app_windows, name))
        setattr(app_windows, name, value)

    def pass_on(self, app, started=()):
        """What Android hears when `app` ends without a window while others are open."""
        self.replace("processes", lambda app: set(started))
        self.replace("BETWEEN_WINDOWS", 0)
        self.replace("PATIENCE", 1.8)
        self.desktop.ids = {"1": "firefox", "2": "org.kde.konsole"}
        run = self.windows.want(app, ["https://example.com"])
        self.windows.waiting = True
        self.windows.browser = self.browser
        self.windows.launch(app, run)
        return self.sent

    def ask(self, app, addresses=()):
        self.windows.show(self.windows.want(app, addresses), {})

    def test_an_app_that_is_gone(self):
        self.ask("removed")
        self.assertEqual(self.sent, [("removed", "missing")])

    def test_one_that_is_open_is_not_started_again(self):
        self.ask("firefox")
        self.assertEqual(self.desktop.shown, ("firefox", 1))
        self.windows.event({"event": "ready", "run": 1, "open": 1})
        self.windows.event({"event": "shown", "run": 1})
        self.assertEqual(self.sent, [("firefox", "shown")])
        self.assertEqual(self.launches, [])

    def test_an_open_browser_gets_the_link(self):
        self.ask("firefox", ["https://example.com"])
        self.windows.event({"event": "ready", "run": 1, "open": 1})
        self.assertTrue(self.opened.wait(5))
        self.assertEqual(self.launches, [("firefox", ["https://example.com"])])

    def test_a_desktop_that_is_not_ready_yet(self):
        answers = [None, False, True]
        self.windows.compositor = lambda: self.desktop if answers[0] is not None else answers.pop(0)
        show, self.desktop.show = self.desktop.show, lambda app, run: answers.pop(0) and show(app, run)
        self.ask("firefox")
        self.assertEqual(self.desktop.shown, ("firefox", 1))
        self.assertEqual(self.sent, [])

    def test_a_desktop_that_never_answers(self):
        self.addCleanup(setattr, app_windows, "DESKTOP_STARTS", app_windows.DESKTOP_STARTS)
        app_windows.DESKTOP_STARTS = 0
        self.desktop.show = lambda app, run: False
        self.ask("firefox")
        self.assertEqual(self.sent, [("firefox", "failed")])

    def test_asked_again_before_it_started(self):
        # Both wait for the desktop, and either may be first when it is up.
        with_file = self.windows.want("firefox", ["file:///a.html"])
        without = self.windows.want("firefox")
        self.windows.show(without, {})
        self.windows.show(with_file, {})
        self.assertEqual(self.desktop.shown, ("firefox", 2))
        self.windows.event({"event": "ready", "run": 2, "open": 0})
        self.assertTrue(self.opened.wait(5))
        self.assertEqual(self.launches, [("firefox", ["file:///a.html"])])

    def test_what_was_for_one_app_is_not_opened_by_another(self):
        self.windows.want("firefox", ["file:///a.html"])
        self.ask("org.gimp.GIMP")
        self.windows.event({"event": "ready", "run": 2, "open": 0})
        self.assertTrue(self.opened.wait(5))
        self.assertEqual(self.launches, [("org.gimp.GIMP", [])])

    def test_the_desktop_instead_of_an_app_still_on_its_way(self):
        late = self.windows.want("firefox")
        self.windows.desktop = None
        self.windows.show_desktop(self.windows.want(None))
        self.windows.show(late, {})
        self.assertEqual(self.sent, [(None, "desktop")])

    def test_what_a_replaced_script_still_says_is_ignored(self):
        self.ask("firefox")
        self.ask("org.gimp.GIMP")
        self.windows.event({"event": "shown", "run": 1})
        self.assertEqual(self.windows.event({"event": "windows", "run": 1, "windows": []}), "[]")
        self.assertEqual(self.sent, [])
        # But how a window was before is worth keeping, whoever found out.
        self.windows.event({"event": "saved", "run": 1, "id": "{1}", "state": {"x": 4}})
        self.assertEqual(self.desktop.saved, {"{1}": {"x": 4}})

    def test_one_that_closes_its_last_window(self):
        self.ask("firefox")
        self.windows.event({"event": "ready", "run": 1, "open": 1})
        self.windows.event({"event": "shown", "run": 1})
        self.windows.launched["firefox"] = -1e6
        running, app_windows.running = app_windows.running, lambda app: False
        self.addCleanup(setattr, app_windows, "running", running)
        self.windows.event({"event": "count", "run": 1, "open": 0})
        deadline = app_windows.time.monotonic() + 5
        while len(self.sent) < 3 and app_windows.time.monotonic() < deadline:
            app_windows.time.sleep(0.05)
        self.assertEqual(self.sent, [("firefox", "shown"), ("firefox", "empty"), ("firefox", "closed")])

    def test_one_that_asks_before_it_closes(self):
        self.windows.event({"event": "asks", "app": "firefox"})
        self.assertEqual(self.sent, [("firefox", "asks")])
        # Opened again meanwhile.
        self.ask("firefox")
        self.windows.event({"event": "asks", "app": "firefox"})
        self.assertEqual(self.sent, [("firefox", "asks")])

    def test_one_that_ends_without_a_window(self):
        self.replace("processes", lambda app: set())
        self.replace("ENDED_PATIENCE", 0.5)
        self.windows.waiting = True
        run = self.windows.want("firefox")
        began = app_windows.time.monotonic()
        self.windows.launch("firefox", run)
        self.assertLess(app_windows.time.monotonic() - began, 5)
        self.assertEqual(self.sent, [("firefox", "failed")])

    def now(self):
        messages, self.send = [], lambda message: messages.append(message)
        self.windows.now()
        del self.send
        last = messages[0]["last"]
        return messages[0]["app"], last and (last["app"], last["state"])

    def test_how_things_stand(self):
        self.assertEqual(self.now(), (None, None))
        self.ask("firefox")
        self.assertEqual(self.now(), ("firefox", None))
        self.windows.event({"event": "ready", "run": 1, "open": 1})
        self.windows.event({"event": "shown", "run": 1})
        self.windows.event({"event": "minimized", "run": 1})
        self.assertEqual(self.now(), ("firefox", ("firefox", "shown")))
        self.ask("removed")
        self.assertEqual(self.now(), ("removed", ("removed", "missing")))
        self.windows.show_desktop(self.windows.want(None))
        self.assertEqual(self.now(), (None, None))

    def test_a_desktop_that_does_not_answer(self):
        def broken(*arguments):
            raise TimeoutError

        self.desktop.show = self.desktop.desktop = broken
        self.ask("firefox")
        self.assertEqual(self.sent, [("firefox", "failed")])
        self.windows.show_desktop(self.windows.want(None))
        self.assertEqual(self.sent[-1], (None, "desktop"))

    def test_another_app_that_comes_forward(self):
        self.replace("running", lambda app: True)
        self.ask("firefox")
        self.assertEqual(self.windows.event({"event": "front", "run": 1, "names": ["gimp"], "pid": None}), "")
        self.assertEqual(self.sent, [("org.gimp.GIMP", "front")])
        self.windows.waiting = False
        self.assertEqual(self.windows.event({"event": "front", "run": 1, "names": ["?"], "pid": None}), "yes")

    def test_a_launcher_that_gives_the_link_to_an_open_browser(self):
        self.assertEqual(self.pass_on("launcher")[0], ("firefox", "front"))

    def test_a_link_that_went_to_another_browser(self):
        self.browser = "org.kde.falkon"  # It is not open, and never opened a window.
        self.assertEqual(self.pass_on("launcher"), [("launcher", "failed")])

    def test_a_launcher_whose_earlier_browser_still_runs(self):
        self.browser = "firefox"
        self.assertEqual(self.pass_on("launcher", started=["7"])[0], ("firefox", "front"))

    def test_the_browsers_own_new_processes_are_not_the_launcher(self):
        self.replace("parent", {"2": "1", "3": "2", "4": "3", "5": "1", "6": "5"}.get)
        self.assertEqual(app_windows.came_later({"2", "3", "4"}, {"2"}), set())
        self.assertEqual(app_windows.came_later({"2", "3", "5", "6"}, {"2", "3"}), {"5"})

    def test_a_launcher_that_opens_the_browser(self):
        self.replace("running", lambda app: True)
        self.browser = "firefox"
        messages, self.send = [], lambda message: messages.append(message)
        run = self.windows.want("launcher")
        self.windows.installed, self.windows.browser = INSTALLED, self.browser
        self.windows.event({"event": "front", "run": run, "names": ["firefox"], "pid": None})
        del self.send
        self.assertEqual([(m["app"], m["state"], m["instead"]) for m in messages], [("firefox", "front", True)])

    def test_an_app_the_bus_starts_is_not_taken_for_a_launcher(self):
        self.assertEqual(self.pass_on("org.gimp.GIMP"), [("org.gimp.GIMP", "failed")])


class HyprlandTests(unittest.TestCase):
    def test_a_desktop_where_every_window_floats(self):
        events, taken = [], []
        hyprland = app_windows.Hyprland.__new__(app_windows.Hyprland)
        hyprland.lock, hyprland.run, hyprland.app = app_windows.threading.RLock(), 1, "firefox"
        hyprland.windows = types.SimpleNamespace(owner=lambda names, pid: names[0], event=events.append)
        hyprland.list = lambda: [{"address": address, "class": "firefox", "floating": True} for address in ("0x2", "0x3")]
        hyprland.take = lambda window: taken.append(window["address"])
        # Another app covered the screen before.
        hyprland.filled, hyprland.ids = {"0x1"}, {"0x1": "org.kde.konsole"}
        hyprland.changed("openwindow", "0x2")
        self.assertEqual(taken, ["0x2"])
        self.assertEqual([event["event"] for event in events], ["count", "shown"])
        hyprland.changed("openwindow", "0x3")  # Its dialog.
        self.assertEqual(taken, ["0x2"])


    def test_a_window_that_asks_for_the_whole_screen_again(self):
        monitor = {"id": 0, "x": 0, "y": 0, "width": 1272, "height": 2772, "scale": 2, "transform": 0,
                   "reserved": [0, 39, 0, 0]}
        self.assertIsNone(app_windows.smaller([636, 1300], monitor))
        self.assertEqual(app_windows.smaller([636, 1386], monitor), (64, 208, 509, 1010))
        self.assertIsNone(app_windows.smaller([636, 1386], {**monitor, "transform": 1}))

        with tempfile.TemporaryDirectory() as directory:
            path = f"{directory}/state/grown.json"
            app_windows.Grown(path).add("firefox")
            hyprland = app_windows.Hyprland.__new__(app_windows.Hyprland)
            hyprland.lock, hyprland.app, hyprland.grown = app_windows.threading.RLock(), None, app_windows.Grown(path)
            calls = []
            hyprland.dispatch = lambda *more: calls.extend(more)
            hyprland.ask = lambda request: app_windows.json.dumps([monitor])
            size = [636, 1386]
            hyprland.list = lambda: [{"address": address, "initialClass": name, "floating": True, "monitor": 0, "size": size}
                                     for address, name in (("0x1", "firefox"), ("0x2", "game"))]
            hyprland.opened_among_others("0x2")
            self.assertEqual(calls, [])
            hyprland.opened_among_others("0x1")
            self.assertEqual(len(calls), 2)
            size[1] = 900
            hyprland.opened_among_others("0x1")
            self.assertEqual(len(calls), 2)


class ScriptTests(unittest.TestCase):
    def test_every_script_takes_its_values(self):
        values = dict.fromkeys(("bus", "object", "interface", "name", "app", "run", "saved", "ids", "patience"), "1")
        for script in (app_windows.KWIN, app_windows.KWIN_DESKTOP, app_windows.KWIN_CLOSE):
            self.assertNotIn("%(", script % values)


if __name__ == "__main__":
    unittest.main()
