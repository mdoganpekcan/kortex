//! Global radial drag wheel (Nashi-style): Shift = Convert, Ctrl = Tools, Alt = File Actions.

pub mod actions;
pub mod hook;
pub mod render;

use std::f32::consts::PI;
use std::path::Path;

use crate::i18n::tr;
use crate::tools::archive;
use crate::tools::convert::{self, Kind, To};

pub const WIN_DIP: f32 = 320.0;
pub const INNER_R: f32 = 48.0;
pub const OUTER_R: f32 = 148.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WheelMode {
    Convert,
    Tools,
    FileActions,
}

impl WheelMode {
    pub fn title(self) -> &'static str {
        match self {
            WheelMode::Convert => tr("Convert"),
            WheelMode::Tools => tr("Tools"),
            WheelMode::FileActions => tr("Actions"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SliceAction {
    Convert(To),
    Compress,
    StripMeta,
    EditPhoto,
    AnnotateImage,
    AddBackground,
    CropImage,
    RedactImage,
    ReadQr,
    CreatePdf,
    CreateCollage,
    TrimVideo,
    MuteVideo,
    CropVideo,
    ChangeVideoSpeed,
    JoinVideos,
    VideoSnapshots,
    SplitVideo,
    RedactVideo,
    NormalizeAudio,
    TrimAudio,
    AudioChannels,
    BleepAudio,
    AudioVisualizer,
    MergePdf,
    SplitPdf,
    OrganizePdf,
    ExtractArchive,
    CompressZip,
    Share,
    SendToShelf,
    CopyTo,
    MoveTo,
    CopyPath,
    OpenTerminal,
    OpenFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slice {
    pub label: String,
    pub glyph: char,
    pub action: SliceAction,
}

/// Center angle (radians, 0 = right / +X, increasing clockwise in screen space)
/// for slice 0, matching Nashi's `WheelPresentation.StartAngle(count)`.
pub fn start_angle(count: usize) -> f32 {
    if count == 3 { -PI } else { -PI / 2.0 }
}

/// Maps pointer offset `(dx, dy)` from wheel center to a slice index,
/// returning `None` inside the inner dead-zone or outside `outer_r`.
pub fn slice_at(dx: f32, dy: f32, count: usize, inner_r: f32, outer_r: f32) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < inner_r || dist > outer_r {
        return None;
    }
    let step = (2.0 * PI) / count as f32;
    let first_edge = start_angle(count) - step * 0.5;
    let angle = dy.atan2(dx);
    let rel = (angle - first_edge).rem_euclid(2.0 * PI);
    let idx = (rel / step).floor() as usize;
    Some(idx.min(count - 1))
}

fn s(label: &str, glyph: char, action: SliceAction) -> Slice {
    Slice { label: label.into(), glyph, action }
}

fn ext_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn is_audio_ext(ext: &str) -> bool {
    matches!(ext, "mp3" | "m4a" | "wav" | "flac" | "ogg" | "opus" | "aiff" | "wma")
}

fn is_video_ext(ext: &str) -> bool {
    matches!(ext, "mp4" | "mov" | "mkv" | "webm" | "avi" | "wmv")
}

fn is_image_ext(ext: &str) -> bool {
    matches!(ext, "png" | "jpg" | "jpeg" | "webp" | "heic" | "tiff" | "tif" | "avif" | "bmp")
}

/// Builds the wheel slices for `mode` and the dragged `files`, following
/// Nashi's `FeatureCatalog.json` single-vs-multiple & extension rules.
pub fn slices_for(mode: WheelMode, files: &[String]) -> Vec<Slice> {
    match mode {
        WheelMode::Convert => {
            if let Some((kind, same_kind)) = convert::together(files) {
                let mut out: Vec<Slice> = convert::offers(
                    kind,
                    &same_kind,
                    convert::together(files).and_then(|(k, _)| crate::tools::documents::engine(k)),
                )
                .into_iter()
                .take(8)
                .map(|to| s(to.label(), '\u{E8AB}', SliceAction::Convert(to)))
                .collect();
                if out.is_empty() {
                    out.push(s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip));
                }
                out
            } else {
                vec![s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip)]
            }
        }
        WheelMode::Tools => {
            let multi = files.len() > 1;
            let first = files.first().map(Path::new);
            let ext = files.first().map(|f| ext_of(f)).unwrap_or_default();
            let kind = files.first().and_then(|f| convert::kind_of(f));

            if is_image_ext(&ext) || (kind == Some(Kind::Picture) && ext != "svg" && ext != "gif") {
                if multi {
                    return vec![
                        s(tr("Create PDF"), '\u{EA90}', SliceAction::CreatePdf),
                        s(tr("Collage"), '\u{E80A}', SliceAction::CreateCollage),
                        s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                        s(tr("Metadata"), '\u{E72E}', SliceAction::StripMeta),
                        s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip),
                    ];
                }
                return vec![
                    s(tr("Crop"), '\u{E7A8}', SliceAction::CropImage),
                    s(tr("Annotate"), '\u{E70F}', SliceAction::AnnotateImage),
                    s(tr("Edit Photo"), '\u{E790}', SliceAction::EditPhoto),
                    s(tr("Add BG"), '\u{E81E}', SliceAction::AddBackground),
                    s(tr("Redact"), '\u{E72E}', SliceAction::RedactImage),
                    s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                    s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                    s(tr("Read QR"), '\u{ED14}', SliceAction::ReadQr),
                ];
            }

            if ext == "svg" {
                if multi {
                    return vec![
                        s(tr("Create PDF"), '\u{EA90}', SliceAction::CreatePdf),
                        s(tr("Collage"), '\u{E80A}', SliceAction::CreateCollage),
                        s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip),
                    ];
                }
                return vec![
                    s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip),
                    s(tr("To Shelf"), '\u{E7B8}', SliceAction::SendToShelf),
                ];
            }

            if ext == "pdf" || kind == Some(Kind::Pdf) {
                if multi {
                    return vec![
                        s(tr("Merge PDF"), '\u{E8F4}', SliceAction::MergePdf),
                        s(tr("Split PDF"), '\u{E8C6}', SliceAction::SplitPdf),
                        s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                        s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                    ];
                }
                return vec![
                    s(tr("Split PDF"), '\u{E8C6}', SliceAction::SplitPdf),
                    s(tr("Organize"), '\u{E8FD}', SliceAction::OrganizePdf),
                    s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                    s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                ];
            }

            if is_video_ext(&ext) || kind == Some(Kind::Video) {
                if multi {
                    return vec![
                        s(tr("Join Videos"), '\u{E8F4}', SliceAction::JoinVideos),
                        s(tr("Mute Audio"), '\u{E74F}', SliceAction::MuteVideo),
                        s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                        s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                    ];
                }
                return vec![
                    s(tr("Trim"), '\u{E8C6}', SliceAction::TrimVideo),
                    s(tr("Mute Audio"), '\u{E74F}', SliceAction::MuteVideo),
                    s(tr("Speed"), '\u{EC4A}', SliceAction::ChangeVideoSpeed),
                    s(tr("Snapshots"), '\u{E722}', SliceAction::VideoSnapshots),
                    s(tr("Split"), '\u{E8B7}', SliceAction::SplitVideo),
                    s(tr("Crop Video"), '\u{E7A8}', SliceAction::CropVideo),
                    s(tr("Redact"), '\u{E72E}', SliceAction::RedactVideo),
                    s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                ];
            }

            if ext == "gif" {
                return vec![
                    s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                    s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip),
                    s(tr("To Shelf"), '\u{E7B8}', SliceAction::SendToShelf),
                ];
            }

            if is_audio_ext(&ext) || kind == Some(Kind::Sound) {
                if multi {
                    return vec![
                        s(tr("Normalize"), '\u{E995}', SliceAction::NormalizeAudio),
                        s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                        s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                    ];
                }
                return vec![
                    s(tr("Trim Audio"), '\u{E8C6}', SliceAction::TrimAudio),
                    s(tr("Normalize"), '\u{E995}', SliceAction::NormalizeAudio),
                    s(tr("Channels"), '\u{E7F6}', SliceAction::AudioChannels),
                    s(tr("Bleep"), '\u{E74F}', SliceAction::BleepAudio),
                    s(tr("Visualizer"), '\u{E9D2}', SliceAction::AudioVisualizer),
                    s(tr("Compress"), '\u{E740}', SliceAction::Compress),
                    s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta),
                ];
            }

            if first.is_some_and(archive::is_archive) || matches!(ext.as_str(), "zip" | "tar" | "gz" | "tgz" | "rar") {
                return vec![
                    s(tr("Extract"), '\u{E8B7}', SliceAction::ExtractArchive),
                    s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip),
                    s(tr("To Shelf"), '\u{E7B8}', SliceAction::SendToShelf),
                ];
            }

            let mut out = vec![s(tr("Zip"), '\u{E8DE}', SliceAction::CompressZip)];
            if !multi {
                out.push(s(tr("Metadata"), '\u{E946}', SliceAction::StripMeta));
            }
            out.push(s(tr("To Shelf"), '\u{E7B8}', SliceAction::SendToShelf));
            out
        }
        WheelMode::FileActions => vec![
            s(tr("Share"), '\u{E72D}', SliceAction::Share),
            s(tr("To Shelf"), '\u{E7B8}', SliceAction::SendToShelf),
            s(tr("Copy To"), '\u{E8C8}', SliceAction::CopyTo),
            s(tr("Move To"), '\u{E8DE}', SliceAction::MoveTo),
            s(tr("Copy Path"), '\u{E71B}', SliceAction::CopyPath),
            s(tr("Terminal"), '\u{E756}', SliceAction::OpenTerminal),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_zone_and_outer_bounds_return_none() {
        assert_eq!(slice_at(0.0, 0.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(20.0, 20.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(250.0, 0.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(0.0, -90.0, 0, INNER_R, OUTER_R), None);
    }

    #[test]
    fn nashi_start_angle_maps_top_to_slice_zero_for_four_slices() {
        // 4 slices with start_angle = -90deg: 0 = Top, 1 = Right, 2 = Bottom, 3 = Left.
        assert_eq!(slice_at(0.0, -100.0, 4, INNER_R, OUTER_R), Some(0));
        assert_eq!(slice_at(100.0, 0.0, 4, INNER_R, OUTER_R), Some(1));
        assert_eq!(slice_at(0.0, 100.0, 4, INNER_R, OUTER_R), Some(2));
        assert_eq!(slice_at(-100.0, 0.0, 4, INNER_R, OUTER_R), Some(3));
    }

    #[test]
    fn slices_for_adapts_to_single_and_multi_file_types() {
        let png = vec![r"C:\a\pic.png".to_string()];
        let conv = slices_for(WheelMode::Convert, &png);
        assert!(conv.iter().any(|s| s.action == SliceAction::Convert(To::Jpg)));
        assert!(conv.iter().any(|s| s.action == SliceAction::Convert(To::Webp)));

        let tools_png = slices_for(WheelMode::Tools, &png);
        assert!(tools_png.iter().any(|s| s.action == SliceAction::ReadQr));
        assert!(tools_png.iter().any(|s| s.action == SliceAction::AddBackground));
        assert!(!tools_png.iter().any(|s| s.action == SliceAction::CreateCollage));

        let multi_png = vec![r"C:\a\1.png".into(), r"C:\a\2.png".into()];
        let tools_multi_png = slices_for(WheelMode::Tools, &multi_png);
        assert!(tools_multi_png.iter().any(|s| s.action == SliceAction::CreateCollage));
        assert!(tools_multi_png.iter().any(|s| s.action == SliceAction::CreatePdf));

        let pdfs = vec![r"C:\a\1.pdf".to_string(), r"C:\a\2.pdf".to_string()];
        let tools_pdf = slices_for(WheelMode::Tools, &pdfs);
        assert!(tools_pdf.iter().any(|s| s.action == SliceAction::MergePdf));

        let single_pdf = vec![r"C:\a\1.pdf".to_string()];
        let tools_single_pdf = slices_for(WheelMode::Tools, &single_pdf);
        assert!(tools_single_pdf.iter().any(|s| s.action == SliceAction::OrganizePdf));

        let mp4 = vec![r"C:\a\clip.mp4".to_string()];
        let tools_mp4 = slices_for(WheelMode::Tools, &mp4);
        assert!(tools_mp4.iter().any(|s| s.action == SliceAction::MuteVideo));
        assert!(tools_mp4.iter().any(|s| s.action == SliceAction::ChangeVideoSpeed));

        let mp3 = vec![r"C:\a\song.mp3".to_string()];
        let tools_mp3 = slices_for(WheelMode::Tools, &mp3);
        assert!(tools_mp3.iter().any(|s| s.action == SliceAction::NormalizeAudio));
        assert!(tools_mp3.iter().any(|s| s.action == SliceAction::BleepAudio));

        let zip = vec![r"C:\a\arc.zip".to_string()];
        let tools_zip = slices_for(WheelMode::Tools, &zip);
        assert!(tools_zip.iter().any(|s| s.action == SliceAction::ExtractArchive));
    }
}
