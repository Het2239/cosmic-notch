//! Weather from Open-Meteo (plan.md 11.5): free, no key. The place comes
//! from `[weather] city` (looked up once with Open-Meteo's geocoder) or
//! coordinates; the notch never guesses it from the IP address.

use std::time::Duration;

use serde_json::Value;

use crate::runtime;

#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    /// The place as Open-Meteo names it ("Ahmedabad").
    pub place: String,
    pub temp: f64,
    pub code: u32,
    pub is_day: bool,
    pub high: f64,
    pub low: f64,
    /// Chance of rain today, percent.
    pub rain_chance: Option<u32>,
    pub fahrenheit: bool,
}

impl Weather {
    pub fn describe(&self) -> &'static str {
        describe(self.code)
    }

    pub fn icon(&self) -> String {
        icon(self.code, self.is_day)
    }

    /// "21°"
    pub fn temp_text(&self) -> String {
        format!("{:.0}°", self.temp)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub city: String,
    pub lat: f64,
    pub lon: f64,
    pub fahrenheit: bool,
}

#[derive(Debug)]
pub enum Update {
    Weather(Weather),
    /// No place set, or it couldn't be found.
    NeedsPlace(String),
    Error(String),
}

/// Fetches now and every `every`; a new `Place` on the sender refetches.
pub fn start(place: Place, every: Duration) -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Place>) {
    let (tx, rx) = async_channel::unbounded();
    let (place_tx, mut places) = tokio::sync::mpsc::unbounded_channel::<Place>();
    runtime::handle().spawn(async move {
        let mut place = place;
        // (city, lat, lon) once looked up.
        let mut found: Option<(String, f64, f64)> = None;
        loop {
            let update = fetch_for(&place, &mut found).await;
            let failed = matches!(update, Update::Error(_));
            if tx.send(update).await.is_err() {
                return;
            }
            let wait = if failed { Duration::from_secs(60) } else { every };
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                p = places.recv() => match p {
                    Some(p) => {
                        if p.city != place.city || p.lat != place.lat || p.lon != place.lon {
                            found = None;
                        }
                        place = p;
                    }
                    None => return,
                },
            }
        }
    });
    (rx, place_tx)
}

async fn fetch_for(place: &Place, found: &mut Option<(String, f64, f64)>) -> Update {
    if found.is_none() {
        if place.lat != 0.0 || place.lon != 0.0 {
            *found = Some((place.city.clone(), place.lat, place.lon));
        } else if place.city.trim().is_empty() {
            return Update::NeedsPlace(String::new());
        } else {
            match geocode(&place.city).await {
                Ok(Some(f)) => *found = Some(f),
                Ok(None) => return Update::NeedsPlace(format!("Couldn't find “{}”.", place.city)),
                Err(e) => return Update::Error(e),
            }
        }
    }
    let (name, lat, lon) = found.clone().expect("found");
    match forecast(lat, lon, place.fahrenheit).await {
        Ok(mut w) => {
            w.place = name;
            Update::Weather(w)
        }
        Err(e) => Update::Error(e),
    }
}

/// City name → (name, latitude, longitude).
pub async fn geocode(city: &str) -> Result<Option<(String, f64, f64)>, String> {
    let v: Value = runtime::http()
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query(&[("name", city.trim()), ("count", "1"), ("language", "en"), ("format", "json")])
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("can't reach the weather service: {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let r = &v["results"][0];
    Ok(match (r["name"].as_str(), r["latitude"].as_f64(), r["longitude"].as_f64()) {
        (Some(n), Some(la), Some(lo)) => Some((n.to_owned(), la, lo)),
        _ => None,
    })
}

pub async fn forecast(lat: f64, lon: f64, fahrenheit: bool) -> Result<Weather, String> {
    let (lat, lon) = (format!("{lat:.4}"), format!("{lon:.4}"));
    let mut q = vec![
        ("latitude", lat.as_str()),
        ("longitude", lon.as_str()),
        ("current", "temperature_2m,weather_code,is_day"),
        ("daily", "temperature_2m_max,temperature_2m_min,precipitation_probability_max"),
        ("timezone", "auto"),
        ("forecast_days", "1"),
    ];
    if fahrenheit {
        q.push(("temperature_unit", "fahrenheit"));
    }
    let v: Value = runtime::http()
        .get("https://api.open-meteo.com/v1/forecast")
        .query(&q)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("can't reach the weather service: {e}"))?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    parse(&v, fahrenheit).ok_or_else(|| v["reason"].as_str().unwrap_or("unexpected weather answer").to_owned())
}

fn parse(v: &Value, fahrenheit: bool) -> Option<Weather> {
    let c = &v["current"];
    let d = &v["daily"];
    Some(Weather {
        place: String::new(),
        temp: c["temperature_2m"].as_f64()?,
        code: c["weather_code"].as_u64()? as u32,
        is_day: c["is_day"].as_u64().unwrap_or(1) == 1,
        high: d["temperature_2m_max"][0].as_f64()?,
        low: d["temperature_2m_min"][0].as_f64()?,
        rain_chance: d["precipitation_probability_max"][0].as_u64().map(|x| x as u32),
        fahrenheit,
    })
}

/// WMO weather codes, as Open-Meteo uses them.
pub fn describe(code: u32) -> &'static str {
    match code {
        0 => "Clear",
        1 => "Mostly clear",
        2 => "Partly cloudy",
        3 => "Cloudy",
        45 | 48 => "Fog",
        51 | 53 | 55 | 56 | 57 => "Drizzle",
        61 | 63 | 66 => "Rain",
        65 | 67 => "Heavy rain",
        71 | 73 | 75 | 77 => "Snow",
        80..=82 => "Showers",
        85 | 86 => "Snow showers",
        95..=99 => "Thunderstorm",
        _ => "Weather",
    }
}

pub fn icon(code: u32, day: bool) -> String {
    let base = match code {
        0 | 1 => "weather-clear",
        2 => "weather-few-clouds",
        3 => "weather-overcast",
        45 | 48 => "weather-fog",
        51..=67 | 80..=82 => "weather-showers",
        71..=77 | 85 | 86 => "weather-snow",
        95..=99 => "weather-storm",
        _ => "weather-overcast",
    };
    // Only clear and few-clouds have night versions in most themes.
    let night = !day && matches!(base, "weather-clear" | "weather-few-clouds");
    format!("{base}{}-symbolic", if night { "-night" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_forecast() {
        let v = json!({
            "current": {"temperature_2m": 21.4, "weather_code": 2, "is_day": 0},
            "daily": {"temperature_2m_max": [28.1], "temperature_2m_min": [14.0], "precipitation_probability_max": [10]},
        });
        let w = parse(&v, false).unwrap();
        assert_eq!((w.temp_text().as_str(), w.describe(), w.rain_chance), ("21°", "Partly cloudy", Some(10)));
        assert_eq!(w.icon(), "weather-few-clouds-night-symbolic");
        assert_eq!(icon(63, true), "weather-showers-symbolic");
        assert!(parse(&json!({}), false).is_none());
    }

    /// `cargo test weather_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn weather_live() {
        let r = runtime::handle().block_on(async {
            let (n, la, lo) = geocode("London").await.unwrap().unwrap();
            (n, forecast(la, lo, false).await)
        });
        println!("{r:?}");
        assert!(r.1.is_ok());
    }
}
