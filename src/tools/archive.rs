//! Archive extraction & ZIP creation using Windows 11 built-in `tar.exe`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::convert::free_name;

const TAR: &str = r"C:\Windows\System32\tar.exe";

pub fn is_archive(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    matches!(ext.as_str(), "zip" | "tar" | "gz" | "tgz")
}

/// Extracts `archive` into a fresh sibling folder, never overwriting existing files.
pub fn extract(archive: &Path) -> Result<PathBuf, String> {
    if !archive.is_file() {
        return Err("Archive file not found".into());
    }
    let parent = archive.parent().ok_or("No parent directory")?;
    let stem = archive.file_stem().and_then(|s| s.to_str()).unwrap_or("extracted");
    let dest = free_name(parent, stem, "extracted", Path::exists);
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;

    let out = Command::new(TAR)
        .args(["-xf", &archive.to_string_lossy(), "-C", &dest.to_string_lossy()])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("tar failed: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(format!("Extract failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(dest)
}

/// Compresses `paths` into a new sibling `.zip` archive.
pub fn compress_zip(paths: &[PathBuf]) -> Result<PathBuf, String> {
    let first = paths.first().ok_or("No files to compress")?;
    let parent = first.parent().ok_or("No parent directory")?;
    let stem = if paths.len() == 1 {
        first.file_stem().and_then(|s| s.to_str()).unwrap_or("archive")
    } else {
        "archive"
    };
    let out_zip = free_name(parent, stem, "zip", Path::exists);

    let mut cmd = Command::new(TAR);
    cmd.current_dir(parent).args(["-a", "-cf", &out_zip.to_string_lossy()]);
    for p in paths {
        let name = p.file_name().ok_or("Invalid file name")?;
        cmd.arg(name);
    }
    let out = cmd.creation_flags(0x0800_0000).output().map_err(|e| format!("tar failed: {e}"))?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&out_zip);
        return Err(format!("Zip failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out_zip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zip_and_extract_round_trip() {
        let root = std::env::temp_dir().join(format!("kortex-arch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let src = root.join("hello.txt");
        std::fs::write(&src, b"kortex archive test").unwrap();

        let zip = compress_zip(&[src.clone()]).unwrap();
        assert!(zip.is_file());

        let extracted = extract(&zip).unwrap();
        assert_eq!(std::fs::read(extracted.join("hello.txt")).unwrap(), b"kortex archive test");
        assert_eq!(std::fs::read(&src).unwrap(), b"kortex archive test");

        let _ = std::fs::remove_dir_all(&root);
    }
}
