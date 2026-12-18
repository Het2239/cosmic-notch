//! Keyboard layouts from COSMIC's compositor config (`xkb_config`, RON).
//! The layouts are listed in order and the first one is active, so switching
//! to the next layout moves the first one to the end, as COSMIC's input
//! sources applet does. cosmic-comp picks up the change by itself.

use std::path::PathBuf;

use gtk::glib;

pub fn path() -> PathBuf {
    glib::user_config_dir().join("cosmic/com.system76.CosmicComp/v1/xkb_config")
}

/// The configured layouts, active first, e.g. `["us", "in"]`.
pub fn layouts() -> Vec<String> {
    std::fs::read_to_string(path()).map(|s| split(&field(&s, "layout").unwrap_or_default())).unwrap_or_default()
}

/// Short label for the bar: `US`, `IN` …
pub fn label(layout: &str) -> String {
    layout.chars().take(3).collect::<String>().to_uppercase()
}

/// Switches to the next layout.
pub fn cycle() -> Result<(), String> {
    let path = path();
    let text = std::fs::read_to_string(&path).map_err(|e| format!("keyboard layout: {e}"))?;
    let new = rotate(&text).ok_or("only one keyboard layout")?;
    let tmp = path.with_extension("cosmic-notch.tmp");
    std::fs::write(&tmp, new)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("keyboard layout: {e}"))
}

/// The string value of `name: "…",` in the RON text.
fn field(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let rest = l.trim().strip_prefix(name)?.trim_start().strip_prefix(':')?.trim();
        let rest = rest.trim_end_matches(',').trim();
        Some(rest.strip_prefix('"')?.strip_suffix('"')?.to_owned())
    })
}

fn split(list: &str) -> Vec<String> {
    if list.is_empty() { Vec::new() } else { list.split(',').map(|s| s.trim().to_owned()).collect() }
}

/// Moves the first layout (and its variant) to the end. `None` with fewer
/// than two layouts.
fn rotate(text: &str) -> Option<String> {
    let mut layouts = split(&field(text, "layout")?);
    if layouts.len() < 2 {
        return None;
    }
    let mut variants = split(&field(text, "variant").unwrap_or_default());
    variants.resize(layouts.len(), String::new());
    layouts.rotate_left(1);
    variants.rotate_left(1);
    let (layout, variant) = (layouts.join(","), variants.join(","));
    let lines: Vec<String> = text
        .lines()
        .map(|l| {
            let indent = &l[..l.len() - l.trim_start().len()];
            match l.trim_start() {
                t if t.starts_with("layout:") => format!("{indent}layout: \"{layout}\","),
                t if t.starts_with("variant:") => format!("{indent}variant: \"{variant}\","),
                _ => l.to_owned(),
            }
        })
        .collect();
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "(\n    rules: \"\",\n    model: \"pc105\",\n    layout: \"us\",\n    variant: \"\",\n    options: None,\n)";
    const TWO: &str = "(\n    rules: \"\",\n    model: \"pc105\",\n    layout: \"us,in\",\n    variant: \",eng\",\n    options: None,\n)";

    #[test]
    fn reads_layouts() {
        assert_eq!(split(&field(ONE, "layout").unwrap()), ["us"]);
        assert_eq!(split(&field(TWO, "layout").unwrap()), ["us", "in"]);
        assert_eq!(field(ONE, "model").as_deref(), Some("pc105"));
        assert_eq!(label("us"), "US");
    }

    #[test]
    fn rotates_layouts_and_variants() {
        assert_eq!(rotate(ONE), None);
        let r = rotate(TWO).unwrap();
        assert!(r.contains("    layout: \"in,us\","));
        assert!(r.contains("    variant: \"eng,\","));
        assert!(r.contains("model: \"pc105\""));
        assert_eq!(split(&field(&rotate(&r).unwrap(), "layout").unwrap()), ["us", "in"]);
    }
}
