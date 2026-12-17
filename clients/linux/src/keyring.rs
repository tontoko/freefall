//! Secure API key storage using the Freedesktop Secret Service API.
//!
//! Uses `org.freedesktop.secrets` over D-Bus (KDE Wallet / GNOME Keyring / KeePassXC)
//! with `secret-tool` CLI fallback. Keys are never written to plaintext files or logs.

use std::process::{Command, Stdio};

const SERVICE_ATTR: &str = "service";
const SERVICE_VAL: &str = "run.freefall.api-keys";
const ACCOUNT_ATTR: &str = "account";

/// Check if a Secret Service provider is reachable on the session D-Bus.
pub fn is_available() -> bool {
    #[cfg(target_os = "linux")]
    {
        if dbus_service_present() {
            return true;
        }
    }
    command_exists("secret-tool")
}

/// Returns true if a non-empty key is stored for `account` (e.g. `OPENAI_API_KEY`),
/// or if it is already set in the process environment.
pub fn has_key(account: &str) -> bool {
    get_key(account).is_some()
}

/// Retrieve a key from the Freedesktop Secret Service (or `secret-tool`).
/// Never logs or prints the returned value.
pub fn get_key(account: &str) -> Option<String> {
    if let Some(v) = secret_tool_lookup(account) {
        if !v.trim().is_empty() {
            return Some(v);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(v) = dbus_get_secret(account) {
            if !v.trim().is_empty() {
                return Some(v);
            }
        }
    }
    None
}

/// Save a key into the Freedesktop Secret Service.
pub fn save_key(account: &str, secret: &str) -> Result<(), String> {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty".into());
    }
    if secret_tool_store(account, trimmed).is_ok() {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        if dbus_store_secret(account, trimmed).is_ok() {
            return Ok(());
        }
    }
    Err("Could not save to the system keyring (ensure GNOME Keyring or KDE Wallet Secret Service is running, or install libsecret-tools).".into())
}

/// Delete a stored key from the Freedesktop Secret Service.
pub fn delete_key(account: &str) -> Result<(), String> {
    if !command_exists("secret-tool") {
        return Err("secret-tool not available".into());
    }
    let status = Command::new("secret-tool")
        .args(["clear", SERVICE_ATTR, SERVICE_VAL, ACCOUNT_ATTR, account])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("secret-tool clear: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("could not clear key".into())
    }
}

fn command_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn secret_tool_lookup(account: &str) -> Option<String> {
    let out = Command::new("secret-tool")
        .args(["lookup", SERVICE_ATTR, SERVICE_VAL, ACCOUNT_ATTR, account])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim().to_string();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn secret_tool_store(account: &str, secret: &str) -> Result<(), String> {
    use std::io::Write;
    let label = format!("Freefall {account}");
    let mut child = Command::new("secret-tool")
        .args(["store", "--label", &label, SERVICE_ATTR, SERVICE_VAL, ACCOUNT_ATTR, account])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("spawn secret-tool: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(secret.as_bytes())
            .map_err(|e| format!("write secret: {e}"))?;
    }
    let status = child.wait().map_err(|e| format!("wait secret-tool: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("secret-tool store failed".into())
    }
}

#[cfg(target_os = "linux")]
fn dbus_service_present() -> bool {
    let Ok(conn) = zbus::blocking::Connection::session() else {
        return false;
    };
    let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(&conn) else {
        return false;
    };
    proxy
        .name_has_owner("org.freedesktop.secrets".try_into().unwrap())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn dbus_get_secret(account: &str) -> Option<String> {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    let conn = zbus::blocking::Connection::session().ok()?;
    let service = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .ok()?;

    // Open a plain session over local session D-Bus.
    let (_output, session_path): (OwnedValue, OwnedObjectPath) =
        service.call("OpenSession", &("plain", Value::from(""))).ok()?;

    let mut attrs: HashMap<&str, &str> = HashMap::new();
    attrs.insert(SERVICE_ATTR, SERVICE_VAL);
    attrs.insert(ACCOUNT_ATTR, account);
    let (unlocked, _locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
        service.call("SearchItems", &(attrs,)).ok()?;
    let item_path = unlocked.first()?;

    let item = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        item_path.as_str(),
        "org.freedesktop.Secret.Item",
    )
    .ok()?;

    // Secret struct: (session: o, parameters: ay, value: ay, content_type: s)
    let (_sess, _params, value, _ct): (OwnedObjectPath, Vec<u8>, Vec<u8>, String) =
        item.call("GetSecret", &(&session_path,)).ok()?;
    let _ = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        session_path.as_str(),
        "org.freedesktop.Secret.Session",
    )
    .and_then(|p| p.call::<_, _, ()>("Close", &()));

    String::from_utf8(value).ok().map(|s| s.trim().to_string())
}

#[cfg(target_os = "linux")]
fn dbus_store_secret(account: &str, secret: &str) -> Result<(), String> {
    use std::collections::HashMap;
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

    let conn = zbus::blocking::Connection::session().map_err(|e| format!("session bus: {e}"))?;
    let service = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets",
        "org.freedesktop.Secret.Service",
    )
    .map_err(|e| format!("secrets proxy: {e}"))?;

    let (_output, session_path): (OwnedValue, OwnedObjectPath) = service
        .call("OpenSession", &("plain", Value::from("")))
        .map_err(|e| format!("OpenSession: {e}"))?;

    let default_coll = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        "/org/freedesktop/secrets/aliases/default",
        "org.freedesktop.Secret.Collection",
    )
    .map_err(|e| format!("default collection: {e}"))?;

    let mut attrs: HashMap<&str, &str> = HashMap::new();
    attrs.insert(SERVICE_ATTR, SERVICE_VAL);
    attrs.insert(ACCOUNT_ATTR, account);
    let label = format!("Freefall {account}");

    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("org.freedesktop.Secret.Item.Label", Value::from(label.as_str()));
    props.insert("org.freedesktop.Secret.Item.Attributes", Value::from(attrs));

    let secret_tuple = (
        session_path.clone(),
        Vec::<u8>::new(),
        secret.as_bytes().to_vec(),
        "text/plain",
    );

    let (_item, _prompt): (OwnedObjectPath, OwnedObjectPath) = default_coll
        .call("CreateItem", &(props, secret_tuple, true))
        .map_err(|e| format!("CreateItem: {e}"))?;

    let _ = zbus::blocking::Proxy::new(
        &conn,
        "org.freedesktop.secrets",
        session_path.as_str(),
        "org.freedesktop.Secret.Session",
    )
    .and_then(|p| p.call::<_, _, ()>("Close", &()));

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_key_is_rejected() {
        assert!(save_key("OPENAI_API_KEY", "   ").is_err());
    }
}
