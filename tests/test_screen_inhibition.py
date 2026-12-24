import importlib.util
from pathlib import Path
import socket
import tempfile
import unittest


SOURCE = Path(__file__).resolve().parents[1] / "assets/portal-screen-inhibit.py"
SPEC = importlib.util.spec_from_file_location("screen_inhibition", SOURCE)
SERVICE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SERVICE)


class ScreenInhibitionTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        address = str(Path(directory.name) / "display")
        self.display = self.listen(address)
        self.cpu = self.listen(address + ".cpu")
        self.state = SERVICE.Inhibitions(address)

    def listen(self, address):
        listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.addCleanup(listener.close)
        listener.bind(address)
        listener.listen()
        listener.settimeout(1)
        return listener

    def accept(self, listener):
        connection, _ = listener.accept()
        self.addCleanup(connection.close)
        connection.settimeout(1)
        return connection

    def test_keeps_one_lease_until_the_last_display_request_ends(self):
        first = self.state.add(":1.1", display=True)
        connection = self.accept(self.display)
        second = self.state.add(":1.2", display=True)
        self.state.release(":1.2", first)
        self.state.release(":1.1", first)
        self.assertEqual(list(self.state.connections), [True])
        self.state.release(":1.2", second)
        self.assertEqual(connection.recv(1), b"")

    def test_owner_disconnection_releases_display_but_not_a_suspend_request(self):
        suspend = self.state.add(":1.1", display=False)
        working = self.accept(self.cpu)
        self.state.add(":1.2", display=True)
        display = self.accept(self.display)
        self.state.disconnected(":1.2")
        self.assertEqual(display.recv(1), b"")
        self.assertEqual(list(self.state.connections), [False])
        self.state.release(":1.1", suspend)
        self.assertEqual(working.recv(1), b"")
        self.assertEqual(self.state.connections, {})


if __name__ == "__main__":
    unittest.main()
