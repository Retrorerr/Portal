//! The Android battery as the guest's UPower service reads it.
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
/// because some devices report milliamps despite the documented µA.
pub const MICROAMPS_EVIDENCE: u32 = 30_000;
/// Above this the reading is garbage rather than a real draw or charge.
const MAX_PLAUSIBLE_WATTS: f64 = 250.0;

/// Whether a raw `BATTERY_PROPERTY_CURRENT_NOW` value proves the device
/// reports microamps.
pub fn proves_microamps(raw: i32) -> bool {
    raw != i32::MIN && raw.unsigned_abs() >= MICROAMPS_EVIDENCE
}

/// The magnitude in amperes of a raw `BATTERY_PROPERTY_CURRENT_NOW` (or
/// `CURRENT_AVERAGE`) value. Android documents microamps, positive while
/// charging, but devices also report milliamps or the opposite sign, so the
/// sign is dropped (the direction comes from the status) and small values
/// count as milliamps until the device has shown it reports microamps.
/// `None` when the property is unsupported (`i32::MIN`, or 0).
pub fn current_amperes(raw: i32, reports_microamps: bool) -> Option<f64> {
    if raw == i32::MIN || raw == 0 {
        return None;
    }
    let magnitude = f64::from(raw.unsigned_abs());
    Some(if reports_microamps || proves_microamps(raw) {
        magnitude / 1_000_000.0
    } else {
        magnitude / 1000.0
    })
}

/// UPower's `State` values.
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
    /// Power into or out of the battery, in watts, unsigned like UPower's
    /// `EnergyRate`.
    pub power_watts: Option<f64>,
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
        // Android reports -1 or 0 when the sensor is missing.
        let voltage = (voltage_millivolts > 0).then(|| f64::from(voltage_millivolts) / 1000.0);
        let power_watts = current_amperes
            .zip(voltage)
            .map(|(amperes, volts)| amperes * volts)
            .filter(|watts| watts.is_finite() && *watts > 0.0 && *watts <= MAX_PLAUSIBLE_WATTS);
        Some(Self {
            present: true,
            percent,
            state,
            source,
            temperature_celsius: (temperature_decicelsius > 0)
                .then(|| f64::from(temperature_decicelsius) / 10.0),
            voltage,
            technology: technology
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty() && value.len() <= 32),
            time_to_full_secs: (state == ChargeState::Charging && time_to_full_millis > 0)
                .then_some(time_to_full_millis / 1000),
            power_watts,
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
            // Centiwatts: fine enough for an idle phone, coarse enough that
            // sensor noise does not rewrite the file on every poll.
            text.push_str(&format!("power={value:.2}\n"));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            current_amperes(-500_000, false),
        )
        .unwrap();
        assert_eq!(
            reading.render(),
            "present=1\npercentage=87.0\nstate=2\nonline=0\ntemperature=31.2\nvoltage=4.123\ntechnology=Li-poly\npower=2.06\n"
        );
    }

    #[test]
    fn reads_the_current_in_either_unit_and_sign() {
        // Documented: microamps, negative while discharging.
        assert_eq!(current_amperes(-1_250_000, false), Some(1.25));
        // OnePlus (OPLUS) reports milliamps, negative while charging.
        assert_eq!(current_amperes(-161, false), Some(0.161));
        assert_eq!(current_amperes(2400, false), Some(2.4));
        // Once a device has shown microamps, small values stay microamps.
        assert!(proves_microamps(-450_000));
        assert!(!proves_microamps(-2400));
        assert!(!proves_microamps(i32::MIN));
        assert_eq!(current_amperes(8000, true), Some(0.008));
        // Unsupported.
        assert_eq!(current_amperes(i32::MIN, false), None);
        assert_eq!(current_amperes(0, true), None);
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
