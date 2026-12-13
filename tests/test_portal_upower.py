"""Check the guest bridge without a system bus or a real battery."""
from pathlib import Path
import runpy
import unittest

up = runpy.run_path(str(Path(__file__).resolve().parents[1] / "assets/portal-upower.py"))


class BatteryTest(unittest.TestCase):
    def test_live_properties(self):
        present, online, devices = up["device_properties"]({
            "present": "1", "online": "1", "source": "usb", "percentage": "42",
            "energy_nwh": "1800000000", "cycle_count": "123", "power": "0.032",
        })
        self.assertTrue(present and online)
        self.assertEqual(devices[up["LINE_POWER_PATH"]]["Model"], "USB")
        for path in (up["BATTERY_PATH"], up["DISPLAY_PATH"]):
            battery = devices[path]
            self.assertTrue(battery["IsRechargeable"])
            self.assertEqual(battery["Energy"], 1.8)
            self.assertEqual(battery["ChargeCycles"], 123)
            self.assertEqual(battery["EnergyRate"], 0.032)

    def test_missing_counters_and_android_low_warning(self):
        _, _, devices = up["device_properties"]({
            "present": "1", "percentage": "17", "state": "2", "low": "1",
            "cycle_count": "unknown", "charge_uah": "900000",
        })
        battery = devices[up["BATTERY_PATH"]]
        self.assertEqual(battery["WarningLevel"], up["WARNING_LOW"])
        self.assertEqual(battery["ChargeCycles"], -1)
        self.assertEqual(battery["Energy"], 0)
        self.assertEqual(battery["EnergyRate"], 0)


if __name__ == "__main__":
    unittest.main()
