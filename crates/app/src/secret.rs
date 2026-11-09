//! The OpenRouter API key, kept in the system's credential store (Windows Credential Manager, the macOS Keychain,
//! the Secret Service on Linux): encrypted by the system and tied to the user's login, never in a file of ours.

const SERVICE: &str = "ViPr";
const ACCOUNT: &str = "openrouter-api-key";

fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())
}

/// The saved key, `None` when there is none.
pub fn load() -> Result<Option<String>, String> {
    match entry()?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn store(key: &str) -> Result<(), String> {
    entry()?.set_password(key.trim()).map_err(|e| e.to_string())
}

/// Removing a key that is not there is not an error.
pub fn remove() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
