//! Update check against the project's GitHub releases.
//!
//! On startup the desktop app asks GitHub for the latest release. Anything that
//! goes wrong (no network, GitHub down, rate limit) means "no update": the check
//! never blocks or bothers the user. When a newer release exists, the user
//! chooses whether to install it; the installer package for this Mac is then
//! downloaded, its checksum verified, and opened in Installer.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LATEST_URL: &str = "https://api.github.com/repos/e-Policarpo/polyref/releases/latest";

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    pub asset_name: String,
    pub asset_url: String,
    pub size: u64,
    /// "sha256:<hex>" as reported by GitHub, when available.
    pub digest: Option<String>,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn client(timeout: Duration) -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(format!("polyref/{CURRENT_VERSION}"))
        .connect_timeout(Duration::from_secs(4))
        .timeout(timeout)
        .build()?)
}

/// Parse "v1.2.3" / "1.2" into comparable numbers.
pub fn parse_version(s: &str) -> Option<Vec<u64>> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(mut a), Some(mut b)) => {
            let n = a.len().max(b.len());
            a.resize(n, 0);
            b.resize(n, 0);
            a > b
        }
        _ => false,
    }
}

/// The package architecture to install. An Intel build running under Rosetta on
/// Apple Silicon is moved to the native package.
pub fn package_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        return "arm64";
    }
    let translated = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "sysctl.proc_translated"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
        .unwrap_or(false);
    if translated { "arm64" } else { "x86_64" }
}

/// Ask GitHub for the latest release. `Ok(None)` means up to date (or no
/// installer for this Mac in the release); errors mean the check could not run.
pub fn check() -> Result<Option<Release>> {
    let url = std::env::var("POLYREF_UPDATE_URL").unwrap_or_else(|_| LATEST_URL.to_string());
    let resp = client(Duration::from_secs(8))?
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // no releases published
    }
    let rel: GhRelease = resp.error_for_status()?.json()?;
    if rel.draft || rel.prerelease || !is_newer(&rel.tag_name, CURRENT_VERSION) {
        return Ok(None);
    }
    let version = rel.tag_name.trim_start_matches(['v', 'V']).to_string();
    let arch = package_arch();
    let wanted = format!("-{arch}.pkg");
    let Some(asset) = rel.assets.into_iter().find(|a| a.name.ends_with(&wanted)) else {
        return Ok(None);
    };
    Ok(Some(Release {
        version,
        notes: rel.body.unwrap_or_default().trim().to_string(),
        page: rel.html_url,
        asset_name: asset.name,
        asset_url: asset.browser_download_url,
        size: asset.size,
        digest: asset.digest,
    }))
}

/// Download the release's installer into the cache, reporting progress as a
/// fraction, and verify its checksum. Returns the package path.
pub fn download(rel: &Release, mut progress: impl FnMut(f32)) -> Result<PathBuf> {
    let dir = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("polyref");
    std::fs::create_dir_all(&dir)?;
    let name = Path::new(&rel.asset_name)
        .file_name()
        .ok_or_else(|| anyhow!("bad asset name {}", rel.asset_name))?;
    let dest = dir.join(name);
    let part = dest.with_extension("pkg.part");

    let mut resp = client(Duration::from_secs(600))?
        .get(&rel.asset_url)
        .send()?
        .error_for_status()
        .context("downloading the installer")?;
    let total = resp.content_length().unwrap_or(rel.size).max(1);
    let mut file = std::fs::File::create(&part)?;
    let mut buf = vec![0u8; 64 * 1024];
    let mut done = 0u64;
    loop {
        let n = resp.read(&mut buf)?;
        if n == 0 {
            break;
        }
        std::io::Write::write_all(&mut file, &buf[..n])?;
        done += n as u64;
        progress(done as f32 / total as f32);
    }
    drop(file);
    if rel.size > 0 && done != rel.size {
        bail!("download incomplete ({done} of {} bytes)", rel.size);
    }
    if let Some(d) = &rel.digest
        && let Some(want) = d.strip_prefix("sha256:")
    {
        let got = sha256(&part)?;
        if !got.eq_ignore_ascii_case(want) {
            let _ = std::fs::remove_file(&part);
            bail!("checksum mismatch: the download is corrupt");
        }
    }
    std::fs::rename(&part, &dest)?;
    Ok(dest)
}

fn sha256(path: &Path) -> Result<String> {
    let out = std::process::Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()?;
    if !out.status.success() {
        bail!("shasum failed");
    }
    Ok(String::from_utf8_lossy(&out.stdout).split_whitespace().next().unwrap_or("").to_string())
}

/// Open the package in Installer.
pub fn launch_installer(pkg: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open").arg(pkg).status()?;
    if !status.success() {
        bail!("could not open {}", pkg.display());
    }
    Ok(())
}

// --------------------------------------------------------------- preferences

#[derive(Default, Serialize, Deserialize)]
struct Prefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skipped_version: Option<String>,
}

fn prefs_path() -> PathBuf {
    crate::library::default_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
        .join("update.json")
}

fn load_prefs() -> Prefs {
    std::fs::read(prefs_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Whether the user asked not to be offered this version again.
pub fn is_skipped(version: &str) -> bool {
    load_prefs().skipped_version.as_deref() == Some(version)
}

pub fn skip(version: &str) -> Result<()> {
    let mut p = load_prefs();
    p.skipped_version = Some(version.to_string());
    let path = prefs_path();
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_vec_pretty(&p)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1", "0.9"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("0.2", "0.2.0"));
        assert!(!is_newer("v0.1.9", "0.2.0"));
        assert!(!is_newer("nightly", "0.2.0"));
        assert!(is_newer("v0.3.0-rc1", "0.2.0"));
    }
}
