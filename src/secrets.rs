//! Secrets (the Gemini API key, Google sign-in) in the system keyring (GNOME Keyring or KWallet),
//! through the freedesktop Secret Service D-Bus API. Never on disk in
//! plain text (plan.md 3.1).
//!
//! Uses a "plain" session: the secret crosses the local session bus
//! unencrypted. Only processes of the same user can see that bus, and they
//! could ask the keyring for the secret anyway.

use std::collections::HashMap;

use futures_util::StreamExt;
use zbus::wire::Variant;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, proxy};

const DEFAULT_COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
const GEMINI: (&str, &str) = ("gemini-api-key", "cosmic-notch: Gemini API key");

/// (session, parameters, value, content type)
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[proxy(interface = "org.freedesktop.Secret.Service", default_service = "org.freedesktop.secrets", default_path = "/org/freedesktop/secrets")]
trait Service {
    fn open_session(&self, algorithm: &str, input: &Variant<'_>) -> zbus::Result<(OwnedVariant, OwnedObjectPath)>;
    fn search_items(&self, attributes: HashMap<&str, &str>) -> zbus::Result<(Vec<OwnedObjectPath>, Vec<OwnedObjectPath>)>;
    fn unlock(&self, objects: &[OwnedObjectPath]) -> zbus::Result<(Vec<OwnedObjectPath>, OwnedObjectPath)>;
    fn get_secrets(&self, items: &[OwnedObjectPath], session: &OwnedObjectPath) -> zbus::Result<HashMap<OwnedObjectPath, Secret>>;
}

#[proxy(interface = "org.freedesktop.Secret.Collection", default_service = "org.freedesktop.secrets")]
trait Collection {
    fn create_item(
        &self,
        properties: HashMap<&str, Variant<'_>>,
        secret: &Secret,
        replace: bool,
    ) -> zbus::Result<(OwnedObjectPath, OwnedObjectPath)>;
}

#[proxy(interface = "org.freedesktop.Secret.Item", default_service = "org.freedesktop.secrets")]
trait Item {
    fn delete(&self) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(interface = "org.freedesktop.Secret.Prompt", default_service = "org.freedesktop.secrets")]
trait Prompt {
    fn prompt(&self, window_id: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn completed(&self, dismissed: bool, result: OwnedVariant) -> zbus::Result<()>;
}

fn attributes(kind: &str) -> HashMap<&str, &str> {
    HashMap::from([("application", "cosmic-notch"), ("kind", kind)])
}

pub async fn get_api_key() -> Result<Option<String>, String> {
    get_secret(GEMINI.0).await
}

pub async fn set_api_key(key: &str) -> Result<(), String> {
    set_secret(GEMINI.0, GEMINI.1, key).await
}

pub async fn delete_api_key() -> Result<(), String> {
    delete_secret(GEMINI.0).await
}

/// Any secret, by kind (e.g. "google-refresh-token").
pub async fn get_secret(kind: &str) -> Result<Option<String>, String> {
    get(kind).await.map_err(|e| format!("keyring: {e}"))
}

pub async fn set_secret(kind: &str, label: &str, value: &str) -> Result<(), String> {
    set(kind, label, value).await.map_err(|e| format!("keyring: {e}"))
}

pub async fn delete_secret(kind: &str) -> Result<(), String> {
    delete(kind).await.map_err(|e| format!("keyring: {e}"))
}

async fn connect() -> zbus::Result<(Connection, ServiceProxy<'static>, OwnedObjectPath)> {
    let conn = Connection::session().await?;
    let service = ServiceProxy::new(&conn).await?;
    let (_, session) = service.open_session("plain", &Variant::from("")).await?;
    Ok((conn, service, session))
}

async fn get(kind: &str) -> zbus::Result<Option<String>> {
    let (conn, service, session) = connect().await?;
    let (mut unlocked, locked) = service.search_items(attributes(kind)).await?;
    if unlocked.is_empty() && !locked.is_empty() {
        let (done, prompt) = service.unlock(&locked).await?;
        unlocked = done;
        if unlocked.is_empty() && prompt.as_str() != "/" {
            if !run_prompt(&conn, &prompt).await? {
                return Ok(None); // the user dismissed the unlock prompt
            }
            unlocked = service.search_items(attributes(kind)).await?.0;
        }
    }
    let Some(item) = unlocked.into_iter().next() else { return Ok(None) };
    let secrets = service.get_secrets(std::slice::from_ref(&item), &session).await?;
    Ok(secrets
        .get(&item)
        .and_then(|(_, _, value, _)| String::from_utf8(value.clone()).ok())
        .filter(|s| !s.is_empty()))
}

async fn set(kind: &str, label: &str, value: &str) -> zbus::Result<()> {
    let (conn, _service, session) = connect().await?;
    let collection = CollectionProxy::builder(&conn).path(DEFAULT_COLLECTION).build().await?;
    let attrs: HashMap<String, String> = attributes(kind).into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    let props = HashMap::from([
        ("org.freedesktop.Secret.Item.Label", Variant::from(label)),
        ("org.freedesktop.Secret.Item.Attributes", Variant::from(attrs)),
    ]);
    let secret: Secret = (session, Vec::new(), value.as_bytes().to_vec(), "text/plain".into());
    let (_, prompt) = collection.create_item(props, &secret, true).await?;
    if prompt.as_str() != "/" && !run_prompt(&conn, &prompt).await? {
        return Err(zbus::Error::Failure("saving was cancelled".into()));
    }
    Ok(())
}

async fn delete(kind: &str) -> zbus::Result<()> {
    let (conn, service, _) = connect().await?;
    let (unlocked, locked) = service.search_items(attributes(kind)).await?;
    for path in unlocked.into_iter().chain(locked) {
        let item = ItemProxy::builder(&conn).path(path).build().await?;
        let prompt = item.delete().await?;
        if prompt.as_str() != "/" {
            run_prompt(&conn, &prompt).await?;
        }
    }
    Ok(())
}

/// Shows the keyring's own prompt (e.g. to unlock) and waits for it.
/// Returns false if the user dismissed it.
async fn run_prompt(conn: &Connection, path: &OwnedObjectPath) -> zbus::Result<bool> {
    let prompt = PromptProxy::builder(conn).path(path.clone()).build().await?;
    let mut done = prompt.receive_completed().await?;
    prompt.prompt("").await?;
    match done.next().await {
        Some(sig) => Ok(!sig.args()?.dismissed),
        None => Ok(false),
    }
}

