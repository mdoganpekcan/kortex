//! Metadata stripping via ExifTool without modifying the original file.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::convert::free_name;
use super::toolchain::{ToolKind, find};

/// Writes a metadata-free sibling copy of `path` using ExifTool.
pub fn strip_metadata(path: &Path) -> Result<PathBuf, String> {
    let exiftool = find(ToolKind::ExifTool).ok_or("ExifTool is not installed (install from Tools or Settings)")?;
    if !path.is_file() {
        return Err("Source file not found".into());
    }
    let parent = path.parent().ok_or("No parent directory")?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("bin");
    let clean_stem = format!("{stem}_clean");
    let out_path = free_name(parent, &clean_stem, ext, Path::exists);

    let out = Command::new(exiftool)
        .args(["-all=", "-o", &out_path.to_string_lossy(), &path.to_string_lossy()])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("ExifTool failed: {e}"))?;
    if !out.status.success() || !out_path.is_file() {
        return Err(format!("ExifTool error: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(out_path)
}
