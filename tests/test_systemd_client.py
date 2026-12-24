import importlib.util
from pathlib import Path
import unittest

PATH = Path(__file__).resolve().parents[1] / "assets/portal-systemd-client.py"


class SystemdClientTest(unittest.TestCase):
    def test_summary(self):
        spec = importlib.util.spec_from_file_location("portal_systemd_client", PATH)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        text = module.describe({"Hostname": "pad", "StaticHostname": "pad", "PrettyHostname": None,
                                "KernelRelease": "6.12", "HardwareModel": ""})
        self.assertEqual(text, "Static hostname: pad\n         Kernel: 6.12\n")
        self.assertIn("Transient hostname: other", module.describe({"Hostname": "other", "StaticHostname": "pad"}))


if __name__ == "__main__":
    unittest.main()
