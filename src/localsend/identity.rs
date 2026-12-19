//! The notch's TLS identity for LocalSend: a self-signed certificate made
//! once and kept in the keyring (its key is a secret), so the fingerprint
//! other devices see (and trust) stays the same between runs.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SECRET: (&str, &str) = ("localsend-identity", "cosmic-notch: LocalSend certificate");

pub struct Identity {
    /// DER certificate.
    pub cert: Vec<u8>,
    /// PKCS#8 DER private key.
    pub key: Vec<u8>,
    /// SHA-256 of the certificate, hex.
    pub fingerprint: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    cert: String,
    key: String,
}

pub async fn load() -> Result<Identity, String> {
    if let Ok(Some(s)) = crate::secrets::get_secret(SECRET.0).await
        && let Ok(st) = serde_json::from_str::<Stored>(&s)
        && let (Ok(cert), Ok(key)) = (B64.decode(st.cert), B64.decode(st.key))
    {
        return Ok(make(cert, key));
    }
    let id = generate()?;
    let st = Stored { cert: B64.encode(&id.cert), key: B64.encode(&id.key) };
    let json = serde_json::to_string(&st).map_err(|e| e.to_string())?;
    if let Err(e) = crate::secrets::set_secret(SECRET.0, SECRET.1, &json).await {
        // Still works; the fingerprint just changes next run.
        eprintln!("[cosmic-notch] phone transfer: couldn't keep the certificate in the keyring: {e}");
    }
    Ok(id)
}

pub(super) fn generate() -> Result<Identity, String> {
    let ck = rcgen::generate_simple_self_signed(vec!["localsend".into()]).map_err(|e| e.to_string())?;
    Ok(make(ck.cert.der().to_vec(), ck.signing_key.serialize_der()))
}

fn make(cert: Vec<u8>, key: Vec<u8>) -> Identity {
    let fingerprint = Sha256::digest(&cert).iter().map(|b| format!("{b:02x}")).collect();
    Identity { cert, key, fingerprint }
}

#[cfg(test)]
mod tests {
    #[test]
    fn generates_a_certificate() {
        let id = super::generate().unwrap();
        assert_eq!(id.fingerprint.len(), 64);
        assert!(!id.key.is_empty());
    }
}
