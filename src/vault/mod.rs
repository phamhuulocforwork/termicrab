mod crypto;

use crate::host::{Host, Macro, MacroScope};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;
use zeroize::Zeroizing;

/// A file opened recently, remembered across restarts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecentFile {
    pub host_id: Uuid,
    pub path: String,
    pub name: String,
    /// Unix seconds when the file was last opened.
    pub opened_at: u64,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct VaultData {
    hosts: Vec<Host>,
    /// Legacy macros shared by every host. Migrated into `macros` on open;
    /// kept so older vaults still deserialize.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    global_macros: Vec<Macro>,
    /// Every macro, each carrying its own scope.
    #[serde(default)]
    macros: Vec<Macro>,
    /// Recently opened files, newest first.
    #[serde(default)]
    recent_files: Vec<RecentFile>,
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

        let mut vault = Self {
            path,
            salt,
            key,
            data,
        };
        vault.migrate_legacy_macros()?;
        Ok(vault)
    }

    /// Move macros out of the legacy `global_macros` / `Host.macros` fields
    /// into the single scoped list. Duplicates are merged only when both the
    /// name and the executable steps are identical; the legacy fields are
    /// emptied, so a second run is a no-op.
    fn migrate_legacy_macros(&mut self) -> Result<()> {
        let has_legacy = !self.data.global_macros.is_empty()
            || self.data.hosts.iter().any(|host| !host.macros.is_empty());
        if !has_legacy {
            return Ok(());
        }

        let mut merged = std::mem::take(&mut self.data.macros);
        for macro_def in std::mem::take(&mut self.data.global_macros) {
            merge_legacy_macro(&mut merged, macro_def, None);
        }
        for host in &mut self.data.hosts {
            let host_id = host.id;
            for macro_def in std::mem::take(&mut host.macros) {
                merge_legacy_macro(&mut merged, macro_def, Some(host_id));
            }
        }

        for (index, macro_def) in merged.iter().enumerate() {
            if merged[..index]
                .iter()
                .any(|previous| previous.name == macro_def.name)
            {
                log::warn!(
                    "macro migration: {:?} has multiple definitions with different content; \
                     keeping them as separate macros",
                    macro_def.name
                );
            }
        }

        self.data.macros = merged;
        self.backup()?;
        self.save()
    }

    /// Copy the vault file aside before a migration rewrites it. The original
    /// stays untouched until `save` atomically replaces it.
    fn backup(&self) -> Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis())
            .unwrap_or(0);
        let name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("vault.bin");
        let backup = self.path.with_file_name(format!("{name}.bak-{stamp}"));
        std::fs::copy(&self.path, backup)?;
        Ok(())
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

    pub fn macros(&self) -> &[Macro] {
        &self.data.macros
    }

    pub fn macros_for_host(&self, host_id: Uuid) -> impl Iterator<Item = &Macro> {
        self.data
            .macros
            .iter()
            .filter(move |macro_def| macro_def.applies_to(host_id))
    }

    pub fn set_macros(&mut self, macros: Vec<Macro>) -> Result<()> {
        self.data.macros = macros;
        self.save()
    }

    /// How many recently opened files the vault keeps.
    pub const RECENT_FILES_LIMIT: usize = 10;

    pub fn recent_files(&self) -> &[RecentFile] {
        &self.data.recent_files
    }

    /// Move `entry` to the front (one row per host + path) and drop the oldest
    /// entries past the limit.
    pub fn record_recent_file(&mut self, entry: RecentFile) -> Result<()> {
        self.data
            .recent_files
            .retain(|recent| !(recent.host_id == entry.host_id && recent.path == entry.path));
        self.data.recent_files.insert(0, entry);
        self.data.recent_files.truncate(Self::RECENT_FILES_LIMIT);
        self.save()
    }

    pub fn clear_recent_files(&mut self) -> Result<()> {
        self.data.recent_files.clear();
        self.save()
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
        for macro_def in &mut self.data.macros {
            if let MacroScope::Hosts(hosts) = &mut macro_def.scope {
                hosts.retain(|host_id| *host_id != id);
            }
        }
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

fn merge_legacy_macro(macros: &mut Vec<Macro>, mut incoming: Macro, host_id: Option<Uuid>) {
    if let Some(existing) = macros.iter_mut().find(|m| m.same_definition(&incoming)) {
        match (host_id, &mut existing.scope) {
            (None, scope) => *scope = MacroScope::Global,
            (Some(host_id), MacroScope::Hosts(hosts)) => {
                if !hosts.contains(&host_id) {
                    hosts.push(host_id);
                }
            }
            (Some(_), MacroScope::Global) => {}
        }
        if existing.description.is_empty() {
            existing.description = incoming.description;
        }
        if existing.id.is_nil() {
            existing.id = Uuid::new_v4();
        }
        return;
    }

    if incoming.id.is_nil() {
        incoming.id = Uuid::new_v4();
    }
    incoming.scope = match host_id {
        Some(host_id) => MacroScope::Hosts(vec![host_id]),
        None => MacroScope::Global,
    };
    macros.push(incoming);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{AuthMethod, Host, Macro, MacroStep};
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
    fn recent_files_dedupe_cap_and_persist() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        let host_id = Uuid::new_v4();
        let entry = |path: &str, at: u64| RecentFile {
            host_id,
            path: path.to_string(),
            name: path.rsplit('/').next().unwrap().to_string(),
            opened_at: at,
        };
        vault.record_recent_file(entry("/a.txt", 1)).unwrap();
        vault.record_recent_file(entry("/b.txt", 2)).unwrap();
        vault.record_recent_file(entry("/a.txt", 3)).unwrap();
        assert_eq!(vault.recent_files().len(), 2);
        assert_eq!(vault.recent_files()[0].opened_at, 3);
        for i in 0..15 {
            vault
                .record_recent_file(entry(&format!("/f{i}.txt"), 10 + i))
                .unwrap();
        }
        assert_eq!(vault.recent_files().len(), Vault::RECENT_FILES_LIMIT);
        let reopened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(reopened.recent_files()[0].path, "/f14.txt");
        vault.clear_recent_files().unwrap();
        assert!(vault.recent_files().is_empty());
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
    fn macros_persist() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        vault
            .set_macros(vec![Macro::new(
                "login",
                vec![MacroStep::TypeCommand {
                    command: "whoami".into(),
                }],
            )])
            .unwrap();

        let opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(opened.macros().len(), 1);
        assert_eq!(opened.macros()[0].name, "login");
    }

    fn command_step(command: &str) -> MacroStep {
        MacroStep::TypeCommand {
            command: command.into(),
        }
    }

    #[test]
    fn legacy_macros_migrate_and_merge() {
        let tmp = TempVault::new();
        let mut vault = Vault::create_at(tmp.path(), "correct horse").unwrap();
        let mut first = sample_host("first");
        let mut second = sample_host("second");
        let first_id = first.id;
        let second_id = second.id;

        // Same name and content on both hosts plus a global copy: one macro
        // with Global scope.
        first
            .macros
            .push(Macro::new("login", vec![command_step("whoami")]));
        second
            .macros
            .push(Macro::new("login", vec![command_step("whoami")]));
        vault
            .data
            .global_macros
            .push(Macro::new("login", vec![command_step("whoami")]));

        // Same name, different content: kept separate and linked to its host.
        first
            .macros
            .push(Macro::new("deploy", vec![command_step("make deploy")]));
        second
            .macros
            .push(Macro::new("deploy", vec![command_step("make release")]));

        vault.data.hosts.push(first);
        vault.data.hosts.push(second);
        vault.save().unwrap();

        let opened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(opened.macros().len(), 3);

        let login = opened
            .macros()
            .iter()
            .find(|m| m.name == "login")
            .unwrap();
        assert_eq!(login.scope, crate::host::MacroScope::Global);

        let deploy: Vec<_> = opened
            .macros()
            .iter()
            .filter(|m| m.name == "deploy")
            .collect();
        assert_eq!(deploy.len(), 2);
        assert!(deploy.iter().any(|m| m.applies_to(first_id)));
        assert!(deploy.iter().any(|m| m.applies_to(second_id)));
        assert!(!deploy[0].applies_to(Uuid::new_v4()));

        // The backup exists and a second open does not duplicate anything.
        let backups = std::fs::read_dir(&tmp.dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
            .count();
        assert_eq!(backups, 1);
        let reopened = Vault::unlock_at(tmp.path(), "correct horse").unwrap();
        assert_eq!(reopened.macros().len(), 3);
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
