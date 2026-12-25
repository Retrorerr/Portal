//! The Android battery as the guest's `UPower` service reads it.
//!
//! Android denies apps `/sys/class/power_supply`, so the guest cannot see
//! the battery itself. Portal writes each `ACTION_BATTERY_CHANGED` reading
//! to `/run/portal/battery` in the guest, and `portal-upower`
//! (`assets/portal-upower.py`) publishes it on the system bus as
//! `org.freedesktop.UPower`, which Plasma's battery indicator reads.

/// Guest path of the reading, relative to the rootfs.
pub const GUEST_FILE: &str = "run/portal/battery";

// android.os.BatteryManager constants.
const STATUS_CHARGING: i32 = 2;
const STATUS_DISCHARGING: i32 = 3;
const STATUS_NOT_CHARGING: i32 = 4;
const STATUS_FULL: i32 = 5;
const PLUGGED_AC: i32 = 1;
const PLUGGED_USB: i32 = 2;
const PLUGGED_WIRELESS: i32 = 4;
const PLUGGED_DOCK: i32 = 8;

/// A battery current at or above this magnitude can only be in microamps:
/// no device moves 30 A through its battery. Below it the unit is unknown,
/// because some devices (e.g. OnePlus/OPLUS) report milliamps despite the
/// documented µA.
pub const MICROAMPS_EVIDENCE: u32 = 30_000;
/// Below half a centiwatt the normal guest display rounds to zero.
/// Omit the estimate instead of implying a measured zero or guessing units.
const MIN_REPORTABLE_WATTS: f64 = 0.005;
/// Above this the reading is garbage rather than a real draw or charge.
const MAX_PLAUSIBLE_WATTS: f64 = 250.0;

/// Whether a raw `BATTERY_PROPERTY_CURRENT_NOW` / `CURRENT_AVERAGE` value
/// proves the device reports microamps.
pub fn proves_microamps(raw: i32) -> bool {
    raw != i32::MIN && raw.unsigned_abs() >= MICROAMPS_EVIDENCE
}

/// Normalize a raw Android `BATTERY_PROPERTY_CURRENT_*` reading into microamps.
/// Devices that have not shown a microamp-scale value are treated as milliamps
/// (multiplied by 1000).
pub fn normalize_current_ua(raw: i32, reports_microamps: bool) -> Option<i32> {
    if raw == i32::MIN || raw == 0 {
        return None;
    }
    if reports_microamps || proves_microamps(raw) {
        Some(raw)
    } else {
        raw.checked_mul(1000)
    }
}

/// Magnitude in amperes of a microamp current reading. Status supplies
/// direction, so only the magnitude is used for `UPower`'s unsigned `EnergyRate`.
pub fn current_amperes(ua: i32) -> Option<f64> {
    match ua {
        i32::MIN | 0 => None,
        _ => Some(f64::from(ua.unsigned_abs()) / 1_000_000.0),
    }
}

/// `UPower`'s `State` values.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChargeState {
    Unknown = 0,
    Charging = 1,
    Discharging = 2,
    FullyCharged = 4,
    PendingCharge = 5,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryReading {
    pub present: bool,
    pub percent: f64,
    pub state: ChargeState,
    /// Which power source is connected, if any.
    pub source: Option<&'static str>,
    pub temperature_celsius: Option<f64>,
    pub voltage: Option<f64>,
    pub technology: Option<String>,
    pub time_to_full_secs: Option<i64>,
    /// Power into or out of the battery, in watts, unsigned like `UPower`'s
    /// `EnergyRate`.
    pub power_watts: Option<f64>,
    pub counters: BatteryCounters,
}

/// Keep the two signed current properties distinct even when the average
/// supplies the fallback for `UPower`. Never infer full capacity from percent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatteryCounters {
    pub current_ua: Option<i32>,
    pub average_ua: Option<i32>,
    pub charge_uah: Option<i32>,
    pub energy_nwh: Option<i64>,
    pub cycles: Option<i32>,
    pub health: Option<&'static str>,
}

impl BatteryCounters {
    pub fn new(now: i32, avg: i32, charge: i32, energy: i64, cycles: i32, health: i32) -> Self {
        Self {
            current_ua: current_amperes(now).map(|_| now),
            average_ua: current_amperes(avg).map(|_| avg),
            charge_uah: (charge >= 0).then_some(charge),
            energy_nwh: (energy >= 0).then_some(energy),
            cycles: (cycles >= 0).then_some(cycles),
            health: match health {
                2 => Some("Good"),
                3 => Some("Overheat"),
                4 => Some("Dead"),
                5 => Some("Over voltage"),
                6 => Some("Unspecified failure"),
                7 => Some("Cold"),
                _ => None,
            },
        }
    }
}

impl BatteryReading {
    /// Build a reading from `ACTION_BATTERY_CHANGED` extras. `None` when the
    /// level is unusable, which the guest shows as no battery.
    #[allow(clippy::too_many_arguments)]
    pub fn from_android(
        present: bool,
        level: i32,
        scale: i32,
        status: i32,
        plugged: i32,
        temperature_decicelsius: i32,
        voltage_millivolts: i32,
        technology: Option<String>,
        time_to_full_millis: i64,
        current_amperes: Option<f64>,
    ) -> Option<Self> {
        if !present {
            return Some(Self::absent());
        }
        if scale <= 0 || !(0..=scale).contains(&level) {
            return None;
        }
        let percent = (f64::from(level) * 100.0 / f64::from(scale)).clamp(0.0, 100.0);
        let source = match plugged {
            0 => None,
            p if p & PLUGGED_AC != 0 => Some("ac"),
            p if p & PLUGGED_USB != 0 => Some("usb"),
            p if p & PLUGGED_WIRELESS != 0 => Some("wireless"),
            p if p & PLUGGED_DOCK != 0 => Some("dock"),
            _ => Some("other"),
        };
        let state = match status {
            STATUS_CHARGING => ChargeState::Charging,
            STATUS_DISCHARGING => ChargeState::Discharging,
            // Plugged in but held (charge limit, battery protection).
            STATUS_NOT_CHARGING if source.is_some() => ChargeState::PendingCharge,
            STATUS_NOT_CHARGING => ChargeState::Discharging,
            STATUS_FULL => ChargeState::FullyCharged,
            _ => ChargeState::Unknown,
        };
        // Zero and subzero temperatures are valid. Missing temperature uses i32::MIN.
        let voltage = (voltage_millivolts > 0).then(|| f64::from(voltage_millivolts) / 1000.0);
        let power_watts = current_amperes
            .zip(voltage)
            .map(|(amperes, volts)| amperes * volts)
            .filter(|watts| (MIN_REPORTABLE_WATTS..=MAX_PLAUSIBLE_WATTS).contains(watts));
        Some(Self {
            present: true,
            percent,
            state,
            source,
            temperature_celsius: ((-1000..=1500).contains(&temperature_decicelsius))
                .then(|| f64::from(temperature_decicelsius) / 10.0),
            voltage,
            technology: technology
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty() && value.len() <= 32),
            time_to_full_secs: (state == ChargeState::Charging && time_to_full_millis > 0)
                .then_some(time_to_full_millis / 1000),
            power_watts,
            counters: BatteryCounters::default(),
        })
    }

    pub fn absent() -> Self {
        Self {
            present: false,
            percent: 0.0,
            state: ChargeState::Unknown,
            source: None,
            temperature_celsius: None,
            voltage: None,
            technology: None,
            time_to_full_secs: None,
            power_watts: None,
            counters: BatteryCounters::default(),
        }
    }

    /// The `key=value` file `portal-upower` reads. Unknown values are left out.
    pub fn render(&self) -> String {
        let mut text = format!(
            "present={}\npercentage={:.1}\nstate={}\nonline={}\n",
            u8::from(self.present),
            self.percent,
            self.state as u8,
            u8::from(self.source.is_some()),
        );
        if let Some(source) = self.source {
            text.push_str(&format!("source={source}\n"));
        }
        if let Some(value) = self.temperature_celsius {
            text.push_str(&format!("temperature={value:.1}\n"));
        }
        if let Some(value) = self.voltage {
            text.push_str(&format!("voltage={value:.3}\n"));
        }
        if let Some(value) = &self.technology {
            let value: String = value
                .chars()
                .filter(|c| c.is_ascii_graphic() || *c == ' ')
                .collect();
            text.push_str(&format!("technology={value}\n"));
        }
        if let Some(value) = self.time_to_full_secs {
            text.push_str(&format!("time_to_full={value}\n"));
        }
        if let Some(value) = self.power_watts {
            // Keep two significant digits for small loads such as 0.032 W.
            let precision = if value < 0.1 { 3 } else { 2 };
            text.push_str(&format!("power={value:.precision$}\n"));
        }
        let c = &self.counters;
        for (name, value) in [
            ("current_now_ua", c.current_ua),
            ("current_avg_ua", c.average_ua),
            ("charge_uah", c.charge_uah),
            ("cycle_count", c.cycles),
        ] {
            if let Some(value) = value {
                text.push_str(&format!("{name}={value}\n"));
            }
        }
        if let Some(value) = c.energy_nwh {
            text.push_str(&format!("energy_nwh={value}\n"));
        }
        if let Some(value) = c.health {
            text.push_str(&format!("health={value}\n"));
        }
        text
    }

    /// Linux `power_supply` attributes. None removes a now-unavailable sensor
    /// from Portal's generated tree. Units here follow the kernel ABI.
    pub fn supply_files(&self) -> Vec<(&'static str, Option<String>)> {
        let c = &self.counters;
        let status = match self.state {
            ChargeState::Charging => "Charging",
            ChargeState::Discharging => "Discharging",
            ChargeState::FullyCharged => "Full",
            ChargeState::PendingCharge => "Not charging",
            ChargeState::Unknown => "Unknown",
        };
        let mut files = vec![
            ("type", Some("Battery".into())),
            ("present", Some(u8::from(self.present).to_string())),
            ("status", Some(status.into())),
            (
                "capacity",
                self.present.then(|| format!("{:.0}", self.percent)),
            ),
            (
                "technology",
                self.technology.as_ref().map(|v| {
                    v.chars()
                        .filter(|c| c.is_ascii_graphic() || *c == ' ')
                        .collect()
                }),
            ),
            (
                "voltage_now",
                self.voltage.map(|v| format!("{:.0}", v * 1e6)),
            ),
            (
                "temp",
                self.temperature_celsius.map(|v| format!("{:.0}", v * 10.0)),
            ),
            (
                "time_to_full_now",
                self.time_to_full_secs.map(|v| v.to_string()),
            ),
            ("current_now", c.current_ua.map(|v| v.to_string())),
            ("current_avg", c.average_ua.map(|v| v.to_string())),
            ("charge_now", c.charge_uah.map(|v| v.to_string())),
            ("energy_now", c.energy_nwh.map(|v| (v / 1000).to_string())),
            ("cycle_count", c.cycles.map(|v| v.to_string())),
            ("health", c.health.map(str::to_owned)),
            (
                "power_now",
                self.power_watts
                    .filter(|_| c.current_ua.is_some())
                    .map(|v| format!("{:.0}", v * 1e6)),
            ),
        ];
        let mut event = String::from("POWER_SUPPLY_NAME=BAT0\n");
        for (key, value) in &files {
            if let Some(v) = value {
                event.push_str(&format!("POWER_SUPPLY_{}={v}\n", key.to_ascii_uppercase()));
            }
        }
        files.push(("uevent", Some(event)));
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_supply_preserves_units_and_independent_counters() {
        let mut reading = BatteryReading::from_android(
            true,
            42,
            100,
            STATUS_DISCHARGING,
            0,
            -15,
            4000,
            Some("Li-ion".into()),
            -1,
            current_amperes(-8000),
        )
        .unwrap();
        reading.counters = BatteryCounters::new(-8000, -7000, 450_000, 1_800_000_000, 123, 2);
        let files: std::collections::HashMap<_, _> = reading.supply_files().into_iter().collect();
        for (key, value) in [
            ("capacity", "42"),
            ("current_now", "-8000"),
            ("current_avg", "-7000"),
            ("charge_now", "450000"),
            ("energy_now", "1800000"),
            ("cycle_count", "123"),
            ("voltage_now", "4000000"),
            ("power_now", "32000"),
            ("temp", "-15"),
            ("health", "Good"),
        ] {
            assert_eq!(files[key].as_deref(), Some(value));
        }
        assert!(files["uevent"]
            .as_ref()
            .unwrap()
            .contains("POWER_SUPPLY_CURRENT_NOW=-8000\n"));
        assert!(reading.render().contains("energy_nwh=1800000000\n"));
    }

    #[test]
    fn unavailable_counters_leave_no_stale_attributes() {
        let mut reading = BatteryReading::from_android(
            true,
            23,
            100,
            STATUS_CHARGING,
            PLUGGED_USB,
            i32::MIN,
            4000,
            None,
            -1,
            current_amperes(200_000),
        )
        .unwrap();
        reading.counters = BatteryCounters::new(i32::MIN, 200_000, i32::MIN, i64::MIN, -1, 1);
        let files: std::collections::HashMap<_, _> = reading.supply_files().into_iter().collect();
        for key in [
            "temp",
            "charge_now",
            "energy_now",
            "current_now",
            "power_now",
            "cycle_count",
            "health",
        ] {
            assert_eq!(files[key], None, "{key}");
        }
        assert_eq!(files["current_avg"].as_deref(), Some("200000"));
        assert!(reading.render().contains("power=0.80\n"));
    }

    #[test]
    fn maps_a_discharging_tablet() {
        let reading = BatteryReading::from_android(
            true,
            87,
            100,
            STATUS_DISCHARGING,
            0,
            312,
            4123,
            Some("Li-poly".into()),
            -1,
            current_amperes(-500_000),
        )
        .unwrap();
        assert_eq!(
            reading.render(),
            "present=1\npercentage=87.0\nstate=2\nonline=0\ntemperature=31.2\nvoltage=4.123\ntechnology=Li-poly\npower=2.06\n"
        );
    }

    #[test]
    fn normalizes_milliamps_and_microamps_by_device_evidence() {
        // Documented microamps.
        assert_eq!(normalize_current_ua(-1_250_000, false), Some(-1_250_000));
        assert_eq!(current_amperes(-1_250_000), Some(1.25));
        // OnePlus (OPLUS) reports milliamps, e.g. -5324 mA while fast-charging.
        assert_eq!(normalize_current_ua(-5324, false), Some(-5_324_000));
        assert_eq!(normalize_current_ua(-161, false), Some(-161_000));
        assert_eq!(current_amperes(-5_324_000), Some(5.324));
        // Once a device has proven microamps, small values stay microamps.
        assert!(proves_microamps(-450_000));
        assert!(!proves_microamps(-5324));
        assert!(!proves_microamps(i32::MIN));
        assert_eq!(normalize_current_ua(8000, true), Some(8000));
        assert_eq!(current_amperes(8000), Some(0.008));
        // Unsupported.
        assert_eq!(normalize_current_ua(i32::MIN, false), None);
        assert_eq!(normalize_current_ua(0, true), None);
    }

    #[test]
    fn power_needs_a_voltage_and_a_plausible_value() {
        let reading = |voltage, current| {
            BatteryReading::from_android(
                true,
                50,
                100,
                STATUS_CHARGING,
                PLUGGED_USB,
                300,
                voltage,
                None,
                -1,
                current,
            )
            .unwrap()
        };
        assert_eq!(
            reading(3577, Some(0.161)).render().lines().last(),
            Some("power=0.58")
        );
        assert_eq!(
            reading(4000, current_amperes(8000)).power_watts,
            Some(0.032)
        );
        assert!(reading(4000, current_amperes(8000))
            .render()
            .contains("power=0.032\n"));
        assert!(!reading(3532, current_amperes(-61))
            .render()
            .contains("power="));
        assert_eq!(reading(0, Some(0.161)).power_watts, None);
        assert_eq!(reading(3577, None).power_watts, None);
        assert_eq!(reading(4000, Some(2000.0)).power_watts, None);
    }

    #[test]
    fn maps_charging_and_held_charge() {
        let charging = BatteryReading::from_android(
            true,
            40,
            100,
            STATUS_CHARGING,
            PLUGGED_USB,
            0,
            0,
            None,
            1_800_000,
            None,
        )
        .unwrap();
        assert_eq!(charging.state, ChargeState::Charging);
        assert_eq!(charging.source, Some("usb"));
        assert_eq!(charging.time_to_full_secs, Some(1800));
        let held = BatteryReading::from_android(
            true,
            80,
            100,
            STATUS_NOT_CHARGING,
            PLUGGED_AC,
            0,
            0,
            None,
            -1,
            None,
        )
        .unwrap();
        assert_eq!(held.state, ChargeState::PendingCharge);
        let full = BatteryReading::from_android(
            true,
            100,
            100,
            STATUS_FULL,
            PLUGGED_AC,
            0,
            0,
            None,
            0,
            None,
        )
        .unwrap();
        assert_eq!(full.state, ChargeState::FullyCharged);
        assert!(full.render().contains("online=1\nsource=ac\n"));
    }

    #[test]
    fn scales_levels_and_rejects_bad_ones() {
        let reading =
            BatteryReading::from_android(true, 3, 4, STATUS_DISCHARGING, 0, 0, 0, None, 0, None)
                .unwrap();
        assert_eq!(reading.percent, 75.0);
        assert_eq!(
            BatteryReading::from_android(true, 5, 0, 0, 0, 0, 0, None, 0, None),
            None
        );
        assert_eq!(
            BatteryReading::from_android(true, 120, 100, 0, 0, 0, 0, None, 0, None),
            None
        );
    }

    #[test]
    fn a_device_without_a_battery_says_so() {
        let reading =
            BatteryReading::from_android(false, -1, -1, 1, PLUGGED_AC, 0, 0, None, 0, None)
                .unwrap();
        assert_eq!(
            reading.render(),
            "present=0\npercentage=0.0\nstate=0\nonline=0\n"
        );
    }
}
