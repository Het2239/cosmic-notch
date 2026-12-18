//! Album art: load from `file://` or http(s), cache web images on disk, and
//! find a tint colour. The UI turns the bytes into a GPU texture and drops
//! them (plan.md 3.2).

use std::path::PathBuf;

use crate::runtime;

const MAX_BYTES: usize = 10 * 1024 * 1024;

/// Largest side of the decoded image: enough for the 130 px cover at 2×.
const MAX_SIDE: u32 = 256;

/// Decoded, downscaled RGBA pixels, ready to upload as a GPU texture.
#[derive(Clone)]
pub struct Art {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// A readable accent taken from the image (r, g, b in 0–1).
    pub tint: Option<(f32, f32, f32)>,
}

impl std::fmt::Debug for Art {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Art({}×{}, tint {:?})", self.width, self.height, self.tint)
    }
}

pub async fn load(url: &str) -> Option<Art> {
    let bytes = match fetch(url).await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[cosmic-notch] art: {e}");
            return None;
        }
    };
    tokio::task::spawn_blocking(move || decode(&bytes)).await.ok().flatten()
}

fn decode(bytes: &[u8]) -> Option<Art> {
    let img = match image::load_from_memory(bytes) {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[cosmic-notch] art: can't decode: {e}");
            return None;
        }
    };
    // Covers are shown square. Video thumbnails are 16:9, and a wide image
    // would also make the cover widget wider and push the layout aside.
    let side = img.width().min(img.height());
    let img = if img.width() != img.height() {
        img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side)
    } else {
        img
    };
    let img = if img.width() > MAX_SIDE || img.height() > MAX_SIDE {
        img.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let tint = tint_of(&img);
    let rgba = img.to_rgba8();
    Some(Art { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw(), tint })
}

async fn fetch(url: &str) -> Result<Vec<u8>, String> {
    if url.starts_with("file://") {
        let (path, _) = gtk::glib::filename_from_uri(url).map_err(|e| format!("{url}: {e}"))?;
        let bytes = tokio::fs::read(&path).await.map_err(|e| format!("{}: {e}", path.display()))?;
        return check_size(bytes);
    }
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("unsupported art url {url}"));
    }
    let cached = cache_path(url);
    if let Ok(bytes) = tokio::fs::read(&cached).await {
        return Ok(bytes);
    }
    let resp = runtime::http().get(url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("{url}: HTTP {}", resp.status()));
    }
    let bytes = check_size(resp.bytes().await.map_err(|e| e.to_string())?.to_vec())?;
    if let Some(dir) = cached.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let _ = tokio::fs::write(&cached, &bytes).await;
    Ok(bytes)
}

fn check_size(b: Vec<u8>) -> Result<Vec<u8>, String> {
    if b.len() > MAX_BYTES { Err(format!("art too large ({} bytes)", b.len())) } else { Ok(b) }
}

fn cache_path(url: &str) -> PathBuf {
    runtime::cache_dir("art").join(runtime::fnv1a(url))
}

/// Average of a small thumbnail, weighted towards saturated pixels, then
/// lifted so it reads on a black notch.
fn tint_of(img: &image::DynamicImage) -> Option<(f32, f32, f32)> {
    let img = img.thumbnail(24, 24).to_rgb8();
    let (mut r, mut g, mut b, mut wsum) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for p in img.pixels() {
        let [pr, pg, pb] = p.0.map(|c| c as f32 / 255.0);
        let max = pr.max(pg).max(pb);
        let min = pr.min(pg).min(pb);
        let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
        let w = 0.05 + sat * max; // favour vivid, not dark or grey
        r += pr * w;
        g += pg * w;
        b += pb * w;
        wsum += w;
    }
    if wsum <= 0.0 {
        return None;
    }
    Some(lift((r / wsum, g / wsum, b / wsum)))
}

/// Scale up so the brightest channel is at least 0.75.
fn lift((r, g, b): (f32, f32, f32)) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    if max <= 0.0 {
        return (0.75, 0.75, 0.75);
    }
    let k = (0.75 / max).max(1.0);
    ((r * k).min(1.0), (g * k).min(1.0), (b * k).min(1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(color: [u8; 3]) -> Vec<u8> {
        let img = image::RgbImage::from_pixel(8, 8, image::Rgb(color));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn tint_follows_image_colour() {
        let (r, g, b) = decode(&png([200, 30, 30])).unwrap().tint.unwrap();
        assert!(r > g && r > b, "{r} {g} {b}");
    }

    #[test]
    fn wide_images_are_cropped_square_and_downscaled() {
        let img = image::RgbImage::from_pixel(1000, 560, image::Rgb([1, 2, 3]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let art = decode(&out.into_inner()).unwrap();
        // Cropped to a centred square, then scaled down.
        assert_eq!((art.width, art.height), (256, 256));
        assert_eq!(art.rgba.len(), 256 * 256 * 4);
    }

    #[test]
    fn dark_images_are_lifted() {
        let (r, g, b) = decode(&png([20, 10, 60])).unwrap().tint.unwrap();
        assert!(r.max(g).max(b) >= 0.74);
    }
}
