use crate::secret::SecretString;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// How we authenticate to a host. Both variants' secrets live only inside
/// the encrypted vault file -- never written to disk in plaintext.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AuthMethod {
    Password(SecretString),
    PrivateKey {
        /// Path to the key file on disk (the key itself is NOT copied into
        /// the vault, only the path + optional passphrase).
        path: String,
        passphrase: Option<SecretString>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Host {
    pub id: Uuid,
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthMethod,
    pub tags: Vec<String>,
}

impl Host {
    pub fn new(
        name: impl Into<String>,
        address: impl Into<String>,
        port: u16,
        username: impl Into<String>,
        auth: AuthMethod,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            address: address.into(),
            port,
            username: username.into(),
            auth,
            tags: Vec::new(),
        }
    }
}
