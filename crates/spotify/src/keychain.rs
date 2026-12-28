//! The login, in the system keychain.

use keyring::Entry;
use librespot_core::authentication::Credentials;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Login {
    /// Random, but the same on every connection.
    pub device_id: String,
    pub credentials: Credentials,
}

fn entry() -> Result<Entry, String> {
    Entry::new("codetta", "spotify-login").map_err(text)
}

pub fn load() -> Result<Option<Login>, String> {
    match entry()?.get_password() {
        // Unreadable counts as absent: logging in again fixes it.
        Ok(saved) => Ok(serde_json::from_str(&saved).ok()),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(text(error)),
    }
}

pub fn save(login: &Login) -> Result<(), String> {
    let login = serde_json::to_string(login).map_err(|error| error.to_string())?;
    entry()?.set_password(&login).map_err(text)
}

fn text(error: keyring::Error) -> String {
    format!("The keychain said no: {error}")
}
