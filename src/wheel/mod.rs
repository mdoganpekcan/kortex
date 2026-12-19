//! Global radial drag wheel (Nashi-style): Shift = Convert, Ctrl = Tools, Alt = File Actions.

pub mod actions;
pub mod hook;
pub mod render;

use std::f32::consts::PI;
use std::path::Path;

use crate::tools::archive;
use crate::tools::convert::{self, Kind, To};

pub const INNER_R: f32 = 34.0;
pub const OUTER_R: f32 = 128.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WheelMode {
    Convert,
    Tools,
    FileActions,
}

impl WheelMode {
    pub fn title(self) -> &'static str {
        match self {
            WheelMode::Convert => "Convert",
            WheelMode::Tools => "Tools",
            WheelMode::FileActions => "Actions",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SliceAction {
    Convert(To),
    CompressZip,
    ExtractArchive,
    MergePdf,
    SplitPdf,
    ReadQr,
    StripMeta,
    EditImage,
    TrimVideo,
    CopyPath,
    OpenTerminal,
    OpenFolder,
    SendToShelf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slice {
    pub label: String,
    pub glyph: char,
    pub action: SliceAction,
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
    // 0 radians at 12 o'clock, increasing clockwise.
    let angle = dx.atan2(-dy).rem_euclid(2.0 * PI);
    let step = (2.0 * PI) / count as f32;
    let idx = (angle / step).floor() as usize;
    Some(idx.min(count - 1))
}

/// Builds the wheel slices for `mode` and the dragged `files`.
pub fn slices_for(mode: WheelMode, files: &[String]) -> Vec<Slice> {
    match mode {
        WheelMode::Convert => {
            if let Some((kind, same_kind)) = convert::together(files) {
                let mut out: Vec<Slice> = convert::offers(kind, &same_kind, convert::together(files).and_then(|(k, _)| crate::tools::documents::engine(k)))
                    .into_iter()
                    .take(8)
                    .map(|to| Slice {
                        label: to.label().to_string(),
                        glyph: '\u{E8AB}',
                        action: SliceAction::Convert(to),
                    })
                    .collect();
                if out.is_empty() {
                    out.push(Slice { label: "Zip".into(), glyph: '\u{E8DE}', action: SliceAction::CompressZip });
                }
                out
            } else {
                vec![Slice { label: "Zip".into(), glyph: '\u{E8DE}', action: SliceAction::CompressZip }]
            }
        }
        WheelMode::Tools => {
            let mut out = Vec::new();
            let first = files.first().map(Path::new);
            let kind = files.first().and_then(|f| convert::kind_of(f));

            if first.is_some_and(archive::is_archive) {
                out.push(Slice { label: "Unzip".into(), glyph: '\u{E8B7}', action: SliceAction::ExtractArchive });
            }
            out.push(Slice { label: "Zip".into(), glyph: '\u{E8DE}', action: SliceAction::CompressZip });

            if kind == Some(Kind::Pdf) {
                if files.len() > 1 {
                    out.push(Slice { label: "Merge PDF".into(), glyph: '\u{E8F4}', action: SliceAction::MergePdf });
                } else {
                    out.push(Slice { label: "Split PDF".into(), glyph: '\u{E8C6}', action: SliceAction::SplitPdf });
                }
            }
            if kind == Some(Kind::Picture) && files.len() == 1 {
                out.push(Slice { label: "Read QR".into(), glyph: '\u{ED14}', action: SliceAction::ReadQr });
                out.push(Slice { label: "Edit Image".into(), glyph: '\u{E70F}', action: SliceAction::EditImage });
            }
            if kind == Some(Kind::Video) && files.len() == 1 {
                out.push(Slice { label: "Trim Video".into(), glyph: '\u{E8C6}', action: SliceAction::TrimVideo });
            }
            if files.len() == 1 {
                out.push(Slice { label: "Strip Meta".into(), glyph: '\u{E72E}', action: SliceAction::StripMeta });
            }
            out.push(Slice { label: "To Shelf".into(), glyph: '\u{E7B8}', action: SliceAction::SendToShelf });
            out
        }
        WheelMode::FileActions => vec![
            Slice { label: "Copy Path".into(), glyph: '\u{E8C8}', action: SliceAction::CopyPath },
            Slice { label: "Terminal".into(), glyph: '\u{E756}', action: SliceAction::OpenTerminal },
            Slice { label: "To Shelf".into(), glyph: '\u{E7B8}', action: SliceAction::SendToShelf },
            Slice { label: "Show Folder".into(), glyph: '\u{E838}', action: SliceAction::OpenFolder },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_zone_and_outer_bounds_return_none() {
        assert_eq!(slice_at(0.0, 0.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(10.0, 10.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(200.0, 0.0, 4, INNER_R, OUTER_R), None);
        assert_eq!(slice_at(0.0, -60.0, 0, INNER_R, OUTER_R), None);
    }

    #[test]
    fn clockwise_quadrants_map_to_expected_slices() {
        // 4 slices: 0 = top-right (12..3), 1 = bottom-right (3..6), 2 = bottom-left (6..9), 3 = top-left (9..12)
        assert_eq!(slice_at(20.0, -60.0, 4, INNER_R, OUTER_R), Some(0));
        assert_eq!(slice_at(60.0, 20.0, 4, INNER_R, OUTER_R), Some(1));
        assert_eq!(slice_at(-20.0, 60.0, 4, INNER_R, OUTER_R), Some(2));
        assert_eq!(slice_at(-60.0, -20.0, 4, INNER_R, OUTER_R), Some(3));
    }

    #[test]
    fn slices_for_adapts_to_file_types() {
        let png = vec![r"C:\a\pic.png".to_string()];
        let conv = slices_for(WheelMode::Convert, &png);
        assert!(conv.iter().any(|s| s.action == SliceAction::Convert(To::Jpg)));
        assert!(conv.iter().any(|s| s.action == SliceAction::Convert(To::Webp)));

        let tools_png = slices_for(WheelMode::Tools, &png);
        assert!(tools_png.iter().any(|s| s.action == SliceAction::ReadQr));
        assert!(tools_png.iter().any(|s| s.action == SliceAction::StripMeta));

        let pdfs = vec![r"C:\a\1.pdf".to_string(), r"C:\a\2.pdf".to_string()];
        let tools_pdf = slices_for(WheelMode::Tools, &pdfs);
        assert!(tools_pdf.iter().any(|s| s.action == SliceAction::MergePdf));

        let zip = vec![r"C:\a\arc.zip".to_string()];
        let tools_zip = slices_for(WheelMode::Tools, &zip);
        assert!(tools_zip.iter().any(|s| s.action == SliceAction::ExtractArchive));
    }
}
