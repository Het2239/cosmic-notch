//! The tokio runtime for network and D-Bus work, kept off the GTK thread.
//! Results reach the UI through channels (plan.md section 3).

use std::sync::OnceLock;
use std::time::Duration;

static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static HTTP: OnceLock<reqwest::Client> = OnceLock::new();

pub fn handle() -> tokio::runtime::Handle {
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("cosmic-notch-io")
                .enable_all()
                .build()
                .expect("tokio runtime")
        })
        .handle()
        .clone()
}

/// One shared HTTP client (connection reuse). The user agent names only the
/// app, as lrclib asks clients to identify themselves.
pub fn http() -> &'static reqwest::Client {
    HTTP.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(concat!("cosmic-notch/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(10))
            .build()
            .expect("http client")
    })
}

/// Stable 64-bit FNV-1a hash, for cache file names.
pub fn fnv1a(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

pub fn cache_dir(sub: &str) -> std::path::PathBuf {
    gtk::glib::user_cache_dir().join("cosmic-notch").join(sub)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fnv_is_stable() {
        assert_eq!(super::fnv1a(""), "cbf29ce484222325");
        assert_eq!(super::fnv1a("a"), "af63dc4c8601ec8c");
    }
}
