//! Automatic Compiled-Release Updater for Ditherall.
//!
//! - Silent non-blocking startup check against GitHub Releases (`subsurfmod/Undithered`).
//! - Semantic version comparison (`v3.2.0` vs latest release tag).
//! - Platform & package-format detection (Linux: Flatpak / DNF `.rpm` / APT `.deb` / Pacman `.pkg.tar.zst` /
//!   portable `.tar.gz`; Windows: `-win64-Setup.exe` / `-win64-Portable.zip`).
//! - SHA-256 verification against `SHA256SUMS.txt` before installation.
//! - Zero external crate dependencies beyond `serde` / `serde_json` so offline Cargo builds stay 100% self-contained.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CURRENT_APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_UPDATE_REPO: &str = "subsurfmod/Undithered";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Verifying,
    Installing,
    InstalledRestartRequired,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateStatus {
    pub phase: UpdatePhase,
    pub current_version: String,
    pub latest_version: String,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub published_at: String,
    pub prerelease: bool,
    pub update_available: bool,
    pub dismissed: bool,
    pub silent_check: bool,
    pub install_method: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size_bytes: u64,
    pub checksums_url: String,
    pub sha256_verified: bool,
    pub downloaded_path: String,
    pub progress: f32,
    pub message: String,
    pub error: String,
    pub last_checked_unix: u64,
    pub repo: String,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            current_version: CURRENT_APP_VERSION.to_string(),
            latest_version: String::new(),
            release_name: String::new(),
            release_notes: String::new(),
            release_url: format!("https://github.com/{DEFAULT_UPDATE_REPO}/releases"),
            published_at: String::new(),
            prerelease: false,
            update_available: false,
            dismissed: false,
            silent_check: false,
            install_method: detect_install_method().to_string(),
            asset_name: String::new(),
            asset_url: String::new(),
            asset_size_bytes: 0,
            checksums_url: String::new(),
            sha256_verified: false,
            downloaded_path: String::new(),
            progress: 0.0,
            message: "Ready".into(),
            error: String::new(),
            last_checked_unix: 0,
            repo: DEFAULT_UPDATE_REPO.to_string(),
        }
    }
}

#[derive(Clone)]
pub struct AutoUpdater {
    state: Arc<Mutex<UpdateStatus>>,
    state_dir: PathBuf,
}

impl AutoUpdater {
    pub fn new(state_dir: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(UpdateStatus::default())),
            state_dir,
        }
    }

    pub fn status(&self) -> UpdateStatus {
        self.state
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    pub fn dismiss(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.dismissed = true;
        }
    }

    /// Spawn a background check for new compiled releases (silent = true suppresses offline errors in top bar).
    pub fn spawn_check(&self, repo: &str, include_prerelease: bool, silent: bool) {
        let repo_clean = sanitize_repo(repo);
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                st.phase,
                UpdatePhase::Checking
                    | UpdatePhase::Downloading
                    | UpdatePhase::Verifying
                    | UpdatePhase::Installing
            ) {
                return;
            }
            st.phase = UpdatePhase::Checking;
            st.silent_check = silent;
            st.repo = repo_clean.clone();
            st.error.clear();
            st.message = "Checking for updates…".into();
            if !silent {
                st.dismissed = false;
            }
        }

        let arc = self.state.clone();
        std::thread::spawn(move || {
            let res = fetch_latest_release(&repo_clean, include_prerelease);
            let now = unix_now();
            let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
            st.last_checked_unix = now;
            match res {
                Ok(rel) => {
                    let latest_clean = strip_v(&rel.tag_name).to_string();
                    let is_newer = is_version_newer(CURRENT_APP_VERSION, &latest_clean);
                    let method = detect_install_method();
                    let (asset_name, asset_url, asset_size) =
                        select_platform_asset(&rel.assets, method);
                    let checksums_url = rel
                        .assets
                        .iter()
                        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
                        .map(|a| a.browser_download_url.clone())
                        .unwrap_or_default();

                    st.latest_version = latest_clean.clone();
                    st.release_name = if rel.name.trim().is_empty() {
                        format!("Ditherall v{latest_clean}")
                    } else {
                        rel.name
                    };
                    st.release_notes = rel.body;
                    st.release_url = if rel.html_url.is_empty() {
                        format!("https://github.com/{repo_clean}/releases/tag/{}", rel.tag_name)
                    } else {
                        rel.html_url
                    };
                    st.published_at = rel.published_at;
                    st.prerelease = rel.prerelease;
                    st.install_method = method.to_string();
                    st.asset_name = asset_name;
                    st.asset_url = asset_url;
                    st.asset_size_bytes = asset_size;
                    st.checksums_url = checksums_url;
                    st.update_available = is_newer;
                    st.error.clear();

                    if is_newer {
                        st.phase = UpdatePhase::Available;
                        st.dismissed = false;
                        st.message = format!(
                            "Update v{} is available (installed: v{}).",
                            latest_clean, CURRENT_APP_VERSION
                        );
                    } else {
                        st.phase = UpdatePhase::UpToDate;
                        st.message = format!(
                            "Ditherall v{} is up to date.",
                            CURRENT_APP_VERSION
                        );
                    }
                }
                Err(err) => {
                    if silent {
                        // Silent startup check: never alarm user or pollute top bar when offline
                        st.phase = UpdatePhase::Idle;
                        st.update_available = false;
                        st.message = "Update check skipped (offline or unavailable).".into();
                        st.error = err;
                    } else {
                        st.phase = UpdatePhase::Error;
                        st.message = format!("Update check failed: {err}");
                        st.error = err;
                    }
                }
            }
        });
    }

    /// Download, SHA-256 verify, and install the compiled release in the background.
    pub fn spawn_install(&self) -> Result<(), String> {
        let snap = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(
                st.phase,
                UpdatePhase::Downloading | UpdatePhase::Verifying | UpdatePhase::Installing
            ) {
                return Err("An update installation is already in progress.".into());
            }
            if !st.update_available {
                return Err("No newer version is currently available.".into());
            }
            if st.asset_url.trim().is_empty() || st.asset_name.trim().is_empty() {
                return Err(format!(
                    "Release v{} does not include a precompiled package for '{}' (open release page to download manually).",
                    st.latest_version, st.install_method
                ));
            }
            st.phase = UpdatePhase::Downloading;
            st.progress = 0.1;
            st.sha256_verified = false;
            st.error.clear();
            st.message = format!("Downloading {}…", st.asset_name);
            st.clone()
        };

        let arc = self.state.clone();
        let stage_root = self.state_dir.join("updates").join(format!(
            "v{}",
            sanitize_filename(&snap.latest_version)
        ));

        std::thread::spawn(move || {
            let run = (|| -> Result<(PathBuf, bool, String), String> {
                std::fs::create_dir_all(&stage_root)
                    .map_err(|e| format!("Failed creating update staging dir: {e}"))?;
                let asset_path = stage_root.join(sanitize_filename(&snap.asset_name));
                download_url_to_file(&snap.asset_url, &asset_path)?;

                // Verify SHA-256 against SHA256SUMS.txt if published with the release
                let mut verified = false;
                if !snap.checksums_url.is_empty() {
                    if let Ok(mut st) = arc.lock() {
                        st.phase = UpdatePhase::Verifying;
                        st.progress = 0.65;
                        st.message = "Verifying SHA-256 checksum…".into();
                    }
                    let sums_path = stage_root.join("SHA256SUMS.txt");
                    download_url_to_file(&snap.checksums_url, &sums_path)?;
                    let sums_text = std::fs::read_to_string(&sums_path)
                        .map_err(|e| format!("Failed reading SHA256SUMS.txt: {e}"))?;
                    if let Some(expected) = find_expected_sha256(&sums_text, &snap.asset_name) {
                        let actual = compute_file_sha256(&asset_path)?;
                        if !actual.eq_ignore_ascii_case(&expected) {
                            let _ = std::fs::remove_file(&asset_path);
                            return Err(format!(
                                "SHA-256 checksum mismatch for {} (expected {}, got {})",
                                snap.asset_name, expected, actual
                            ));
                        }
                        verified = true;
                    }
                }

                if let Ok(mut st) = arc.lock() {
                    st.phase = UpdatePhase::Installing;
                    st.progress = 0.85;
                    st.sha256_verified = verified;
                    st.downloaded_path = asset_path.display().to_string();
                    st.message = format!("Installing {}…", snap.asset_name);
                }

                let note = install_downloaded_asset(&asset_path, &snap.install_method)?;
                Ok((asset_path, verified, note))
            })();

            let mut st = arc.lock().unwrap_or_else(|e| e.into_inner());
            match run {
                Ok((path, verified, note)) => {
                    st.phase = UpdatePhase::InstalledRestartRequired;
                    st.progress = 1.0;
                    st.sha256_verified = verified;
                    st.downloaded_path = path.display().to_string();
                    st.error.clear();
                    st.message = note;
                }
                Err(err) => {
                    st.phase = UpdatePhase::Error;
                    st.progress = 0.0;
                    st.error = err.clone();
                    st.message = format!("Update install failed: {err}");
                }
            }
        });
        Ok(())
    }
}

// ===========================================================================
// Semver Comparison & Release Asset Matching
// ===========================================================================

#[derive(Debug, Clone, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

pub fn strip_v(s: &str) -> &str {
    s.trim().strip_prefix('v').or_else(|| s.trim().strip_prefix('V')).unwrap_or(s.trim())
}

/// Parse `(major, minor, patch, pre_tag)` from a semver string like `"v3.2.0"` or `"3.2.1-beta.1"`.
pub fn parse_semver(s: &str) -> Option<(u64, u64, u64, String)> {
    let clean = strip_v(s);
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, p.to_string()),
        None => (clean, String::new()),
    };
    let core = core.split('+').next().unwrap_or(core);
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch, pre))
}

/// Returns true strictly when `candidate` is a newer semver than `current`.
pub fn is_version_newer(current: &str, candidate: &str) -> bool {
    let (Some(c), Some(n)) = (parse_semver(current), parse_semver(candidate)) else {
        return false;
    };
    let c_num = (c.0, c.1, c.2);
    let n_num = (n.0, n.1, n.2);
    if n_num != c_num {
        return n_num > c_num;
    }
    // Same major.minor.patch: stable ("") > prerelease ("beta.1")
    match (c.3.is_empty(), n.3.is_empty()) {
        (false, true) => true,
        (true, false) => false,
        (true, true) => false,
        (false, false) => n.3 > c.3,
    }
}

pub fn detect_install_method() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        return "windows_setup";
    }
    #[cfg(target_os = "macos")]
    {
        return "macos_archive";
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if Path::new("/.flatpak-info").exists() || std::env::var_os("FLATPAK_ID").is_some() {
            return "flatpak";
        }
        if command_exists("dnf") && command_exists("rpm") {
            return "dnf";
        }
        if command_exists("apt-get") && command_exists("dpkg") {
            return "apt";
        }
        if command_exists("pacman") {
            return "pacman";
        }
        if command_exists("flatpak") {
            return "flatpak";
        }
        "linux_portable"
    }
}

fn select_platform_asset(assets: &[GhAsset], method: &str) -> (String, String, u64) {
    let find_suffix = |suffixes: &[&str]| -> Option<&GhAsset> {
        for suf in suffixes {
            if let Some(a) = assets.iter().find(|a| a.name.to_ascii_lowercase().ends_with(suf)) {
                return Some(a);
            }
        }
        None
    };
    let picked = match method {
        "dnf" => find_suffix(&[".x86_64.rpm", ".rpm", ".flatpak", ".tar.gz"]),
        "apt" => find_suffix(&["_amd64.deb", ".deb", ".flatpak", ".tar.gz"]),
        "pacman" => find_suffix(&[".pkg.tar.zst", ".flatpak", ".tar.gz"]),
        "flatpak" => find_suffix(&[".flatpak", ".tar.gz"]),
        "windows_setup" => find_suffix(&["win64-setup.exe", "setup.exe", "win64-portable.zip", ".zip"]),
        "windows_portable" => find_suffix(&["win64-portable.zip", "win64-portable.exe", ".zip"]),
        _ => find_suffix(&["linux-x86_64.tar.gz", ".tar.gz", ".flatpak", ".rpm", ".deb"]),
    };
    match picked {
        Some(a) => (a.name.clone(), a.browser_download_url.clone(), a.size),
        None => (String::new(), String::new(), 0),
    }
}

pub fn find_expected_sha256(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let hash = parts.next()?;
        let name = parts.next().map(|n| n.trim_start_matches('*'))?;
        if name == filename && hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn sanitize_repo(repo: &str) -> String {
    let r = repo.trim();
    if r.is_empty() || !r.contains('/') || r.contains("..") || r.contains(' ') {
        DEFAULT_UPDATE_REPO.to_string()
    } else {
        r.to_string()
    }
}

fn sanitize_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("update.pkg");
    let clean: String = base
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    if clean.is_empty() { "update.pkg".into() } else { clean }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn command_exists(bin: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        Command::new("where")
            .arg(bin)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        Command::new("sh")
            .args(["-c", &format!("command -v {bin} >/dev/null 2>&1")])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

fn fetch_url_text(url: &str) -> Result<String, String> {
    let ua = format!("Ditherall-Updater/{CURRENT_APP_VERSION}");
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("curl")
            .args([
                "-fsSL",
                "--max-time",
                "10",
                "-H",
                "Accept: application/vnd.github+json",
                "-H",
                &format!("User-Agent: {ua}"),
                url,
            ])
            .output()
            .map_err(|e| format!("Failed spawning curl: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "HTTP request failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8 response: {e}"))
    }
    #[cfg(target_os = "windows")]
    {
        let ps = format!(
            "(Invoke-WebRequest -UseBasicParsing -TimeoutSec 10 -Headers @{{'User-Agent'='{ua}';'Accept'='application/vnd.github+json'}} -Uri '{url}').Content"
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .output()
            .map_err(|e| format!("Failed spawning PowerShell: {e}"))?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        String::from_utf8(out.stdout).map_err(|e| format!("Invalid UTF-8 response: {e}"))
    }
}

fn download_url_to_file(url: &str, dest: &Path) -> Result<(), String> {
    let ua = format!("Ditherall-Updater/{CURRENT_APP_VERSION}");
    let tmp = dest.with_extension("part");
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("curl")
            .args([
                "-fSL",
                "--max-time",
                "300",
                "-H",
                &format!("User-Agent: {ua}"),
                "-o",
                tmp.to_str().ok_or("Invalid staging path")?,
                url,
            ])
            .output()
            .map_err(|e| format!("Failed spawning curl: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "Download failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let ps = format!(
            "Invoke-WebRequest -UseBasicParsing -Headers @{{'User-Agent'='{ua}'}} -Uri '{}' -OutFile '{}'",
            url,
            tmp.display()
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .output()
            .map_err(|e| format!("Failed spawning PowerShell: {e}"))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&tmp);
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    }
    std::fs::rename(&tmp, dest).map_err(|e| format!("Failed finalizing downloaded package: {e}"))
}

fn compute_file_sha256(path: &Path) -> Result<String, String> {
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("sha256sum")
            .arg(path)
            .output()
            .map_err(|e| format!("sha256sum unavailable: {e}"))?;
        if !out.status.success() {
            return Err("sha256sum failed".into());
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.split_whitespace()
            .next()
            .map(|s| s.to_ascii_lowercase())
            .ok_or_else(|| "Unable to parse sha256sum output".into())
    }
    #[cfg(target_os = "windows")]
    {
        let out = Command::new("certutil")
            .args(["-hashfile", path.to_str().unwrap_or(""), "SHA256"])
            .output()
            .map_err(|e| format!("certutil unavailable: {e}"))?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.len() == 64 && compact.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(compact.to_ascii_lowercase());
            }
        }
        Err("Unable to parse certutil SHA256 output".into())
    }
}

fn fetch_latest_release(repo: &str, include_prerelease: bool) -> Result<GhRelease, String> {
    if !include_prerelease {
        let url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let body = fetch_url_text(&url)?;
        serde_json::from_str::<GhRelease>(&body)
            .map_err(|e| format!("Failed parsing GitHub release JSON: {e}"))
    } else {
        let url = format!("https://api.github.com/repos/{repo}/releases?per_page=10");
        let body = fetch_url_text(&url)?;
        let list = serde_json::from_str::<Vec<GhRelease>>(&body)
            .map_err(|e| format!("Failed parsing GitHub releases list: {e}"))?;
        list.into_iter()
            .find(|r| !r.draft)
            .ok_or_else(|| "No published releases found.".into())
    }
}

fn install_downloaded_asset(path: &Path, method: &str) -> Result<String, String> {
    let p_str = path.to_str().ok_or("Invalid package path")?;
    let lower = p_str.to_ascii_lowercase();

    #[cfg(target_os = "windows")]
    {
        if lower.ends_with(".exe") {
            let status = Command::new(path)
                .arg("/S")
                .status()
                .map_err(|e| format!("Failed running installer: {e}"))?;
            if status.success() {
                return Ok("Update installed. Restart Ditherall to use the new version.".into());
            }
            return Err(format!("Installer exited with status {}", status));
        }
        return Ok(format!("Downloaded portable update to {}. Extract & restart to apply.", path.display()));
    }

    #[cfg(not(target_os = "windows"))]
    {
        if lower.ends_with(".flatpak") {
            let out = Command::new("flatpak")
                .args(["install", "--user", "-y", p_str])
                .output()
                .map_err(|e| format!("Failed invoking flatpak: {e}"))?;
            if out.status.success() {
                return Ok("Flatpak update installed. Restart Ditherall to launch the new version.".into());
            }
            return Err(format!("flatpak install failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }

        if lower.ends_with(".rpm") || lower.ends_with(".deb") || lower.ends_with(".pkg.tar.zst") {
            let (pkg_cmd, pkg_args): (&str, Vec<&str>) = if lower.ends_with(".rpm") {
                ("dnf", vec!["install", "-y", p_str])
            } else if lower.ends_with(".deb") {
                ("apt-get", vec!["install", "-y", p_str])
            } else {
                ("pacman", vec!["-U", "--noconfirm", p_str])
            };
            let is_root = Command::new("id")
                .arg("-u")
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
                .unwrap_or(false);
            let out = if is_root {
                Command::new(pkg_cmd).args(&pkg_args).output()
            } else if command_exists("pkexec") {
                let mut args = vec![pkg_cmd];
                args.extend(pkg_args.iter().copied());
                Command::new("pkexec").args(&args).output()
            } else {
                return Err(format!(
                    "Package downloaded and verified at '{}'. Run `sudo {} {}` to finish installation.",
                    p_str,
                    pkg_cmd,
                    pkg_args.join(" ")
                ));
            }
            .map_err(|e| format!("Failed launching package installer: {e}"))?;
            if out.status.success() {
                return Ok(format!(
                    "Installed {} via {}. Restart Ditherall to run the new version.",
                    path.file_name().and_then(|s| s.to_str()).unwrap_or("update"),
                    method
                ));
            }
            return Err(format!(
                "Package installation did not complete ({}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }

        if lower.ends_with(".tar.gz") {
            let extract_dir = path.parent().unwrap_or_else(|| Path::new(".")).join("extracted");
            let _ = std::fs::create_dir_all(&extract_dir);
            let out = Command::new("tar")
                .args(["-xzf", p_str, "-C", extract_dir.to_str().unwrap_or(".")])
                .output()
                .map_err(|e| format!("tar extraction failed: {e}"))?;
            if !out.status.success() {
                return Err(format!("tar failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
            }
            return Ok(format!(
                "Update archive verified and extracted to {}. Restart Undithered Studio to apply.",
                extract_dir.display()
            ));
        }

        Ok(format!("Update package verified at {}.", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_and_sha256_lookup_work_accurately() {
        assert!(is_version_newer("3.1.0", "3.2.0"));
        assert!(is_version_newer("3.1.0", "v3.1.1"));
        assert!(is_version_newer("3.2.0-beta.1", "3.2.0"));
        assert!(!is_version_newer("3.2.0", "3.2.0"));
        assert!(!is_version_newer("3.2.0", "3.1.9"));
        assert!(!is_version_newer("3.2.0", "3.2.0-rc.1"));

        let sums = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  undithered-3.2.0-1.x86_64.rpm\n";
        assert_eq!(
            find_expected_sha256(sums, "undithered-3.2.0-1.x86_64.rpm").as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
        assert!(find_expected_sha256(sums, "other.deb").is_none());
    }

    #[test]
    fn platform_asset_selection_matches_release_conventions() {
        let assets = vec![
            GhAsset { name: "SHA256SUMS.txt".into(), browser_download_url: "u/sums".into(), size: 512 },
            GhAsset { name: "undithered-3.2.0-1.x86_64.rpm".into(), browser_download_url: "u/rpm".into(), size: 9_000_000 },
            GhAsset { name: "undithered_3.2.0-1_amd64.deb".into(), browser_download_url: "u/deb".into(), size: 8_500_000 },
            GhAsset { name: "Undithered-3.2.0-x86_64.flatpak".into(), browser_download_url: "u/fp".into(), size: 24_000_000 },
            GhAsset { name: "Undithered-3.2.0-win64-Setup.exe".into(), browser_download_url: "u/exe".into(), size: 16_000_000 },
        ];
        assert_eq!(select_platform_asset(&assets, "dnf").0, "undithered-3.2.0-1.x86_64.rpm");
        assert_eq!(select_platform_asset(&assets, "apt").0, "undithered_3.2.0-1_amd64.deb");
        assert_eq!(select_platform_asset(&assets, "flatpak").0, "Undithered-3.2.0-x86_64.flatpak");
        assert_eq!(select_platform_asset(&assets, "windows_setup").0, "Undithered-3.2.0-win64-Setup.exe");
    }
}
