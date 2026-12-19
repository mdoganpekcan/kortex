//! External media & metadata toolchain manager (`ffmpeg`, `ffprobe`, `yt-dlp`, `exiftool`).
//!
//! Resolves tools from `data/tools/` first, then `PATH`. Missing tools can be
//! downloaded on demand with SHA-256 verification into `data/tools/`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use super::News;
use crate::config::data_dir;
use crate::events::{AppEvent, EventSender};
use crate::log;
use crate::net::{self, Net};
use crate::update::offer::sha256;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolKind {
    Ffmpeg,
    Ffprobe,
    YtDlp,
    ExifTool,
}

impl ToolKind {
    pub const ALL: [ToolKind; 4] = [ToolKind::Ffmpeg, ToolKind::Ffprobe, ToolKind::YtDlp, ToolKind::ExifTool];

    pub fn exe_name(self) -> &'static str {
        match self {
            ToolKind::Ffmpeg => "ffmpeg.exe",
            ToolKind::Ffprobe => "ffprobe.exe",
            ToolKind::YtDlp => "yt-dlp.exe",
            ToolKind::ExifTool => "exiftool.exe",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Ffmpeg => "FFmpeg",
            ToolKind::Ffprobe => "FFprobe",
            ToolKind::YtDlp => "yt-dlp",
            ToolKind::ExifTool => "ExifTool",
        }
    }
}

pub fn tools_dir() -> PathBuf {
    data_dir().join("tools")
}

/// Searches `tools_dir()` first, then `PATH`.
pub fn find(kind: ToolKind) -> Option<PathBuf> {
    find_in(kind, &tools_dir(), std::env::var_os("PATH").as_deref())
}

fn find_in(kind: ToolKind, local_dir: &Path, path_env: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let local = local_dir.join(kind.exe_name());
    if local.is_file() {
        return Some(local);
    }
    let path_env = path_env?;
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(kind.exe_name());
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolchainStatus {
    pub missing: Vec<ToolKind>,
}

impl ToolchainStatus {
    pub fn all_ready(&self) -> bool {
        self.missing.is_empty()
    }
}

pub fn status() -> ToolchainStatus {
    let missing = ToolKind::ALL.into_iter().filter(|k| find(*k).is_none()).collect();
    ToolchainStatus { missing }
}

pub fn hex_sha256(bytes: &[u8]) -> Option<String> {
    let digest = sha256(bytes)?;
    Some(digest.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn verify_sha256(bytes: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim().to_ascii_lowercase();
    expected.len() == 64 && hex_sha256(bytes).is_some_and(|got| got == expected)
}

static INSTALLING: AtomicBool = AtomicBool::new(false);

pub fn is_installing() -> bool {
    INSTALLING.load(Ordering::Relaxed)
}

fn parse_sha256_sums(sums_text: &str, filename: &str) -> Option<String> {
    for line in sums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        if name.trim_start_matches('*') == filename && hash.len() == 64 {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn tar_extract(archive: &Path, dest: &Path) -> Result<(), String> {
    let tar = Path::new(r"C:\Windows\System32\tar.exe");
    let out = Command::new(tar)
        .args(["-xf", &archive.to_string_lossy(), "-C", &dest.to_string_lossy()])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("tar failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("tar extract failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

fn find_file_recursive(root: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_file_recursive(&p, name) {
                return Some(found);
            }
        } else if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(p);
        }
    }
    None
}

fn find_dir_recursive(root: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                return Some(p);
            }
            if let Some(found) = find_dir_recursive(&p, name) {
                return Some(found);
            }
        }
    }
    None
}

/// Downloads missing tools into `data/tools/` in a background thread.
pub fn install_missing(tx: EventSender) {
    if INSTALLING.swap(true, Ordering::SeqCst) {
        return;
    }
    net::spawn("toolchain-install", move || {
        let res = install_missing_sync();
        INSTALLING.store(false, Ordering::SeqCst);
        tx.send(AppEvent::Tool(News::ToolchainDone(res)));
    });
}

fn install_ytdlp(net: &Net, dir: &Path) -> Result<(), String> {
    const LIMIT: u32 = 80 * 1024 * 1024;
    let sums = net
        .bytes_up_to("https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS", LIMIT)
        .map_err(|e| format!("yt-dlp sums: {e}"))?
        .ok_or("yt-dlp SHA2-256SUMS unavailable")?;
    let sums_str = String::from_utf8_lossy(&sums);
    let expected = parse_sha256_sums(&sums_str, "yt-dlp.exe").ok_or("yt-dlp hash missing")?;
    let exe = net
        .bytes_up_to("https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe", LIMIT)
        .map_err(|e| format!("yt-dlp download: {e}"))?
        .ok_or("yt-dlp.exe download failed")?;
    if !verify_sha256(&exe, &expected) {
        return Err("yt-dlp.exe SHA-256 verification failed".into());
    }
    std::fs::write(dir.join("yt-dlp.exe"), exe).map_err(|e| e.to_string())
}

fn install_ffmpeg(net: &Net, dir: &Path) -> Result<(), String> {
    const LIMIT: u32 = 200 * 1024 * 1024;
    let expected = net
        .bytes_up_to("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip.sha256", 1024 * 1024)
        .map_err(|e| format!("ffmpeg sha256: {e}"))?
        .ok_or("ffmpeg sha256 unavailable")?;
    let expected_hex = String::from_utf8_lossy(&expected).split_whitespace().next().unwrap_or("").to_string();
    let zip_bytes = net
        .bytes_up_to("https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip", LIMIT)
        .map_err(|e| format!("ffmpeg zip: {e}"))?
        .ok_or("ffmpeg zip download failed")?;
    if !verify_sha256(&zip_bytes, &expected_hex) {
        return Err("ffmpeg SHA-256 verification failed".into());
    }
    let stage = dir.join("_stage_ffmpeg");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let zip_path = stage.join("ffmpeg.zip");
    std::fs::write(&zip_path, zip_bytes).map_err(|e| e.to_string())?;
    tar_extract(&zip_path, &stage)?;
    if let Some(ff) = find_file_recursive(&stage, "ffmpeg.exe") {
        std::fs::copy(ff, dir.join("ffmpeg.exe")).map_err(|e| e.to_string())?;
    }
    if let Some(fp) = find_file_recursive(&stage, "ffprobe.exe") {
        std::fs::copy(fp, dir.join("ffprobe.exe")).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&stage);
    Ok(())
}

fn install_exiftool(net: &Net, dir: &Path) -> Result<(), String> {
    const LIMIT: u32 = 80 * 1024 * 1024;
    let ver_bytes = net
        .bytes_up_to("https://exiftool.org/ver.txt", 1024 * 1024)
        .map_err(|e| format!("exiftool ver: {e}"))?
        .ok_or("exiftool version unavailable")?;
    let ver = String::from_utf8_lossy(&ver_bytes).trim().to_string();
    let url = format!("https://exiftool.org/exiftool-{ver}_64.zip");
    let zip_bytes = net
        .bytes_up_to(&url, LIMIT)
        .map_err(|e| format!("exiftool zip: {e}"))?
        .ok_or("exiftool zip download failed")?;
    let stage = dir.join("_stage_exiftool");
    let _ = std::fs::remove_dir_all(&stage);
    std::fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
    let zip_path = stage.join("exiftool.zip");
    std::fs::write(&zip_path, zip_bytes).map_err(|e| e.to_string())?;
    tar_extract(&zip_path, &stage)?;
    if let Some(exe) = find_file_recursive(&stage, "exiftool(-k).exe").or_else(|| find_file_recursive(&stage, "exiftool.exe")) {
        std::fs::copy(exe, dir.join("exiftool.exe")).map_err(|e| e.to_string())?;
        if let Some(sub) = find_dir_recursive(&stage, "exiftool_files") {
            let target_sub = dir.join("exiftool_files");
            let _ = std::fs::remove_dir_all(&target_sub);
            let _ = copy_dir_all(&sub, &target_sub);
        }
    }
    let _ = std::fs::remove_dir_all(&stage);
    Ok(())
}

fn install_missing_sync() -> Result<String, String> {
    let dir = tools_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let net = Net::new().map_err(|e| e.to_string())?;
    let mut installed = Vec::new();
    let mut errors = Vec::new();

    if find(ToolKind::YtDlp).is_none() {
        match install_ytdlp(&net, &dir) {
            Ok(()) => installed.push("yt-dlp"),
            Err(e) => errors.push(e),
        }
    }
    if find(ToolKind::Ffmpeg).is_none() || find(ToolKind::Ffprobe).is_none() {
        match install_ffmpeg(&net, &dir) {
            Ok(()) => installed.push("FFmpeg"),
            Err(e) => errors.push(e),
        }
    }
    if find(ToolKind::ExifTool).is_none() {
        match install_exiftool(&net, &dir) {
            Ok(()) => installed.push("ExifTool"),
            Err(e) => errors.push(e),
        }
    }

    if !errors.is_empty() {
        let msg = errors.join(" | ");
        log::debug(&format!("toolchain errors: {msg}"));
        if installed.is_empty() {
            return Err(msg);
        }
        return Err(format!("Installed {} — errors: {msg}", installed.join(", ")));
    }
    if installed.is_empty() {
        Ok("All tools are already installed".into())
    } else {
        log::debug(&format!("toolchain installed: {}", installed.join(", ")));
        Ok(format!("Installed: {}", installed.join(", ")))
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
        } else {
            std::fs::copy(entry.path(), dst.join(entry.file_name()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_prefers_local_tools_dir_over_path() {
        let root = std::env::temp_dir().join(format!("kortex-tc-{}", std::process::id()));
        let local = root.join("local");
        let path_dir = root.join("path");
        std::fs::create_dir_all(&local).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::write(local.join("ffmpeg.exe"), b"local").unwrap();
        std::fs::write(path_dir.join("ffmpeg.exe"), b"path").unwrap();
        std::fs::write(path_dir.join("yt-dlp.exe"), b"path").unwrap();

        let path_env = std::env::join_paths([&path_dir]).unwrap();
        assert_eq!(find_in(ToolKind::Ffmpeg, &local, Some(&path_env)), Some(local.join("ffmpeg.exe")));
        assert_eq!(find_in(ToolKind::YtDlp, &local, Some(&path_env)), Some(path_dir.join("yt-dlp.exe")));
        assert_eq!(find_in(ToolKind::ExifTool, &local, Some(&path_env)), None);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sha256_verification_catches_mismatch() {
        let data = b"not a program";
        let expected = "677c93aa613cf4ca6ad3b1083a7bbec27e691668a5eecb02e08a93ff55049589";
        assert!(verify_sha256(data, expected));
        assert!(!verify_sha256(b"tampered", expected));
        assert!(!verify_sha256(data, "short"));
    }

    #[test]
    fn parses_sha256_sums_manifest() {
        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.zip\n\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  yt-dlp.exe\n";
        assert_eq!(
            parse_sha256_sums(sums, "yt-dlp.exe"),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into())
        );
    }
}
