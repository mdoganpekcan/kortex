//! Nashi-parity FFmpeg media tools (video & audio) running off-thread with `CREATE_NO_WINDOW`.

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::convert::{self, Kind};
use super::toolchain::{ToolKind, find};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn ffmpeg() -> Result<PathBuf, String> {
    find(ToolKind::Ffmpeg).ok_or_else(|| "FFmpeg is required (install from Tools tab)".to_string())
}

fn run_ffmpeg(args: &[String]) -> Result<(), String> {
    let bin = ffmpeg()?;
    let out = Command::new(bin)
        .creation_flags(CREATE_NO_WINDOW)
        .args(args)
        .output()
        .map_err(|e| format!("Failed to run FFmpeg: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail = err.lines().last().unwrap_or("FFmpeg error");
        Err(format!("FFmpeg failed: {tail}"))
    }
}

fn out_path(input: &Path, suffix: &str, ext_override: Option<&str>) -> Result<PathBuf, String> {
    let dir = input.parent().ok_or_else(|| "No parent folder".to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("output");
    let ext = ext_override
        .or_else(|| input.extension().and_then(|e| e.to_str()))
        .unwrap_or("mp4");
    Ok(convert::free_name(dir, &format!("{stem}{suffix}"), ext, Path::exists))
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

pub fn mute_video(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_muted", None)?;
    run_ffmpeg(&["-y".into(), "-i".into(), s(input), "-c".into(), "copy".into(), "-an".into(), s(&out)])?;
    Ok(out)
}

pub fn change_video_speed(input: &Path, factor: f32) -> Result<PathBuf, String> {
    let factor = factor.clamp(0.25, 4.0);
    let pts = 1.0 / factor;
    let out = out_path(input, &format!("_{factor}x"), None)?;
    let vf = format!("setpts={pts:.4}*PTS");
    let af = format!("atempo={factor:.4}");
    let args = [
        "-y".into(),
        "-i".into(),
        s(input),
        "-vf".into(),
        vf,
        "-af".into(),
        af,
        s(&out),
    ];
    if run_ffmpeg(&args).is_err() {
        // Video might not have an audio stream; retry video-only.
        run_ffmpeg(&["-y".into(), "-i".into(), s(input), "-vf".into(), format!("setpts={pts:.4}*PTS"), "-an".into(), s(&out)])?;
    }
    Ok(out)
}

pub fn join_videos(inputs: &[PathBuf]) -> Result<PathBuf, String> {
    if inputs.len() < 2 {
        return Err("Select at least 2 videos to join".into());
    }
    let dir = inputs[0].parent().ok_or_else(|| "No parent folder".to_string())?;
    let ext = inputs[0].extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let out = convert::free_name(dir, "joined", ext, Path::exists);
    let list_path = std::env::temp_dir().join(format!("kortex_concat_{}.txt", std::process::id()));
    let mut list_body = String::new();
    for p in inputs {
        let escaped = p.to_string_lossy().replace('\'', "'\\''");
        list_body.push_str(&format!("file '{escaped}'\n"));
    }
    std::fs::write(&list_path, list_body).map_err(|e| format!("Could not write concat list: {e}"))?;
    let res = run_ffmpeg(&[
        "-y".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        s(&list_path),
        "-c".into(),
        "copy".into(),
        s(&out),
    ]);
    let _ = std::fs::remove_file(&list_path);
    res?;
    Ok(out)
}

fn free_dir(parent: &Path, stem: &str) -> PathBuf {
    let first = parent.join(stem);
    if !first.exists() {
        return first;
    }
    for n in 2..=999 {
        let cand = parent.join(format!("{stem} ({n})"));
        if !cand.exists() {
            return cand;
        }
    }
    parent.join(format!("{stem}_{}", std::process::id()))
}

pub fn video_snapshots(input: &Path) -> Result<PathBuf, String> {
    let dir = input.parent().ok_or_else(|| "No parent folder".to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    let out_dir = free_dir(dir, &format!("{stem}_snapshots"));
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("Could not create folder: {e}"))?;
    let pattern = out_dir.join("frame_%03d.png");
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-vf".into(),
        "fps=1/5".into(),
        "-frames:v".into(),
        "8".into(),
        s(&pattern),
    ])?;
    Ok(out_dir)
}

pub fn split_video(input: &Path) -> Result<PathBuf, String> {
    let dir = input.parent().ok_or_else(|| "No parent folder".to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
    let ext = input.extension().and_then(|e| e.to_str()).unwrap_or("mp4");
    let out_dir = free_dir(dir, &format!("{stem}_parts"));
    std::fs::create_dir_all(&out_dir).map_err(|e| format!("Could not create folder: {e}"))?;
    let pattern = out_dir.join(format!("{stem}_%03d.{ext}"));
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-c".into(),
        "copy".into(),
        "-map".into(),
        "0".into(),
        "-segment_time".into(),
        "30".into(),
        "-f".into(),
        "segment".into(),
        "-reset_timestamps".into(),
        "1".into(),
        s(&pattern),
    ])?;
    Ok(out_dir)
}

pub fn crop_video(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_square", None)?;
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-vf".into(),
        "crop=min(iw\\,ih):min(iw\\,ih)".into(),
        "-c:a".into(),
        "copy".into(),
        s(&out),
    ])?;
    Ok(out)
}

pub fn redact_video(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_redacted", None)?;
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-vf".into(),
        "split[a][b];[b]crop=iw*0.5:ih*0.2:iw*0.25:ih*0.7,boxblur=18:2[blur];[a][blur]overlay=W*0.25:H*0.7".into(),
        "-c:a".into(),
        "copy".into(),
        s(&out),
    ])?;
    Ok(out)
}

pub fn normalize_audio(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_normalized", None)?;
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-af".into(),
        "loudnorm=I=-16:TP=-1.5:LRA=11".into(),
        s(&out),
    ])?;
    Ok(out)
}

pub fn audio_channels(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_mono", None)?;
    run_ffmpeg(&["-y".into(), "-i".into(), s(input), "-ac".into(), "1".into(), s(&out)])?;
    Ok(out)
}

pub fn bleep_audio(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_bleeped", None)?;
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-af".into(),
        "volume=enable='between(t,1,2)':volume=0".into(),
        s(&out),
    ])?;
    Ok(out)
}

pub fn audio_to_video(input: &Path) -> Result<PathBuf, String> {
    let out = out_path(input, "_waveform", Some("mp4"))?;
    run_ffmpeg(&[
        "-y".into(),
        "-i".into(),
        s(input),
        "-filter_complex".into(),
        "[0:a]showwaves=s=1280x720:mode=cline:colors=0xEAB308[v]".into(),
        "-map".into(),
        "[v]".into(),
        "-map".into(),
        "0:a".into(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-c:a".into(),
        "aac".into(),
        "-shortest".into(),
        s(&out),
    ])?;
    Ok(out)
}

pub fn compress_media(input: &Path) -> Result<PathBuf, String> {
    let kind = convert::kind_of(&input.to_string_lossy());
    let out = out_path(input, "_compressed", None)?;
    match kind {
        Some(Kind::Video) => run_ffmpeg(&[
            "-y".into(),
            "-i".into(),
            s(input),
            "-c:v".into(),
            "libx264".into(),
            "-crf".into(),
            "28".into(),
            "-preset".into(),
            "faster".into(),
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            "128k".into(),
            s(&out),
        ])?,
        _ => run_ffmpeg(&["-y".into(), "-i".into(), s(input), "-b:a".into(), "128k".into(), s(&out)])?,
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn out_path_preserves_folder_and_appends_suffix() {
        let p = Path::new(r"C:\tmp\demo_nonexistent_kortex.mp4");
        let out = out_path(p, "_muted", None).unwrap();
        assert_eq!(out, PathBuf::from(r"C:\tmp\demo_nonexistent_kortex_muted.mp4"));

        let wav = out_path(p, "_waveform", Some("mp4")).unwrap();
        assert_eq!(wav, PathBuf::from(r"C:\tmp\demo_nonexistent_kortex_waveform.mp4"));
    }

    #[test]
    fn free_dir_avoids_existing_folders() {
        let root = std::env::temp_dir().join(format!("kortex-freedir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("snaps")).unwrap();
        assert_eq!(free_dir(&root, "snaps"), root.join("snaps (2)"));
        let _ = std::fs::remove_dir_all(&root);
    }
}
