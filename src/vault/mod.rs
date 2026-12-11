mod crypto;

use crate::host::Host;
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Default, Clone, Serialize, Deserialize)]
struct VaultData {
    hosts: Vec<Host>,
}

/// An unlocked vault, held only in memory. `key` never touches disk; what's
/// on disk at `path` is `[16-byte salt][12-byte nonce][AES-GCM ciphertext]`.
/// Derives Clone so it can be handed from the unlock screen's event to the
/// host-list view -- the clone still only lives in memory, nothing extra
/// touches disk.
#[derive(Clone)]
pub struct Vault {
    path: PathBuf,
    salt: [u8; crypto::SALT_LEN],
    key: Zeroizing<[u8; 32]>,
    data: VaultData,
}

impl Vault {
    pub fn vault_path() -> Result<PathBuf> {
        let dirs = directories::ProjectDirs::from("dev", "termicrab", "termicrab")
            .ok_or_else(|| anyhow!("could not resolve a config directory for this OS"))?;
        std::fs::create_dir_all(dirs.data_dir())?;
        Ok(dirs.data_dir().join("vault.bin"))
    }

    pub fn exists() -> bool {
        Self::vault_path().map(|p| p.exists()).unwrap_or(false)
    }

    /// First run: create a brand-new, empty vault protected by `master_password`.
    pub fn create(master_password: &str) -> Result<Self> {
        Self::create_at(Self::vault_path()?, master_password)
    }

    /// Like [`create`](Self::create), but writes the vault file at `path`.
    /// Parent directories are created when missing. Tests use this so they
    /// never touch the real config directory.
    pub fn create_at(path: impl Into<PathBuf>, master_password: &str) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let salt = crypto::generate_salt();
        let key = crypto::derive_key(master_password, &salt)?;
        let vault = Self {
            path,
            salt,
            key,
            data: VaultData::default(),
        };
        vault.save()?;
        Ok(vault)
    }

    /// Open an existing vault, decrypting it with `master_password`.
    /// Returns an error (not a panic/empty vault) on a wrong password --
    /// the unlock screen should show that error to the user and let them
    /// retry, not silently show an empty host list.
    pub fn unlock(master_password: &str) -> Result<Self> {
        Self::unlock_at(Self::vault_path()?, master_password)
    }

    /// Like [`unlock`](Self::unlock), but reads the vault file at `path`.
    pub fn unlock_at(path: impl Into<PathBuf>, master_password: &str) -> Result<Self> {
        let path = path.into();
        let bytes = std::fs::read(&path)?;
        if bytes.len() < crypto::SALT_LEN {
            return Err(anyhow!("vault file is corrupted or truncated"));
        }
        let (salt_bytes, ciphertext) = bytes.split_at(crypto::SALT_LEN);
        let salt: [u8; crypto::SALT_LEN] = salt_bytes
            .try_into()
            .map_err(|_| anyhow!("vault file is corrupted"))?;

        let key = crypto::derive_key(master_password, &salt)?;
        let plaintext = Zeroizing::new(crypto::decrypt(&key, ciphertext)?);
        let data: VaultData = serde_json::from_slice(plaintext.as_ref())?;

        Ok(Self {
            path,
            salt,
            key,
            data,
        })
    }

    fn save(&self) -> Result<()> {
        let plaintext = Zeroizing::new(serde_json::to_vec(&self.data)?);
        let ciphertext = crypto::encrypt(&self.key, plaintext.as_ref())?;
        let mut out = Vec::with_capacity(crypto::SALT_LEN + ciphertext.len());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&ciphertext);

        // Write to a temp file then rename, so a crash mid-write can't
        // corrupt the only copy of the vault.
        let tmp_path = self.path.with_extension("tmp");
        std::fs::write(&tmp_path, &out)?;
        std::fs::rename(&tmp_path, &self.path)?;
        Ok(())
    }

    pub fn hosts(&self) -> &[Host] {
        &self.data.hosts
    }

    pub fn add_host(&mut self, host: Host) -> Result<()> {
        self.data.hosts.push(host);
        self.save()
    }

    pub fn update_host(&mut self, host: Host) -> Result<()> {
        match self.data.hosts.iter_mut().find(|h| h.id == host.id) {
            Some(existing) => *existing = host,
            None => return Err(anyhow!("host {} not found", host.id)),
        }
        self.save()
    }

    pub fn remove_host(&mut self, id: Uuid) -> Result<()> {
        self.data.hosts.retain(|h| h.id != id);
        self.save()
    }

    /// Persist a new sidebar order. `ordered_ids` must list every host exactly
    /// once, in the desired order.
    pub fn reorder_hosts(&mut self, ordered_ids: &[Uuid]) -> Result<()> {
        if ordered_ids.len() != self.data.hosts.len() {
            return Err(anyhow!(
                "reorder expected {} ids, got {}",
                self.data.hosts.len(),
                ordered_ids.len()
            ));
        }
        let mut reordered = Vec::with_capacity(ordered_ids.len());
        for id in ordered_ids {
            let host = self
                .data
                .hosts
                .iter()
                .find(|h| h.id == *id)
                .cloned()
                .ok_or_else(|| anyhow!("host {id} not found"))?;
            reordered.push(host);
        }
        self.data.hosts = reordered;
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{AuthMethod, Host};
    use crate::secret::SecretString;

    struct TempVault {
        dir: PathBuf,
    }

    impl TempVault {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("termicrab-test-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }

        fn path(&self) -> PathBuf {
            self.dir.join("vault.bin")
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn sample_host(name: &str) -> Host {
        Host::new(
            name,
            "example.com",
            22,
            "root",
            AuthMethod::Password(SecretString::new("pw")),
        )
    }

    #[test]
    fn create_add_and_unlock_round_trip() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        vault.add_host(sample_host("box")).unwrap();

        let opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(opened.hosts().len(), 1);
        assert_eq!(opened.hosts()[0].name, "box");
        assert_eq!(opened.hosts()[0].address, "example.com");
        assert_eq!(opened.hosts()[0].username, "root");
    }

    #[test]
    fn wrong_password_fails() {
        let tmp = TempVault::new();
        Vault::create_at(tmp.path(), "correct horse").unwrap();
        assert!(Vault::unlock_at(tmp.path(), "nope").is_err());
    }

    #[test]
    fn legacy_vault_json_deserializes_plain_string_secrets() {
        let json = r#"{
            "id": "550e8400-e29b-41d4-a716-446655440000",
            "name": "box",
            "address": "example.com",
            "port": 22,
            "username": "root",
            "auth": {
                "PrivateKey": {
                    "path": "/tmp/id_ed25519",
                    "passphrase": "key-pass"
                }
            },
            "tags": []
        }"#;
        let host: Host = serde_json::from_str(json).unwrap();
        match &host.auth {
            AuthMethod::PrivateKey { passphrase, .. } => {
                assert_eq!(passphrase.as_ref().map(|p| p.as_ref()), Some("key-pass"));
            }
            AuthMethod::Password(_) => panic!("expected private key auth"),
        }

        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "vault-pass").unwrap();
        vault.add_host(host).unwrap();
        let opened = Vault::unlock_at(tmp.path(), "vault-pass").unwrap();
        match &opened.hosts()[0].auth {
            AuthMethod::PrivateKey { passphrase, .. } => {
                assert_eq!(passphrase.as_ref().map(|p| p.as_ref()), Some("key-pass"));
            }
            AuthMethod::Password(_) => panic!("expected private key auth"),
        }
    }

    #[test]
    fn reorder_hosts_persists() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        vault.add_host(sample_host("first")).unwrap();
        vault.add_host(sample_host("second")).unwrap();
        vault.add_host(sample_host("third")).unwrap();
        let order: Vec<_> = vault.hosts().iter().map(|h| h.id).collect();
        let mut reversed = order.clone();
        reversed.reverse();
        vault.reorder_hosts(&reversed).unwrap();
        let opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        let names: Vec<_> = opened.hosts().iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, vec!["third", "second", "first"]);
    }

    #[test]
    fn update_and_remove_persist() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        vault.add_host(sample_host("box")).unwrap();

        let mut host = vault.hosts()[0].clone();
        host.name = "renamed".into();
        let id = host.id;
        vault.update_host(host).unwrap();

        let mut opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(opened.hosts().len(), 1);
        assert_eq!(opened.hosts()[0].name, "renamed");

        opened.remove_host(id).unwrap();
        let opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert!(opened.hosts().is_empty());
    }
}
