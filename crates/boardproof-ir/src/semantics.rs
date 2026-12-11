use crate::Properties;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ComponentRole {
    Resistor,
    Capacitor,
    Inductor,
    Diode,
    Led,
    Transistor,
    Ic,
    Regulator,
    Crystal,
    Connector,
    UsbC,
    RelayOrSolenoid,
    Motor,
    TestPoint,
    MountingHole,
    Unknown,
}

impl ComponentRole {
    pub fn classify(reference: &str, library: &str) -> Self {
        let lib = library.to_ascii_lowercase();
        if (lib.contains("usb_c") || lib.contains("usb-c") || lib.contains("type-c"))
            && (lib.contains("receptacle") || reference.starts_with(['J', 'P']))
        {
            return Self::UsbC;
        }
        if lib.contains("regulator") {
            return Self::Regulator;
        }
        if lib.contains("mountinghole") {
            return Self::MountingHole;
        }
        if lib.contains("led") && reference.starts_with('D') {
            return Self::Led;
        }
        match reference.trim_end_matches(|c: char| c.is_ascii_digit() || c == '?') {
            "R" | "RN" => Self::Resistor,
            "C" => Self::Capacitor,
            "L" => Self::Inductor,
            "D" => Self::Diode,
            "Q" => Self::Transistor,
            "U" | "IC" => Self::Ic,
            "Y" | "X" | "XTAL" => Self::Crystal,
            "J" | "P" => Self::Connector,
            "K" | "RLY" | "SOL" => Self::RelayOrSolenoid,
            "M" => Self::Motor,
            "TP" => Self::TestPoint,
            "H" => Self::MountingHole,
            _ => {
                // Fall back to standard KiCad `Device:*` library symbols when
                // schematics use subcircuit-prefixed designators (e.g. `Ca1`, `Ru1`).
                if let Some(sym) = lib.strip_prefix("device:") {
                    if sym == "c" || sym.starts_with("c_") || sym == "cp" || sym.starts_with("cp_")
                    {
                        return Self::Capacitor;
                    }
                    if sym == "r" || sym.starts_with("r_") {
                        return Self::Resistor;
                    }
                    if sym == "l"
                        || sym.starts_with("l_")
                        || sym == "ferritebead"
                        || sym.starts_with("ferritebead_")
                    {
                        return Self::Inductor;
                    }
                    if sym == "d" || sym.starts_with("d_") {
                        return Self::Diode;
                    }
                }
                Self::Unknown
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EngineeringValue {
    pub resistance_ohm: Option<f64>,
    pub capacitance_f: Option<f64>,
    pub inductance_h: Option<f64>,
    pub rating_v: Option<f64>,
}

fn decimal(s: &str) -> Option<f64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn quantity(s: &str, role: ComponentRole) -> Option<f64> {
    // Strip only an explicit numeric tolerance, never arbitrary trailing notes.
    let s = s
        .strip_suffix("%)")
        .and_then(|v| v.rsplit_once('('))
        .filter(|(_, pct)| {
            decimal(pct.strip_prefix('±').unwrap_or(pct)).is_some_and(|n| n <= 100.0)
        })
        .map_or(s, |(nominal, _)| nominal);
    let units: &[&str] = match role {
        ComponentRole::Resistor => &["ohm", "Ω", "Ω"],
        ComponentRole::Capacitor => &["F"],
        ComponentRole::Inductor => &["H"],
        _ => return None,
    };
    let stripped = units.iter().find_map(|u| {
        let (num, suffix) = s.split_at_checked(s.len().checked_sub(u.len())?)?;
        suffix.eq_ignore_ascii_case(u).then_some(num)
    });
    let s = stripped.unwrap_or(s);
    if let Some(v) = decimal(s) {
        return (stripped.is_some() || role == ComponentRole::Resistor).then_some(v);
    }
    let at = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (whole, tail) = s.split_at(at);
    let prefix = tail.chars().next()?;
    let frac = &tail[prefix.len_utf8()..];
    let scale = match prefix {
        'p' | 'P' => 1e-12,
        'n' | 'N' => 1e-9,
        'u' | 'U' | 'µ' | 'μ' => 1e-6,
        'm' => 1e-3,
        'R' | 'r' if role == ComponentRole::Resistor => 1.,
        'K' | 'k' => 1e3,
        'M' if role == ComponentRole::Resistor => 1e6,
        'G' => 1e9,
        _ => return None,
    };
    let number = if frac.is_empty() {
        decimal(whole)?
    } else {
        if whole.contains('.') || !frac.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        decimal(&format!("{whole}.{frac}"))?
    };
    let v = number * scale;
    v.is_finite().then_some(v)
}

impl EngineeringValue {
    pub fn parse(value: &str, role: ComponentRole, properties: &Properties) -> Self {
        let voltage = |s: &str| decimal(s.trim().strip_suffix(['V', 'v'])?.trim());
        let parts: Vec<_> = value
            .split(|c: char| c.is_whitespace() || matches!(c, '/' | ','))
            .filter(|s| !s.is_empty())
            .collect();
        let mut rating = parts.iter().enumerate().find_map(|(i, s)| {
            voltage(s).or_else(|| {
                if s.eq_ignore_ascii_case("V") && i > 0 {
                    decimal(parts[i - 1])
                } else {
                    None
                }
            })
        });
        for key in ["MaxVoltage", "Voltage", "Rating"] {
            if let Some(v) = properties
                .get(key)
                .and_then(|s| voltage(s).or_else(|| decimal(s.trim())))
            {
                rating = Some(v);
                break;
            }
        }
        // Accept spaced units (e.g. "10 uF") without consuming a tolerance or rating.
        let v = parts.iter().enumerate().find_map(|(i, &part)| {
            if let Some(&unit) = parts.get(i + 1) {
                if unit.eq_ignore_ascii_case("V") || unit == "%" {
                    return None;
                }
                if decimal(part).is_some() && unit.chars().all(char::is_alphabetic) {
                    if let Some(value) = quantity(&format!("{part}{unit}"), role) {
                        return Some(value);
                    }
                }
            }
            quantity(part, role)
        });
        Self {
            resistance_ohm: (role == ComponentRole::Resistor).then_some(v).flatten(),
            capacitance_f: (role == ComponentRole::Capacitor).then_some(v).flatten(),
            inductance_h: (role == ComponentRole::Inductor).then_some(v).flatten(),
            rating_v: rating,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetRole {
    Ground,
    PowerRail,
    I2c,
    Usb,
    I2cSda,
    I2cScl,
    UsbDp,
    UsbDm,
    UsbCc,
    Clock,
    Spi,
    ResetOrEnable,
    HighSpeedGeneric,
    Signal,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoltageSource {
    ExplicitConfig,
    InferredFromName,
    Unknown,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Net {
    pub role: NetRole,
    pub variable_voltage: bool,
    pub nominal_voltage_v: Option<f64>,
    pub max_voltage_v: Option<f64>,
    pub voltage_source: VoltageSource,
}

impl Net {
    pub fn classify(name: &str) -> Self {
        let leaf = name.rsplit('/').next().unwrap_or(name).to_ascii_uppercase();
        let token = leaf
            .rsplit('_')
            .next()
            .unwrap_or(&leaf)
            .trim_start_matches('+');
        let fields = leaf.split('_');
        let status = fields.clone().any(|s| {
            matches!(
                s,
                "SENSE" | "DETECT" | "MON" | "OK" | "GOOD" | "PG" | "PGOOD" | "EN" | "FAULT" | "OC"
            )
        });
        let volts = fields.clone().filter(|_| !status).find_map(|s| {
            let unsigned = s.strip_prefix(['+', '-']).unwrap_or(s);
            let (int, frac) = unsigned.split_once('V')?;
            if int.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let v = if frac.is_empty() {
                decimal(int)?
            } else {
                if !int.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                decimal(&format!("{int}.{frac}"))?
            };
            Some(if s.starts_with('-') { -v } else { v })
        });
        let variable_voltage = !status
            && (leaf == "V_EXT"
                || fields
                    .clone()
                    .any(|s| matches!(s, "VBUS" | "VBAT" | "VIN" | "PVIN" | "VSYS")));
        let role = match leaf.as_str() {
            "GND" | "AGND" | "DGND" | "PGND" | "VSS" | "0V" | "GNDA" | "GNDD" | "VSSA" | "VSSD"
            | "GND_ANA" | "GND_DIG" => NetRole::Ground,
            "VCC" | "VDD" | "VMOT" | "AVDD" | "VDDA" | "VDDIO" => NetRole::PowerRail,
            _ if variable_voltage || volts.is_some() => NetRole::PowerRail,
            _ if leaf.ends_with("SDA") => NetRole::I2cSda,
            _ if leaf.ends_with("SCL") => NetRole::I2cScl,
            "D+" | "USB_D+" | "USB_DP" => NetRole::UsbDp,
            "D-" | "USB_D-" | "USB_DM" => NetRole::UsbDm,
            _ if leaf.ends_with("CC1") || leaf.ends_with("CC2") => NetRole::UsbCc,
            _ if leaf.contains("SPI") || matches!(token, "MISO" | "MOSI" | "SCK") => NetRole::Spi,
            _ if leaf.contains("CLK") || leaf.contains("CLOCK") => NetRole::Clock,
            "EN" | "RESET" | "NRST" | "RST" => NetRole::ResetOrEnable,
            _ => NetRole::Signal,
        };
        Self {
            role,
            variable_voltage,
            nominal_voltage_v: volts,
            max_voltage_v: if variable_voltage {
                None
            } else {
                volts.map(f64::abs)
            },
            voltage_source: if volts.is_some() {
                VoltageSource::InferredFromName
            } else {
                VoltageSource::Unknown
            },
        }
    }
    pub fn apply_voltage(&mut self, nominal: Option<f64>, maximum: Option<f64>) {
        if nominal.is_some() || maximum.is_some() {
            self.voltage_source = VoltageSource::ExplicitConfig;
            self.nominal_voltage_v = nominal.or(self.nominal_voltage_v);
            self.max_voltage_v = maximum.or(if self.variable_voltage {
                None
            } else {
                self.nominal_voltage_v.map(f64::abs)
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn value_notation_and_voltage() {
        use ComponentRole::*;
        for (s, role, want, rating) in [
            ("4k7", Resistor, 4700., None),
            ("5.1k 1%", Resistor, 5100., None),
            ("1 uF 2.5 V X7R", Capacitor, 1e-6, Some(2.5)),
            ("5.1K", Resistor, 5100., None),
            ("5.1K(1%)", Resistor, 5100., None),
            ("4k7(±0.5%)", Resistor, 4700., None),
            ("100nF", Capacitor, 1e-7, None),
            ("0.1u", Capacitor, 1e-7, None),
            ("22p", Capacitor, 22e-12, None),
            ("10µF 16V", Capacitor, 1e-5, Some(16.)),
            ("1MΩ", Resistor, 1e6, None),
            ("0R", Resistor, 0., None),
            ("4u7/25V", Capacitor, 4.7e-6, Some(25.)),
            ("4.7µH", Inductor, 4.7e-6, None),
        ] {
            let v = EngineeringValue::parse(s, role, &Properties::new());
            let actual = v
                .capacitance_f
                .or(v.resistance_ohm)
                .or(v.inductance_h)
                .unwrap();
            assert!((actual - want).abs() <= want * 1e-12, "{s}");
            assert_eq!(v.rating_v, rating);
        }
        for s in [
            "",
            "NaN",
            "4k?",
            "1..2",
            "10µFjunk",
            "10µF(DNP)",
            "10µF(x%)",
            "10µF(±±5%)",
        ] {
            assert_eq!(
                EngineeringValue::parse(s, Capacitor, &Properties::new()).capacitance_f,
                None
            );
        }
        for (n, v) in [
            ("VDD_1V8", Some(1.8)),
            ("+3V3", Some(3.3)),
            ("VBUS", None),
            ("VIN", None),
        ] {
            assert_eq!(Net::classify(n).max_voltage_v, v);
        }
        for (reference, lib, want) in [
            ("Ca1", "Device:C", Capacitor),
            ("Cb2", "Device:C_Small", Capacitor),
            ("Ru1", "Device:R", Resistor),
            ("FB1", "Device:FerriteBead", Inductor),
            ("Dz1", "Device:D_Schottky", Diode),
        ] {
            assert_eq!(ComponentRole::classify(reference, lib), want);
        }
    }
}
