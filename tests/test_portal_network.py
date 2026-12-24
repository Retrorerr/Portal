"""Check what the desktop is told about Android's network, without a system bus."""
from pathlib import Path
import runpy
import sys
import unittest
import xml.etree.ElementTree as ElementTree

ASSETS = Path(__file__).resolve().parents[1] / "assets"
sys.path.insert(0, str(ASSETS))
import portal_objects  # noqa: E402

net = runpy.run_path(str(ASSETS / "portal-network.py"))
NM, MANAGER, DEVICE = net["NM"], net["BUS_NAME"], net["DEVICE"]
WIFI = """transport=wifi
validated=1
captive=0
metered=0
rssi=-55
frequency=5180
speed=866
security=2
interface=wlan0
addresses=fe80::1/64,192.168.1.20/24
gateways=192.168.1.1,fe80::2
dns=192.168.1.1
"""


def table(text):
    return net["objects"](net["parse"](text))


class NetworkTest(unittest.TestCase):
    def test_wifi_reads_as_connected(self):
        objects = table(WIFI)
        manager = objects[NM][MANAGER]
        self.assertEqual((manager["State"][1], manager["Connectivity"][1]), (70, 4))
        device = objects[manager["Devices"][1][0]]
        self.assertEqual(device[DEVICE]["State"][1], 100)
        point = objects[device[DEVICE + ".Wireless"]["ActiveAccessPoint"][1]][MANAGER + ".AccessPoint"]
        self.assertEqual((point["Strength"][1], point["Frequency"][1]), (90, 5180))
        self.assertEqual(bytes(point["Ssid"][1]), b"Wi-Fi")
        address = objects[device[DEVICE]["Ip4Config"][1]][MANAGER + ".IP4Config"]
        self.assertEqual(address["Gateway"][1], "192.168.1.1")
        self.assertEqual(address["Addresses"][1], [[0x1401A8C0, 24, 0x0101A8C0]])

    def test_every_object_path_exists(self):
        for text in (WIFI, "transport=none\n", "transport=ethernet\n", "transport=cellular\nmetered=1\n",
                     "transport=other\n", "transport=wifi\naddresses=nonsense\nrssi=x\nspeed=-1\n"):
            objects = table(text)
            for path, interfaces in objects.items():
                for name, properties in interfaces.items():
                    ElementTree.fromstring(portal_objects.introspection(
                        name, properties, net["METHODS"].get(name, {}), net["SIGNALS"].get(name, {})))
                    for kind, value in properties.values():
                        for target in [value] if kind == "o" else value if kind == "ao" else []:
                            self.assertTrue(target == "/" or target in objects, (path, target))

    def test_offline_and_limited(self):
        manager = table("transport=none\n")[NM][MANAGER]
        self.assertEqual((manager["State"][1], manager["Connectivity"][1], manager["ActiveConnections"][1]), (20, 1, []))
        connectivity = lambda text: table(text)[NM][MANAGER]["Connectivity"][1]
        self.assertEqual(connectivity("transport=wifi\nvalidated=0\n"), 3)
        self.assertEqual(connectivity("transport=wifi\nvalidated=0\ncaptive=1\n"), 2)

    def test_the_client_sees_its_own_version(self):
        manager = net["objects"](net["parse"](WIFI), (1, 58, 1))[NM][MANAGER]
        self.assertEqual((manager["Version"][1], manager["VersionInfo"][1]), ("1.58.1", [0x013A01]))

    def test_no_reading_publishes_nothing(self):
        self.assertIsNone(net["parse"](""))

    def test_jitter_does_not_change_the_strength(self):
        self.assertEqual(net["strength"]({"rssi": "-60"}), net["strength"]({"rssi": "-61"}))
        self.assertEqual(net["strength"]({"rssi": "-110"}), 5)
        self.assertEqual(net["strength"]({"rssi": "-2147483648"}), 100)

    def test_signatures_split_into_arguments(self):
        self.assertEqual(portal_objects.split_type("a{sa{sv}}ooa{sv}"), ["a{sa{sv}}", "o", "o", "a{sv}"])
        self.assertEqual(portal_objects.split_type("aa{sv}as(uu)"), ["aa{sv}", "as", "(uu)"])


if __name__ == "__main__":
    unittest.main()
