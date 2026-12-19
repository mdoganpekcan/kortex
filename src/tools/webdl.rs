//! Public web media downloader (`Ctrl+Shift+D`): direct images via HTTP or
//! video/audio pages via `yt-dlp` into `Downloads\Kortex\`.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use super::News;
use super::convert::free_name;
use super::toolchain::{ToolKind, find};
use crate::events::{AppEvent, EventSender};
use crate::net::{self, Net};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UrlKind {
    DirectImage,
    MediaPage,
}

pub fn classify_url(raw: &str) -> Option<(UrlKind, String)> {
    let t = raw.trim().trim_matches('"').trim();
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    let path_part = lower.split(['?', '#']).next().unwrap_or("");
    let is_img = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp", ".avif"].iter().any(|e| path_part.ends_with(e));
    Some((if is_img { UrlKind::DirectImage } else { UrlKind::MediaPage }, t.to_string()))
}

fn downloads_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(crate::config::data_dir)
        .join("Downloads")
        .join("Kortex");
    let _ = std::fs::create_dir_all(&base);
    base
}

/// Starts downloading the clipboard URL in a background thread.
pub fn download_from_text(raw: &str, tx: EventSender) {
    let Some((kind, url)) = classify_url(raw) else {
        tx.send(AppEvent::Tool(News::WebDownload(Err("Clipboard has no valid http(s) media link".into()))));
        return;
    };
    net::spawn("webdl", move || {
        let res = match kind {
            UrlKind::DirectImage => download_image(&url),
            UrlKind::MediaPage => download_ytdlp(&url),
        };
        tx.send(AppEvent::Tool(News::WebDownload(res)));
    });
}

fn download_image(url: &str) -> Result<PathBuf, String> {
    let net = Net::new().map_err(|e| e.to_string())?;
    let bytes = net.bytes(url).map_err(|e| e.to_string())?.ok_or("Empty response")?;
    let path_part = url.split(['?', '#']).next().unwrap_or("");
    let ext = path_part.rsplit('.').next().filter(|e| e.len() <= 5).unwrap_or("jpg");
    let out = free_name(&downloads_dir(), "image", ext, std::path::Path::exists);
    std::fs::write(&out, bytes).map_err(|e| e.to_string())?;
    Ok(out)
}

fn download_ytdlp(url: &str) -> Result<PathBuf, String> {
    let ytdlp = find(ToolKind::YtDlp).ok_or("yt-dlp is not installed (install from Tools)")?;
    let dir = downloads_dir();
    let mut cmd = Command::new(ytdlp);
    cmd.args([
        "--no-playlist",
        "-P",
        &dir.to_string_lossy(),
        "-o",
        "%(title).80s [%(id)s].%(ext)s",
        "--print",
        "after_move:filepath",
    ]);
    if let Some(ff) = find(ToolKind::Ffmpeg)
        && let Some(ff_dir) = ff.parent()
    {
        cmd.args(["--ffmpeg-location", &ff_dir.to_string_lossy()]);
    }
    cmd.arg(url);
    let out = cmd.creation_flags(0x0800_0000).output().map_err(|e| format!("yt-dlp failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let first_line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("Download failed");
        return Err(first_line.to_string());
    }
    let path_line = String::from_utf8_lossy(&out.stdout).lines().last().unwrap_or("").trim().to_string();
    if path_line.is_empty() {
        Ok(dir)
    } else {
        Ok(PathBuf::from(path_line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_urls_properly() {
        assert_eq!(
            classify_url("  https://example.com/pic.png?size=large  "),
            Some((UrlKind::DirectImage, "https://example.com/pic.png?size=large".into()))
        );
        assert_eq!(
            classify_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"),
            Some((UrlKind::MediaPage, "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into()))
        );
        assert_eq!(classify_url("not a url"), None);
        assert_eq!(classify_url("ftp://example.com/a.mp4"), None);
    }
}
