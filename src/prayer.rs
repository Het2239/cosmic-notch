//! Prayer times, calculated locally from coordinates (plan.md 11.1).
//!
//! The sun's declination and the equation of time come from the usual
//! low-precision solar formulas (good to about a minute); each prayer is
//! the time the sun reaches a given altitude. No network is involved.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Method {
    /// Sun this far below the horizon at Fajr (degrees).
    pub fajr: f64,
    /// Isha: an angle below the horizon, or minutes after Maghrib.
    pub isha: Isha,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Isha {
    Angle(f64),
    Minutes(f64),
}

impl Method {
    /// By name, as in the config: karachi, mwl, isna, egypt, makkah.
    pub fn named(name: &str) -> Option<Self> {
        let m = |fajr, isha| Some(Method { fajr, isha });
        match name.to_ascii_lowercase().as_str() {
            "karachi" => m(18.0, Isha::Angle(18.0)),
            "mwl" => m(18.0, Isha::Angle(17.0)),
            "isna" => m(15.0, Isha::Angle(15.0)),
            "egypt" => m(19.5, Isha::Angle(17.5)),
            "makkah" => m(18.5, Isha::Minutes(90.0)),
            _ => None,
        }
    }
}

pub const NAMES: [&str; 6] = ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha"];

/// Times as hours after local midnight (e.g. 13.5 = 13:30); `None` where
/// the sun never reaches the angle (far north in summer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Times(pub [Option<f64>; 6]);

/// Where: degrees north and east, and the UTC offset in hours that day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub lat: f64,
    pub lng: f64,
    pub tz: f64,
}

/// `hanafi`: Asr when shadows are twice an object's length instead of once.
pub fn times((year, month, day): (i32, u32, u32), Place { lat, lng, tz }: Place, method: Method, hanafi: bool) -> Times {
    let jd = julian_day(year, month, day) - lng / 360.0; // local noon, roughly
    let (decl, eqt) = sun(jd);
    let noon = 12.0 + tz - lng / 15.0 - eqt;
    let rad = |d: f64| d * PI / 180.0;
    let deg = |r: f64| r * 180.0 / PI;
    // Hours from noon until the sun is at `alt` degrees.
    let span = |alt: f64| -> Option<f64> {
        let c = (rad(alt).sin() - rad(lat).sin() * rad(decl).sin()) / (rad(lat).cos() * rad(decl).cos());
        (-1.0..=1.0).contains(&c).then(|| deg(c.acos()) / 15.0)
    };
    let factor = if hanafi { 2.0 } else { 1.0 };
    let asr_alt = deg((1.0 / (factor + rad((lat - decl).abs()).tan())).atan());
    let sunset = span(-0.833).map(|t| noon + t);
    let isha = match method.isha {
        Isha::Angle(a) => span(-a).map(|t| noon + t),
        Isha::Minutes(m) => sunset.map(|s| s + m / 60.0),
    };
    Times([
        span(-method.fajr).map(|t| noon - t),
        span(-0.833).map(|t| noon - t),
        Some(noon + 1.0 / 60.0), // a minute after the sun's highest point
        span(asr_alt).map(|t| noon + t),
        sunset,
        isha,
    ])
}

fn julian_day(y: i32, m: u32, d: u32) -> f64 {
    let (y, m) = if m <= 2 { (y - 1, m + 12) } else { (y, m) };
    let a = (y as f64 / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y as f64 + 4716.0)).floor() + (30.6001 * (m as f64 + 1.0)).floor() + d as f64 + b - 1524.5
}

/// Declination (degrees) and equation of time (hours) for a Julian day.
fn sun(jd: f64) -> (f64, f64) {
    let rad = |d: f64| d * PI / 180.0;
    let d = jd - 2_451_545.0;
    let g = (357.529 + 0.985_600_28 * d).rem_euclid(360.0);
    let q = (280.459 + 0.985_647_36 * d).rem_euclid(360.0);
    let l = (q + 1.915 * rad(g).sin() + 0.020 * rad(2.0 * g).sin()).rem_euclid(360.0);
    let e = 23.439 - 0.000_000_36 * d;
    let ra = (rad(e).cos() * rad(l).sin()).atan2(rad(l).cos()).to_degrees().rem_euclid(360.0) / 15.0;
    let decl = (rad(e).sin() * rad(l).sin()).asin().to_degrees();
    let mut eqt = q / 15.0 - ra;
    // Keep it near zero (it is at most about ±16 minutes).
    while eqt > 12.0 {
        eqt -= 24.0;
    }
    while eqt < -12.0 {
        eqt += 24.0;
    }
    (decl, eqt)
}

/// "13:05" (or "1:05 PM").
pub fn clock(hours: f64, military: bool) -> String {
    let mins = (hours * 60.0).round() as i64;
    let (h, m) = ((mins / 60).rem_euclid(24), mins.rem_euclid(60));
    if military {
        format!("{h:02}:{m:02}")
    } else {
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        format!("{h12}:{m:02} {}", if h < 12 { "AM" } else { "PM" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hm(h: f64) -> (i64, i64) {
        let m = (h * 60.0).round() as i64;
        (m / 60, m % 60)
    }

    #[test]
    fn london_midsummer_sun() {
        // Published: sunrise 04:43, sunset 21:21 (BST) on 21 June.
        let t = times((2026, 6, 21), Place { lat: 51.5074, lng: -0.1278, tz: 1.0 }, Method::named("mwl").unwrap(), false);
        let close = |got: Option<f64>, h: i64, m: i64| {
            let g = got.unwrap();
            ((g * 60.0) - (h * 60 + m) as f64).abs() <= 3.0
        };
        assert!(close(t.0[1], 4, 43), "sunrise {:?}", hm(t.0[1].unwrap()));
        assert!(close(t.0[4], 21, 21), "sunset {:?}", hm(t.0[4].unwrap()));
        // 18° below the horizon never happens in a London June night.
        assert_eq!(t.0[0], None);
    }

    #[test]
    fn order_and_asr() {
        let t = times((2026, 12, 19), Place { lat: 23.0225, lng: 72.5714, tz: 5.5 }, Method::named("karachi").unwrap(), false);
        let v: Vec<f64> = t.0.iter().map(|x| x.unwrap()).collect();
        assert!(v.windows(2).all(|w| w[0] < w[1]), "{v:?}");
        let h = times((2026, 12, 19), Place { lat: 23.0225, lng: 72.5714, tz: 5.5 }, Method::named("karachi").unwrap(), true);
        assert!(h.0[3].unwrap() > t.0[3].unwrap()); // Hanafi Asr is later
        // Ahmedabad on 19 Dec: solar noon about 12:37 (72.57°E, UTC+5:30, EqT +3 min).
        let (dh, dm) = hm(v[2]);
        assert!(dh == 12 && (35..=40).contains(&dm), "dhuhr {dh}:{dm}");
        assert_eq!(clock(13.5, true), "13:30");
        assert_eq!(clock(13.5, false), "1:30 PM");
        assert_eq!(clock(0.25, false), "12:15 AM");
    }
}
