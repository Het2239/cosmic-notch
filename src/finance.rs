//! The finance watchlist (plan.md 11.5): crypto, currency pairs and
//! stocks, with price, day change and a small sparkline.
//!
//! - Crypto: CoinGecko's public API (no key): price, 24 h change, 7 days.
//! - Currency pairs ("USD/INR"): Frankfurter (ECB rates, no key), 30 days.
//! - Stocks ("AAPL"): Finnhub with the user's free key (kept in the
//!   keyring); the sparkline is today's prices as the notch saw them.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;

const KEY: (&str, &str) = ("finnhub-api-key", "cosmic-notch: Finnhub API key");

/// Common crypto tickers and their CoinGecko ids.
const CRYPTO: [(&str, &str); 16] = [
    ("BTC", "bitcoin"),
    ("ETH", "ethereum"),
    ("SOL", "solana"),
    ("BNB", "binancecoin"),
    ("XRP", "ripple"),
    ("ADA", "cardano"),
    ("DOGE", "dogecoin"),
    ("DOT", "polkadot"),
    ("LTC", "litecoin"),
    ("AVAX", "avalanche-2"),
    ("LINK", "chainlink"),
    ("TRX", "tron"),
    ("TON", "the-open-network"),
    ("SHIB", "shiba-inu"),
    ("XLM", "stellar"),
    ("USDT", "tether"),
];

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A CoinGecko id.
    Crypto(String),
    /// From, to (ISO codes).
    Pair(String, String),
    Stock(String),
}

/// One entry of `[finance] watch`.
#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    /// As shown: "BTC", "USD/INR", "AAPL".
    pub label: String,
    pub kind: Kind,
}

/// "BTC", "crypto:pepe", "USD/INR", "AAPL".
pub fn parse(s: &str) -> Option<Symbol> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(id) = s.strip_prefix("crypto:") {
        let id = id.trim().to_lowercase();
        return Some(Symbol { label: id.to_uppercase(), kind: Kind::Crypto(id) });
    }
    if let Some((a, b)) = s.split_once('/') {
        let (a, b) = (a.trim().to_uppercase(), b.trim().to_uppercase());
        if a.len() == 3 && b.len() == 3 && a.chars().chain(b.chars()).all(|c| c.is_ascii_alphabetic()) {
            return Some(Symbol { label: format!("{a}/{b}"), kind: Kind::Pair(a, b) });
        }
        return None;
    }
    let up = s.to_uppercase();
    if let Some((t, id)) = CRYPTO.iter().find(|(t, id)| *t == up || *id == s.to_lowercase()) {
        return Some(Symbol { label: (*t).into(), kind: Kind::Crypto((*id).into()) });
    }
    Some(Symbol { label: up.clone(), kind: Kind::Stock(up) })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quote {
    pub symbol: Symbol,
    pub price: f64,
    /// Percent, over the last day.
    pub change: f64,
    /// Oldest first.
    pub spark: Vec<f64>,
    /// "usd", "inr" for crypto and stocks; the quote currency for pairs.
    pub currency: String,
}

impl Quote {
    /// "$94,210", "₹93.30", "0.0000213".
    pub fn price_text(&self) -> String {
        format!("{}{}", currency_sign(&self.currency), number(self.price))
    }

    /// Short, for the closed notch: "$94.2k".
    pub fn short_price(&self) -> String {
        let sym = currency_sign(&self.currency);
        let p = self.price;
        if p >= 1_000_000.0 {
            format!("{sym}{:.2}M", p / 1_000_000.0)
        } else if p >= 10_000.0 {
            format!("{sym}{:.1}k", p / 1000.0)
        } else {
            format!("{sym}{}", number(p))
        }
    }

    /// "▲ 1.2%", "▼ 0.4%".
    pub fn change_text(&self) -> String {
        let arrow = if self.change >= 0.0 { "▲" } else { "▼" };
        format!("{arrow} {:.1}%", self.change.abs())
    }

    /// A page with more about it.
    pub fn url(&self) -> String {
        match &self.symbol.kind {
            Kind::Crypto(id) => format!("https://www.coingecko.com/en/coins/{id}"),
            Kind::Pair(a, b) => format!("https://www.google.com/finance/quote/{a}-{b}"),
            Kind::Stock(s) => format!("https://www.google.com/finance/quote/{s}"),
        }
    }
}

fn currency_sign(c: &str) -> String {
    match c.to_lowercase().as_str() {
        "usd" => "$".into(),
        "eur" => "€".into(),
        "gbp" => "£".into(),
        "inr" => "₹".into(),
        "jpy" => "¥".into(),
        other => format!("{} ", other.to_uppercase()),
    }
}

/// 94210 → "94,210"; 93.3 → "93.30"; 0.0000213 → "0.0000213".
pub fn number(p: f64) -> String {
    if p >= 1000.0 {
        let s = format!("{:.0}", p);
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        out
    } else if p >= 1.0 {
        format!("{p:.2}")
    } else if p > 0.0 {
        // Four significant digits.
        let digits = (-p.log10()).ceil() as usize + 3;
        format!("{p:.digits$}")
    } else {
        "0".into()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub watch: Vec<Symbol>,
    /// Currency for crypto prices ("usd").
    pub currency: String,
    pub every: Duration,
}

#[derive(Debug)]
pub enum Update {
    /// The watchlist, in order; failed entries are left out.
    Quotes(Vec<Quote>),
    /// Stocks are on the list but there's no Finnhub key.
    NeedsKey,
    Error(String),
}

#[derive(Debug)]
pub enum Command {
    Settings(Settings),
    /// The key was saved (or removed): fetch again.
    KeyChanged,
}

pub async fn get_key() -> Option<String> {
    crate::secrets::get_secret(KEY.0).await.ok().flatten().filter(|k| !k.trim().is_empty())
}

pub async fn set_key(key: &str) -> Result<(), String> {
    crate::secrets::set_secret(KEY.0, KEY.1, key.trim()).await
}

pub fn start(settings: Settings) -> (async_channel::Receiver<Update>, tokio::sync::mpsc::UnboundedSender<Command>) {
    let (tx, rx) = async_channel::unbounded();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    crate::runtime::handle().spawn(async move {
        let mut settings = settings;
        // Stocks: today's prices as polled, for the sparkline.
        let mut seen: HashMap<String, Vec<f64>> = HashMap::new();
        let mut day = today();
        loop {
            if !settings.watch.is_empty() {
                if today() != day {
                    seen.clear();
                    day = today();
                }
                let (quotes, needs_key, err) = fetch_all(&settings, &mut seen).await;
                if needs_key {
                    let _ = tx.send(Update::NeedsKey).await;
                }
                if let Some(e) = err {
                    let _ = tx.send(Update::Error(e)).await;
                }
                if tx.send(Update::Quotes(quotes)).await.is_err() {
                    break;
                }
            } else if tx.send(Update::Quotes(Vec::new())).await.is_err() {
                break;
            }
            let next = tokio::time::Instant::now() + settings.every.max(Duration::from_secs(60));
            let mut quit = false;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(next) => break,
                    cmd = cmd_rx.recv() => match cmd {
                        // The same list again (a config reload): keep waiting.
                        Some(Command::Settings(s)) if s == settings => {}
                        Some(Command::Settings(s)) => { settings = s; break }
                        Some(Command::KeyChanged) => break,
                        None => { quit = true; break }
                    },
                }
            }
            if quit {
                break;
            }
        }
    });
    (rx, cmd_tx)
}

fn today() -> i64 {
    crate::schedule::now() / 86_400
}

async fn fetch_all(s: &Settings, seen: &mut HashMap<String, Vec<f64>>) -> (Vec<Quote>, bool, Option<String>) {
    let mut by_label: HashMap<String, Quote> = HashMap::new();
    let mut err = None;
    // Crypto: one call for all.
    let ids: Vec<&str> = s.watch.iter().filter_map(|x| if let Kind::Crypto(id) = &x.kind { Some(id.as_str()) } else { None }).collect();
    if !ids.is_empty() {
        match crypto(&ids, &s.currency).await {
            Ok(map) => {
                for sym in &s.watch {
                    if let Kind::Crypto(id) = &sym.kind
                        && let Some((price, change, spark)) = map.get(id)
                    {
                        by_label.insert(
                            sym.label.clone(),
                            Quote { symbol: sym.clone(), price: *price, change: *change, spark: spark.clone(), currency: s.currency.clone() },
                        );
                    }
                }
            }
            Err(e) => err = Some(format!("crypto: {e}")),
        }
    }
    for sym in &s.watch {
        if let Kind::Pair(a, b) = &sym.kind {
            match pair(a, b).await {
                Ok(q) => {
                    by_label.insert(sym.label.clone(), Quote { symbol: sym.clone(), price: q.0, change: q.1, spark: q.2, currency: b.to_lowercase() });
                }
                Err(e) => err = Some(format!("{}: {e}", sym.label)),
            }
        }
    }
    let stocks: Vec<&Symbol> = s.watch.iter().filter(|x| matches!(x.kind, Kind::Stock(_))).collect();
    let mut needs_key = false;
    if !stocks.is_empty() {
        match get_key().await {
            None => needs_key = true,
            Some(key) => {
                for sym in stocks {
                    let Kind::Stock(t) = &sym.kind else { continue };
                    match stock(t, &key).await {
                        Ok((price, change, prev)) => {
                            let hist = seen.entry(t.clone()).or_default();
                            if hist.is_empty() {
                                hist.push(prev);
                            }
                            if hist.last() != Some(&price) {
                                hist.push(price);
                            }
                            if hist.len() > 200 {
                                hist.remove(1);
                            }
                            by_label.insert(
                                sym.label.clone(),
                                Quote { symbol: sym.clone(), price, change, spark: hist.clone(), currency: "usd".into() },
                            );
                        }
                        Err(e) => err = Some(format!("{t}: {e}")),
                    }
                }
            }
        }
    }
    let quotes = s.watch.iter().filter_map(|x| by_label.remove(&x.label)).collect();
    (quotes, needs_key, err)
}

async fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
    let mut req = crate::runtime::http().get(url).timeout(Duration::from_secs(15));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let r = req.send().await.map_err(|e| if e.is_connect() || e.is_timeout() { "offline".to_string() } else { e.to_string() })?;
    let status = r.status();
    if status.as_u16() == 429 {
        return Err("too many requests; trying again later".into());
    }
    if status.as_u16() == 401 || status.as_u16() == 403 {
        return Err("the key was refused".into());
    }
    if !status.is_success() {
        return Err(format!("HTTP {status}"));
    }
    r.json().await.map_err(|e| e.to_string())
}

/// id → (price, 24 h change %, 7-day prices).
async fn crypto(ids: &[&str], currency: &str) -> Result<HashMap<String, (f64, f64, Vec<f64>)>, String> {
    let url = format!(
        "https://api.coingecko.com/api/v3/coins/markets?vs_currency={}&ids={}&sparkline=true&price_change_percentage=24h",
        currency.to_lowercase(),
        ids.join(",")
    );
    let v = get_json(&url, &[]).await?;
    Ok(parse_crypto(&v))
}

fn parse_crypto(v: &Value) -> HashMap<String, (f64, f64, Vec<f64>)> {
    let mut out = HashMap::new();
    for c in v.as_array().into_iter().flatten() {
        let (Some(id), Some(price)) = (c["id"].as_str(), c["current_price"].as_f64()) else { continue };
        let change = c["price_change_percentage_24h"].as_f64().unwrap_or(0.0);
        let spark: Vec<f64> = c["sparkline_in_7d"]["price"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        out.insert(id.to_owned(), (price, change, thin(spark, 56)));
    }
    out
}

/// (rate, change % since the day before, 30 days of rates).
async fn pair(from: &str, to: &str) -> Result<(f64, f64, Vec<f64>), String> {
    let start = glib_date(-31);
    let url = format!("https://api.frankfurter.dev/v1/{start}..?base={from}&symbols={to}");
    let v = get_json(&url, &[]).await?;
    parse_pair(&v, to).ok_or_else(|| "no rates (is it a currency Frankfurter knows?)".into())
}

fn parse_pair(v: &Value, to: &str) -> Option<(f64, f64, Vec<f64>)> {
    let rates = v["rates"].as_object()?;
    let mut days: Vec<(&String, f64)> = rates.iter().filter_map(|(d, r)| Some((d, r[to].as_f64()?))).collect();
    days.sort_by(|a, b| a.0.cmp(b.0));
    let series: Vec<f64> = days.iter().map(|d| d.1).collect();
    let last = *series.last()?;
    let prev = series.len().checked_sub(2).map(|i| series[i]).unwrap_or(last);
    let change = if prev > 0.0 { (last - prev) / prev * 100.0 } else { 0.0 };
    Some((last, change, series))
}

/// (price, change %, previous close).
async fn stock(symbol: &str, key: &str) -> Result<(f64, f64, f64), String> {
    let url = format!("https://finnhub.io/api/v1/quote?symbol={symbol}");
    let v = get_json(&url, &[("X-Finnhub-Token", key)]).await?;
    parse_stock(&v).ok_or_else(|| "unknown symbol (Finnhub's free plan has US stocks)".into())
}

fn parse_stock(v: &Value) -> Option<(f64, f64, f64)> {
    let price = v["c"].as_f64().filter(|p| *p > 0.0)?;
    let change = v["dp"].as_f64().unwrap_or(0.0);
    let prev = v["pc"].as_f64().unwrap_or(price);
    Some((price, change, prev))
}

/// Looks up one symbol right away (the AI's `quote`).
pub async fn quote_now(sym: &Symbol, currency: &str) -> Result<Quote, String> {
    let settings = Settings { watch: vec![sym.clone()], currency: currency.to_owned(), every: Duration::from_secs(60) };
    let (mut q, needs_key, err) = fetch_all(&settings, &mut HashMap::new()).await;
    if needs_key {
        return Err("stock prices need a free Finnhub key: the user can add it in the notch's Home tab".into());
    }
    q.pop().ok_or_else(|| err.unwrap_or_else(|| "no price found".into()))
}

/// "YYYY-MM-DD", `days` from today.
fn glib_date(days: i32) -> String {
    gtk::glib::DateTime::now_local()
        .and_then(|d| d.add_days(days))
        .and_then(|d| d.format("%F"))
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// At most `n` points, evenly picked (the last kept).
fn thin(v: Vec<f64>, n: usize) -> Vec<f64> {
    if v.len() <= n || n < 2 {
        return v;
    }
    let step = (v.len() - 1) as f64 / (n - 1) as f64;
    (0..n).map(|i| v[((i as f64 * step).round() as usize).min(v.len() - 1)]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_symbols() {
        assert_eq!(parse("btc").unwrap().kind, Kind::Crypto("bitcoin".into()));
        assert_eq!(parse("crypto:pepe").unwrap().kind, Kind::Crypto("pepe".into()));
        assert_eq!(parse("usd/inr").unwrap(), Symbol { label: "USD/INR".into(), kind: Kind::Pair("USD".into(), "INR".into()) });
        assert_eq!(parse("aapl").unwrap().kind, Kind::Stock("AAPL".into()));
        assert!(parse("US/INR").is_none());
        assert!(parse(" ").is_none());
    }

    #[test]
    fn formats_numbers() {
        assert_eq!(number(94210.4), "94,210");
        assert_eq!(number(1234567.0), "1,234,567");
        assert_eq!(number(93.3), "93.30");
        assert_eq!(number(0.0000213), "0.00002130");
        let q = Quote { symbol: parse("BTC").unwrap(), price: 94210.0, change: -1.24, spark: vec![], currency: "usd".into() };
        assert_eq!(q.short_price(), "$94.2k");
        assert_eq!(q.change_text(), "▼ 1.2%");
    }

    #[test]
    fn parses_responses() {
        let v: Value = serde_json::from_str(r#"{"rates":{"2026-12-17":{"INR":92.0},"2026-12-18":{"INR":92.92},"2026-12-16":{"INR":91.5}}}"#).unwrap();
        let (last, change, s) = parse_pair(&v, "INR").unwrap();
        assert_eq!(last, 92.92);
        assert!((change - 1.0).abs() < 1e-9);
        assert_eq!(s, vec![91.5, 92.0, 92.92]);
        let v: Value = serde_json::from_str(r#"[{"id":"bitcoin","current_price":47188,"price_change_percentage_24h":5.2,"sparkline_in_7d":{"price":[1,2,3]}}]"#).unwrap();
        assert_eq!(parse_crypto(&v)["bitcoin"], (47188.0, 5.2, vec![1.0, 2.0, 3.0]));
        let v: Value = serde_json::from_str(r#"{"c":0,"d":null,"dp":null,"pc":0}"#).unwrap();
        assert!(parse_stock(&v).is_none());
        assert_eq!(thin((0..100).map(f64::from).collect(), 5), vec![0.0, 25.0, 50.0, 74.0, 99.0]);
    }

    #[test]
    #[ignore = "network"]
    fn live_quotes() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            for s in ["BTC", "USD/INR"] {
                let q = quote_now(&parse(s).unwrap(), "usd").await.unwrap();
                println!("{} {} {} {} points", q.symbol.label, q.price_text(), q.change_text(), q.spark.len());
                assert!(q.price > 0.0 && q.spark.len() > 5);
            }
        });
    }
}

