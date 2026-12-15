//! Self-update from GitHub releases. No UI: callers decide when to check and
//! when to install, and show the result however they like.
//!
//! Flow: [`check`] -> `Some(UpdateInfo)` when a newer stable release exists ->
//! on Linux, [`install`] with a matching raw binary asset -> [`RestartRequired`].
//! Other platforms use `release_url` to download packaged assets manually.
//!
//! Linux release assets must be the raw executable (not an archive), named with
//! `linux` and the CPU architecture, e.g. `termicrab-linux-x86_64`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO_ENV: &str = "TERMICRAB_GITHUB_REPO";

/// Raw Linux binary attached to a release (used for in-app install).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxAsset {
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
    /// Set when the release ships a Linux binary matching this CPU.
    pub linux_asset: Option<LinuxAsset>,
}

/// Returned by [`install`]: the binary on disk is replaced, the running
/// process still uses the old one until it is restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartRequired;

#[derive(Debug)]
pub enum UpdateError {
    /// No repo from `TERMICRAB_GITHUB_REPO` or Cargo metadata.
    RepoUnknown,
    /// Not running on Linux, or no Linux asset to install.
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
            Self::Unsupported => write!(f, "self-update is only supported on Linux"),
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

fn pick_linux_asset(assets: &[Asset]) -> Option<LinuxAsset> {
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
            Some(LinuxAsset {
                name: a.name.clone(),
                download_url: a.browser_download_url.clone(),
            })
        } else {
            None
        }
    })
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
    let linux_asset = pick_linux_asset(&release.assets);
    if cfg!(target_os = "linux") && linux_asset.is_none() {
        return Err(UpdateError::NoAsset(release.tag_name.clone()));
    }
    Ok(Some(UpdateInfo {
        version: release.tag_name.trim_start_matches(['v', 'V']).to_string(),
        release_url: release.html_url.clone(),
        tag: release.tag_name,
        linux_asset,
    }))
}

/// Download the Linux asset and replace the running executable. On any failure
/// the original executable is left (or put back) in place.
pub async fn install(info: &UpdateInfo) -> Result<RestartRequired, UpdateError> {
    if !cfg!(target_os = "linux") {
        return Err(UpdateError::Unsupported);
    }
    let asset = info
        .linux_asset
        .as_ref()
        .ok_or(UpdateError::Unsupported)?;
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