//! Self-update from GitHub releases. No UI: callers decide when to check and
//! when to install, and show the result however they like.
//!
//! Flow: [`check`] -> `Some(UpdateInfo)` when a newer stable release exists ->
//! [`install`] with a matching asset -> [`RestartRequired`]. Other platforms
//! use `release_url` to download packaged assets manually.
//!
//! Linux release assets must be the raw executable (not an archive), named with
//! `linux` and the CPU architecture, e.g. `termicrab-linux-x86_64`. Windows
//! installs the NSIS setup, e.g. `Termicrab-0.1.3-x64-setup.exe`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO_ENV: &str = "TERMICRAB_GITHUB_REPO";

/// Raw Linux binary attached to a release (used for in-app install).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallAsset {
    pub name: String,
    pub download_url: String,
}

/// A newer release that can be installed or downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// Release tag, e.g. `v0.2.0`.
    pub tag: String,
    /// Tag without a leading `v`, e.g. `0.2.0`.
    pub version: String,
    pub release_url: String,
    /// Raw Linux binary or Windows setup for this CPU, used for in-app install.
    pub install_asset: Option<InstallAsset>,
    /// `SHA256SUMS` asset of the release, when it has one.
    pub checksums_url: Option<String>,
}

/// Returned by [`install`]: the binary on disk is replaced, the running
/// process still uses the old one until it is restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartRequired;

#[derive(Debug)]
pub enum UpdateError {
    /// No repo from `TERMICRAB_GITHUB_REPO` or Cargo metadata.
    RepoUnknown,
    /// Platform without in-app install, or no matching asset.
    Unsupported,
    Network(String),
    /// GitHub answered with something unexpected.
    BadResponse(String),
    /// A newer release exists but has no matching Linux binary asset.
    NoAsset(String),
    /// Replacing the executable failed (the old one has been restored).
    Install(String),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RepoUnknown => write!(
                f,
                "cannot determine the GitHub repository (set {REPO_ENV}=owner/repo)"
            ),
            Self::Unsupported => write!(f, "self-update is not supported on this platform"),
            Self::Network(e) => write!(f, "network error: {e}"),
            Self::BadResponse(e) => write!(f, "unexpected response from GitHub: {e}"),
            Self::NoAsset(tag) => write!(f, "release {tag} has no Linux binary for this CPU"),
            Self::Install(e) => write!(f, "could not install update: {e}"),
        }
    }
}

impl std::error::Error for UpdateError {}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// `owner/repo` from `TERMICRAB_GITHUB_REPO`, else the `repository` field in
/// Cargo.toml baked in at build time.
pub fn github_repo() -> Option<String> {
    if let Ok(v) = std::env::var(REPO_ENV) {
        let v = v.trim();
        if !v.is_empty() {
            return parse_repo(v);
        }
    }
    option_env!("CARGO_PKG_REPOSITORY").and_then(parse_repo)
}

/// Accepts `owner/repo`, `https://github.com/owner/repo(.git)` and
/// `git@github.com:owner/repo(.git)`.
fn parse_repo(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('/').trim_end_matches(".git");
    let path = match s.find("github.com") {
        Some(i) => s[i + "github.com".len()..].trim_start_matches([':', '/']),
        None if s.contains("://") || s.contains('@') => return None,
        None => s,
    };
    let mut parts = path.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// `(major, minor, patch)`; pre-release/build suffixes are ignored.
fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().map_or(Some(0), |s| s.parse().ok())?;
    let patch = it.next().map_or(Some(0), |s| s.parse().ok())?;
    Some((major, minor, patch))
}

fn is_newer(tag: &str, current: &str) -> bool {
    matches!((parse_version(tag), parse_version(current)), (Some(t), Some(c)) if t > c)
}

fn arch_aliases() -> &'static [&'static str] {
    match std::env::consts::ARCH {
        "x86_64" => &["x86_64", "amd64", "x64"],
        "aarch64" => &["aarch64", "arm64"],
        other => match other {
            "x86" => &["i686", "i386", "x86"],
            _ => &[],
        },
    }
}

fn pick_linux_asset(assets: &[Asset]) -> Option<InstallAsset> {
    const SKIP: &[&str] = &[
        ".sha256", ".sha512", ".md5", ".sig", ".asc", ".txt", ".json", ".sbom", ".deb", ".rpm",
        ".appimage", ".tar.gz", ".tgz", ".tar.xz", ".tar.zst", ".zip", ".gz", ".xz", ".zst",
    ];
    let arch = arch_aliases();
    assets.iter().find_map(|a| {
        let n = a.name.to_lowercase();
        if n.contains("linux")
            && arch.iter().any(|x| n.contains(x))
            && !SKIP.iter().any(|ext| n.ends_with(ext))
        {
            Some(InstallAsset {
                name: a.name.clone(),
                download_url: a.browser_download_url.clone(),
            })
        } else {
            None
        }
    })
}

fn pick_windows_setup_asset(assets: &[Asset]) -> Option<InstallAsset> {
    let is_setup = |a: &&Asset| a.name.to_lowercase().ends_with("-setup.exe");
    let arch = arch_aliases();
    let asset = assets
        .iter()
        .find(|a| is_setup(a) && arch.iter().any(|x| a.name.to_lowercase().contains(x)))
        .or_else(|| assets.iter().find(is_setup))?;
    Some(InstallAsset {
        name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
    })
}

/// Hex SHA256 of a release asset from a `SHA256SUMS` file body.
fn checksum_for<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?;
        let file = parts.next()?.trim_start_matches('*');
        let file = file.strip_prefix("./").unwrap_or(file);
        (file == name).then_some(hash)
    })
}

/// Lowercase hex SHA256 of `data`.
fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .user_agent(concat!("termicrab/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| UpdateError::Network(e.to_string()))
}

/// Look up the latest GitHub release. `Ok(None)` means already up to date.
pub async fn check() -> Result<Option<UpdateInfo>, UpdateError> {
    let repo = github_repo().ok_or(UpdateError::RepoUnknown)?;
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client()?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    let status = resp.status();
    // No published release yet.
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !status.is_success() {
        return Err(UpdateError::BadResponse(format!("HTTP {status}")));
    }
    let release: Release = resp
        .json()
        .await
        .map_err(|e| UpdateError::BadResponse(e.to_string()))?;
    if release.draft || release.prerelease || !is_newer(&release.tag_name, CURRENT_VERSION) {
        return Ok(None);
    }
    let install_asset = if cfg!(target_os = "linux") {
        pick_linux_asset(&release.assets)
    } else if cfg!(target_os = "windows") {
        pick_windows_setup_asset(&release.assets)
    } else {
        None
    };
    if cfg!(target_os = "linux") && install_asset.is_none() {
        return Err(UpdateError::NoAsset(release.tag_name.clone()));
    }
    let checksums_url = release
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS"))
        .map(|a| a.browser_download_url.clone());
    Ok(Some(UpdateInfo {
        version: release.tag_name.trim_start_matches(['v', 'V']).to_string(),
        release_url: release.html_url.clone(),
        tag: release.tag_name,
        install_asset,
        checksums_url,
    }))
}

/// Download the matching asset and install it. On any failure the current
/// installation is left (or put back) in place.
pub async fn install(info: &UpdateInfo) -> Result<RestartRequired, UpdateError> {
    let asset = info
        .install_asset
        .as_ref()
        .ok_or(UpdateError::Unsupported)?;
    if cfg!(target_os = "linux") {
        install_linux(asset).await
    } else if cfg!(target_os = "windows") {
        install_windows(asset, info.checksums_url.as_deref()).await
    } else {
        Err(UpdateError::Unsupported)
    }
}

/// Replace the running executable with the raw Linux binary.
async fn install_linux(asset: &InstallAsset) -> Result<RestartRequired, UpdateError> {
    let exe = std::env::current_exe().map_err(|e| UpdateError::Install(e.to_string()))?;
    let resp = client()?
        .get(&asset.download_url)
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdateError::Network(format!("HTTP {}", resp.status())));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    // ELF magic: refuse to replace the app with an HTML error page or archive.
    if !bytes.starts_with(b"\x7fELF") {
        return Err(UpdateError::BadResponse(
            "downloaded asset is not an executable".into(),
        ));
    }
    replace_exe(&exe, &bytes).map_err(|e| UpdateError::Install(e.to_string()))?;
    Ok(RestartRequired)
}

/// Download the NSIS setup and run it silently. The installer closes the
/// running app, replaces it and starts the new version.
async fn install_windows(
    asset: &InstallAsset,
    checksums_url: Option<&str>,
) -> Result<RestartRequired, UpdateError> {
    let client = client()?;
    let resp = client
        .get(&asset.download_url)
        .send()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(UpdateError::Network(format!("HTTP {}", resp.status())));
    }
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| UpdateError::Network(e.to_string()))?;
    if let Some(url) = checksums_url {
        let sums = client
            .get(url)
            .send()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        if !sums.status().is_success() {
            return Err(UpdateError::Network(format!(
                "HTTP {} for SHA256SUMS",
                sums.status()
            )));
        }
        let sums = sums
            .text()
            .await
            .map_err(|e| UpdateError::Network(e.to_string()))?;
        let expected = checksum_for(&sums, &asset.name).ok_or_else(|| {
            UpdateError::BadResponse(format!("SHA256SUMS has no entry for {}", asset.name))
        })?;
        if !sha256_hex(&bytes).eq_ignore_ascii_case(expected) {
            return Err(UpdateError::BadResponse(
                "downloaded installer does not match SHA256SUMS".into(),
            ));
        }
    }
    // PE magic: refuse to run an HTML error page.
    if !bytes.starts_with(b"MZ") {
        return Err(UpdateError::BadResponse(
            "downloaded asset is not a Windows executable".into(),
        ));
    }
    let path = std::env::temp_dir().join(&asset.name);
    std::fs::write(&path, &bytes).map_err(|e| UpdateError::Install(e.to_string()))?;
    std::process::Command::new(&path)
        .arg("/S")
        .spawn()
        .map_err(|e| UpdateError::Install(e.to_string()))?;
    Ok(RestartRequired)
}

/// Check, then install if a newer release exists. `Ok(None)` = up to date.
pub async fn check_and_install() -> Result<Option<(UpdateInfo, RestartRequired)>, UpdateError> {
    match check().await? {
        Some(info) => {
            let restart = install(&info).await?;
            Ok(Some((info, restart)))
        }
        None => Ok(None),
    }
}

/// Delete the `.old` executable left by a previous update. Call at startup.
pub fn cleanup_old() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(sibling(&exe, "old"));
    }
}

fn sibling(exe: &Path, ext: &str) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".");
    name.push(ext);
    exe.with_file_name(name)
}

/// `exe` -> `exe.old`, `exe.new` -> `exe`; rolls back if the second rename fails.
fn replace_exe(exe: &Path, data: &[u8]) -> std::io::Result<()> {

    let new = sibling(exe, "new");
    let old = sibling(exe, "old");
    let write = || -> std::io::Result<()> {
        std::fs::write(&new, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repo_forms() {
        for s in [
            "owner/repo",
            "https://github.com/owner/repo.git",
            "https://github.com/owner/repo",
            "git@github.com:owner/repo.git",
        ] {
            assert_eq!(parse_repo(s).as_deref(), Some("owner/repo"), "{s}");
        }
        assert_eq!(parse_repo("https://example.com/owner/repo"), None);
        assert_eq!(parse_repo(""), None);
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn picks_linux_binary() {
        let a = |n: &str| Asset {
            name: n.into(),
            browser_download_url: String::new(),
        };
        let arch = std::env::consts::ARCH;
        let assets = vec![
            a("termicrab-macos-aarch64"),
            a(&format!("termicrab-linux-{arch}.sha256")),
            a(&format!("termicrab-linux-{arch}.tar.gz")),
            a(&format!("termicrab-linux-{arch}")),
        ];
        let picked = pick_linux_asset(&assets).expect("linux asset");
        assert_eq!(picked.name, format!("termicrab-linux-{arch}"));
    }

    #[test]
    fn picks_windows_setup_installer() {
        let a = |n: &str| Asset {
            name: n.into(),
            browser_download_url: String::new(),
        };
        let arch = arch_aliases().first().copied().unwrap_or("x64");
        let setup = format!("Termicrab-0.1.3-{arch}-setup.exe");
        let assets = vec![
            a("termicrab-windows-x86_64-portable.exe"),
            a("Termicrab-0.1.3-x64.msi"),
            a(&setup),
        ];
        let picked = pick_windows_setup_asset(&assets).expect("windows setup");
        assert_eq!(picked.name, setup);
        assert_eq!(pick_windows_setup_asset(&assets[..2]), None);
    }

    #[test]
    fn reads_checksum_for_asset() {
        // SHA256SUMS is generated by `find .`, so names carry a `./` prefix.
        let sums = "aa11  ./termicrab-linux-x86_64\nbb22 *./Termicrab-0.1.3-x64-setup.exe\n";
        assert_eq!(checksum_for(sums, "Termicrab-0.1.3-x64-setup.exe"), Some("bb22"));
        assert_eq!(checksum_for(sums, "termicrab-linux-x86_64"), Some("aa11"));
        assert_eq!(checksum_for(sums, "missing.exe"), None);
    }

    #[test]
    fn hashes_sha256() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[cfg(unix)]
    #[test]
    fn replace_exe_swaps_and_keeps_old() {
        let dir = std::env::temp_dir().join(format!("termicrab-upd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("app");
        std::fs::write(&exe, b"old").unwrap();
        replace_exe(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(sibling(&exe, "old")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }
}