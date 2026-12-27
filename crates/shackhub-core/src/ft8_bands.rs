// SPDX-License-Identifier: GPL-3.0-or-later
//! Where the FT8 and FT4 stations are on each band, for controller buttons:
//! `radio.x.ft8.band` and `radio.x.ft4.band` take a band, `next` or
//! `previous`. With bands behind it, such as `next 80m 40m 20m`, only those
//! are visited. The panel has the same list with more in `web/panels.js`.

use crate::engine::band_of;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Ft8,
    Ft4,
}

/// Below this receive filter width (Hz) stations are missing.
pub const NARROW: f64 = 2500.0;
pub const WIDE: f64 = 3000.0;

/// The frequencies of WSJT-X 3.0.2, in Hz.
const FT8: &[(&str, f64)] = &[
    ("160m", 1_840_000.0),
    ("80m", 3_573_000.0),
    ("60m", 5_357_000.0),
    ("40m", 7_074_000.0),
    ("30m", 10_136_000.0),
    ("20m", 14_074_000.0),
    ("17m", 18_100_000.0),
    ("15m", 21_074_000.0),
    ("12m", 24_915_000.0),
    ("10m", 28_074_000.0),
    ("6m", 50_313_000.0),
    ("2m", 144_174_000.0),
    ("70cm", 432_174_000.0),
];
const FT4: &[(&str, f64)] = &[
    ("80m", 3_575_000.0),
    ("60m", 5_357_000.0),
    ("40m", 7_047_500.0),
    ("30m", 10_140_000.0),
    ("20m", 14_080_000.0),
    ("17m", 18_104_000.0),
    ("15m", 21_140_000.0),
    ("12m", 24_919_000.0),
    ("10m", 28_180_000.0),
    ("6m", 50_318_000.0),
    ("2m", 144_170_000.0),
];
const FT4_80M_REGION_3: f64 = 3_568_000.0;

/// The radio and the mode if this key asks for an FT8 or FT4 band.
pub fn asked(key: &str) -> Option<(&str, Mode)> {
    let (radio, mode) = match key.strip_suffix(".ft8.band") {
        Some(r) => (r, Mode::Ft8),
        None => (key.strip_suffix(".ft4.band")?, Mode::Ft4),
    };
    radio.starts_with("radio.").then_some((radio, mode))
}

/// Whether the radio is in a mode that receives the upper sideband.
pub fn is_upper(mode: &str) -> bool {
    ["USB", "DIGU", "DATA-U", "USB-D", "PKTUSB"]
        .iter()
        .any(|m| m.eq_ignore_ascii_case(mode))
}

/// The dial frequency for a wish, from where the radio is.
pub fn find(mode: Mode, wish: &str, hz: f64, region: u8) -> Result<f64, String> {
    let table = match mode {
        Mode::Ft8 => FT8,
        Mode::Ft4 => FT4,
    };
    let dial = |band: &str| {
        let (name, hz) = table
            .iter()
            .find(|(b, _)| b.eq_ignore_ascii_case(band))
            .ok_or_else(|| format!("no frequency is known for '{band}'"))?;
        let own = mode == Mode::Ft4 && region == 3 && *name == "80m";
        Ok::<_, String>(if own { FT4_80M_REGION_3 } else { *hz })
    };
    let mut words = wish.split([' ', ',']).filter(|w| !w.is_empty());
    let first = words.next().ok_or("name a band, next or previous")?;
    let up = match first.to_ascii_lowercase().as_str() {
        "next" => true,
        "previous" | "prev" => false,
        _ => return dial(first),
    };
    let mut stops = words.map(dial).collect::<Result<Vec<_>, _>>()?;
    if stops.is_empty() {
        // Short wave: not every radio can do more.
        let short_wave = table.iter().filter(|(_, hz)| *hz < 30e6);
        stops = short_wave.map(|(b, _)| dial(b)).collect::<Result<_, _>>()?;
    }
    stops.sort_by(f64::total_cmp);
    stops.dedup();
    // From elsewhere on a band first to its own frequency.
    let here = band_of(hz);
    let own = stops.iter().find(|s| band_of(**s) == here);
    if let Some(own) = own.filter(|s| !here.is_empty() && (**s - hz).abs() > 1.0) {
        return Ok(*own);
    }
    let next = if up {
        stops.iter().find(|s| **s > hz + 1.0).or(stops.first())
    } else {
        stops.iter().rfind(|s| **s < hz - 1.0).or(stops.last())
    };
    next.copied().ok_or_else(|| "name a band".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_through_the_bands() {
        let go = |wish: &str, khz: f64| find(Mode::Ft8, wish, khz * 1e3, 1).map(|hz| hz / 1e3);
        assert_eq!(go("next", 14_074.0), Ok(18_100.0));
        assert_eq!(go("previous", 14_074.0), Ok(10_136.0));
        assert_eq!(go("next", 14_200.0), Ok(14_074.0));
        assert_eq!(go("next", 28_074.0), Ok(1_840.0));
        assert_eq!(go("previous", 1_840.0), Ok(28_074.0));
        // From a frequency outside the bands, and on a band without a stop.
        assert_eq!(go("next", 9_500.0), Ok(10_136.0));
        assert_eq!(go("next 80m 40m 20m", 10_120.0), Ok(14_074.0));
        assert_eq!(go("next 20m, 40m, 80m", 14_074.0), Ok(3_573.0));
        assert_eq!(go("6M", 14_074.0), Ok(50_313.0));
        assert!(go("11m", 14_074.0).is_err() && go("", 14_074.0).is_err());
        assert!(go("next 11m", 14_074.0).is_err());
        assert_eq!(find(Mode::Ft4, "80m", 0.0, 3), Ok(3_568_000.0));
        assert_eq!(find(Mode::Ft4, "80m", 0.0, 1), Ok(3_575_000.0));
    }

    /// The panel's list has to say the same.
    #[test]
    fn same_as_in_the_panel() {
        let js = include_str!("../../shackhub/web/panels.js");
        for (mode, table) in [("ft8", FT8), ("ft4", FT4)] {
            let list = js.split(&format!("    {mode}: [[")).nth(1).unwrap();
            let list = list.split("]],").next().unwrap();
            for (band, hz) in table {
                let at = band.find(|c: char| c.is_alphabetic()).unwrap();
                let entry = format!("\"{} {}\", {}", &band[..at], &band[at..], hz / 1e3);
                assert!(list.contains(&entry), "{mode}: {entry}");
            }
        }
    }
}
