//! Credentials kept in the operating system's credential store rather than settings or backups.

use keyring::{Entry, Error};

const SERVICE: &str = "TradePilot";

fn entry(live: bool) -> Result<Entry, String> {
    Entry::new(SERVICE, if live { "smtp-live" } else { "smtp-paper" }).map_err(|error| format!("SMTP credential store: {error}"))
}

/// Reads the SMTP password for the selected trading mode.
pub fn smtp_password(live: bool) -> Result<Option<String>, String> {
    match entry(live)?.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(format!("Could not read the SMTP password from the operating system credential store: {error}")),
    }
}

/// Stores or removes the SMTP password for the selected trading mode.
pub fn set_smtp_password(live: bool, password: &str) -> Result<(), String> {
    let entry = entry(live)?;
    if password.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("Could not remove the SMTP password from the operating system credential store: {error}")),
        }
    } else {
        entry.set_password(password).map_err(|error| format!("Could not store the SMTP password in the operating system credential store: {error}"))
    }
}
