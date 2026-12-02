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
        Some(Self {
            present: true,
            percent,
            state,
            source,
            // Android reports -1 or 0 when the sensor is missing.
            temperature_celsius: (temperature_decicelsius > 0)
                .then(|| f64::from(temperature_decicelsius) / 10.0),
            voltage: (voltage_millivolts > 0).then(|| f64::from(voltage_millivolts) / 1000.0),
            technology: technology
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty() && value.len() <= 32),
            time_to_full_secs: (state == ChargeState::Charging && time_to_full_millis > 0)
                .then_some(time_to_full_millis / 1000),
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
        )
        .unwrap();
        assert_eq!(
            reading.render(),
            "present=1\npercentage=87.0\nstate=2\nonline=0\ntemperature=31.2\nvoltage=4.123\ntechnology=Li-poly\n"
        );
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
        )
        .unwrap();
        assert_eq!(held.state, ChargeState::PendingCharge);
        let full =
            BatteryReading::from_android(true, 100, 100, STATUS_FULL, PLUGGED_AC, 0, 0, None, 0)
                .unwrap();
        assert_eq!(full.state, ChargeState::FullyCharged);
        assert!(full.render().contains("online=1\nsource=ac\n"));
    }

    #[test]
    fn scales_levels_and_rejects_bad_ones() {
        let reading =
            BatteryReading::from_android(true, 3, 4, STATUS_DISCHARGING, 0, 0, 0, None, 0).unwrap();
        assert_eq!(reading.percent, 75.0);
        assert_eq!(
            BatteryReading::from_android(true, 5, 0, 0, 0, 0, 0, None, 0),
            None
        );
        assert_eq!(
            BatteryReading::from_android(true, 120, 100, 0, 0, 0, 0, None, 0),
            None
        );
    }

    #[test]
    fn a_device_without_a_battery_says_so() {
        let reading =
            BatteryReading::from_android(false, -1, -1, 1, PLUGGED_AC, 0, 0, None, 0).unwrap();
        assert_eq!(
            reading.render(),
            "present=0\npercentage=0.0\nstate=0\nonline=0\n"
        );
    }
}
