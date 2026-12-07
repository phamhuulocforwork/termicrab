//! The optional "remember master password" entry in the OS credential store.
//!
//! The vault stays encrypted with the master password; this module only lets
//! the OS hold that password so the app can unlock itself on the next launch.
//! Every call is fallible: a Linux box without a Secret Service daemon, a
//! locked keychain, or a headless session all fail here, and the caller must
//! fall back to asking for the password.

use keyring::Entry;

const SERVICE: &str = "termicrab";
const ACCOUNT: &str = "master-password";

fn entry() -> Result<Entry, String> {
    Entry::new(SERVICE, ACCOUNT).map_err(|err| err.to_string())
}

/// Remembers `password`, replacing any previously stored one.
pub fn save(password: &str) -> Result<(), String> {
    entry()?
        .set_password(password)
        .map_err(|err| err.to_string())
}

/// Returns the remembered password, or `None` when nothing is stored yet.
pub fn load() -> Result<Option<String>, String> {
    match entry()?.get_password() {
        Ok(password) => Ok(Some(password)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

/// Forgets the remembered password. Nothing stored is not an error.
pub fn clear() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) => Ok(()),
        Err(keyring::Error::NoEntry) => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}
