//! Pictures as the pages of a PDF, written by hand, plus PDF merge, split, and rotate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use lopdf::{Document, Object, ObjectId};

/// A JPEG and its size in pixels.
pub struct Page {
    pub jpeg: Vec<u8>,
    pub size: (u32, u32),
}

/// An A4 sheet's long side in points: pages print at a usual size.
const LONG_SIDE: f32 = 842.0;

/// A page's size in points, in the shape of its picture.
fn page_size((w, h): (u32, u32)) -> (f32, f32) {
    let k = LONG_SIDE / w.max(h).max(1) as f32;
    (w.max(1) as f32 * k, h.max(1) as f32 * k)
}

/// The whole file. Objects: 1 the catalogue, 2 the list of pages, then for
/// each page itself, what is drawn on it, and its picture.
pub fn write(pages: &[Page]) -> Vec<u8> {
    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut starts = Vec::new();
    let mut object = |out: &mut Vec<u8>, body: &[&[u8]]| {
        starts.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", starts.len()).as_bytes());
        body.iter().for_each(|b| out.extend_from_slice(b));
        out.extend_from_slice(b"\nendobj\n");
    };
    object(&mut out, &[b"<< /Type /Catalog /Pages 2 0 R >>"]);
    let kids: Vec<String> = (0..pages.len()).map(|i| format!("{} 0 R", 3 + i * 3)).collect();
    object(&mut out, &[format!("<< /Type /Pages /Count {} /Kids [{}] >>", pages.len(), kids.join(" ")).as_bytes()]);
    for (i, p) in pages.iter().enumerate() {
        let (w, h) = page_size(p.size);
        let (drawn, picture) = (4 + i * 3, 5 + i * 3);
        let page = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w:.2} {h:.2}] /Contents {drawn} 0 R /Resources << /XObject << /P {picture} 0 R >> >> >>"
        );
        object(&mut out, &[page.as_bytes()]);
        let draw = format!("q {w:.2} 0 0 {h:.2} 0 0 cm /P Do Q");
        object(&mut out, &[format!("<< /Length {} >>\nstream\n{draw}\nendstream", draw.len()).as_bytes()]);
        let head = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            p.size.0,
            p.size.1,
            p.jpeg.len()
        );
        object(&mut out, &[head.as_bytes(), &p.jpeg, b"\nendstream"]);
    }
    let table = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", starts.len() + 1).as_bytes());
    for s in &starts {
        out.extend_from_slice(format!("{s:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n", starts.len() + 1).as_bytes());
    out
}

/// Merges multiple PDF files in order into `output` without modifying originals.
pub fn merge(inputs: &[PathBuf], output: &Path) -> Result<(), String> {
    if inputs.is_empty() {
        return Err("No PDF files provided".into());
    }
    let mut max_id = 1u32;
    let mut documents_pages: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut merged = Document::with_version("1.5");

    for path in inputs {
        let mut doc = Document::load(path).map_err(|e| format!("Failed to load {}: {e}", path.display()))?;
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;
        for (_, object_id) in doc.get_pages() {
            if let Ok(obj) = doc.get_object(object_id) {
                documents_pages.insert(object_id, obj.clone());
            }
        }
        documents_objects.extend(doc.objects);
    }

    let mut catalog_object: Option<(ObjectId, Object)> = None;
    let mut pages_object: Option<(ObjectId, Object)> = None;

    for (object_id, object) in documents_objects {
        match object.type_name().unwrap_or("") {
            "Catalog" => {
                if catalog_object.is_none() {
                    catalog_object = Some((object_id, object));
                }
            }
            "Pages" => {
                if let Ok(dictionary) = object.as_dict() {
                    let mut dictionary = dictionary.clone();
                    if let Some((_, ref existing)) = pages_object {
                        if let Ok(old_dict) = existing.as_dict() {
                            dictionary.extend(old_dict);
                        }
                    }
                    pages_object = Some((
                        if let Some((id, _)) = pages_object { id } else { object_id },
                        Object::Dictionary(dictionary),
                    ));
                }
            }
            "Page" | "Outlines" | "Outline" => {}
            _ => {
                merged.objects.insert(object_id, object);
            }
        }
    }

    let (pages_id, pages_obj) = pages_object.ok_or("Missing Pages root")?;
    let (catalog_id, catalog_obj) = catalog_object.ok_or("Missing Catalog root")?;

    for (object_id, object) in documents_pages.iter() {
        if let Ok(dict) = object.as_dict() {
            let mut dict = dict.clone();
            dict.set("Parent", pages_id);
            merged.objects.insert(*object_id, Object::Dictionary(dict));
        }
    }

    if let Ok(dict) = pages_obj.as_dict() {
        let mut dict = dict.clone();
        dict.set("Count", documents_pages.len() as u32);
        dict.set(
            "Kids",
            documents_pages.keys().map(|id| Object::Reference(*id)).collect::<Vec<_>>(),
        );
        merged.objects.insert(pages_id, Object::Dictionary(dict));
    }

    if let Ok(dict) = catalog_obj.as_dict() {
        let mut dict = dict.clone();
        dict.set("Pages", pages_id);
        dict.remove(b"Outlines");
        merged.objects.insert(catalog_id, Object::Dictionary(dict));
    }

    merged.trailer.set("Root", catalog_id);
    merged.max_id = merged.objects.keys().map(|(id, _)| *id).max().unwrap_or(0);
    merged.renumber_objects();
    merged.compress();
    merged.save(output).map_err(|e| format!("Failed to save merged PDF: {e}"))?;
    Ok(())
}

/// Splits each page of `input` into a separate PDF inside `out_dir`.
pub fn split_pages(input: &Path, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    let doc = Document::load(input).map_err(|e| format!("Failed to load PDF: {e}"))?;
    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err("PDF has no pages".into());
    }
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("page");
    let total = pages.len() as u32;
    let mut created = Vec::with_capacity(pages.len());

    for (idx, (&page_num, _)) in pages.iter().enumerate() {
        let mut part = doc.clone();
        let to_delete: Vec<u32> = (1..=total).filter(|&p| p != page_num).collect();
        part.delete_pages(&to_delete);
        part.prune_objects();
        let out_path = out_dir.join(format!("{stem}_p{:03}.pdf", idx + 1));
        part.save(&out_path).map_err(|e| format!("Failed to save page {}: {e}", idx + 1))?;
        created.push(out_path);
    }
    Ok(created)
}

/// Rotates all pages of `input` by `degrees` (e.g. 90, 180, 270) into `output`.
pub fn rotate_pages(input: &Path, output: &Path, degrees: i64) -> Result<(), String> {
    let mut doc = Document::load(input).map_err(|e| format!("Failed to load PDF: {e}"))?;
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    if page_ids.is_empty() {
        return Err("PDF has no pages".into());
    }
    for id in page_ids {
        if let Ok(dict) = doc.get_object_mut(id).and_then(|o| o.as_dict_mut()) {
            let cur = dict.get(b"Rotate").and_then(|o| o.as_i64()).unwrap_or(0);
            let next = (cur + degrees).rem_euclid(360);
            dict.set("Rotate", Object::Integer(next));
        }
    }
    doc.save(output).map_err(|e| format!("Failed to save rotated PDF: {e}"))?;
    Ok(())
}

/// Reorders, duplicates, deletes, and rotates pages according to `plan`
/// (`(1-based original page number, extra rotation degrees)`), saving to `output`.
pub fn organize_pages(input: &Path, plan: &[(u32, i64)], output: &Path) -> Result<(), String> {
    if plan.is_empty() {
        return Err("Keep at least 1 page".into());
    }
    let mut doc = Document::load(input).map_err(|e| format!("Failed to load PDF: {e}"))?;
    let pages_map = doc.get_pages();
    let mut kids: Vec<Object> = Vec::with_capacity(plan.len());
    let mut seen = std::collections::HashSet::new();

    for &(page_num, rot) in plan {
        let orig_id = *pages_map.get(&page_num).ok_or_else(|| format!("Missing page {page_num}"))?;
        let target_id = if seen.insert(orig_id) {
            orig_id
        } else {
            let obj = doc.get_object(orig_id).map_err(|e| e.to_string())?.clone();
            doc.add_object(obj)
        };
        if rot != 0
            && let Ok(dict) = doc.get_object_mut(target_id).and_then(|o| o.as_dict_mut())
        {
            let cur = dict.get(b"Rotate").and_then(|o| o.as_i64()).unwrap_or(0);
            dict.set("Rotate", Object::Integer((cur + rot).rem_euclid(360)));
        }
        kids.push(Object::Reference(target_id));
    }

    let pages_root_id = doc
        .catalog()
        .and_then(|c| c.get(b"Pages"))
        .and_then(|o| o.as_reference())
        .map_err(|e| format!("Missing Pages root: {e}"))?;
    if let Ok(root_dict) = doc.get_object_mut(pages_root_id).and_then(|o| o.as_dict_mut()) {
        root_dict.set("Kids", Object::Array(kids));
        root_dict.set("Count", Object::Integer(plan.len() as i64));
    }
    doc.prune_objects();
    doc.save(output).map_err(|e| format!("Failed to save organized PDF: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(hay: &[u8], needle: &[u8]) -> usize {
        hay.windows(needle.len()).position(|w| w == needle).expect("found")
    }

    #[test]
    fn pages_have_their_pictures_shape_at_a_printable_size() {
        assert_eq!(page_size((4000, 2000)), (842.0, 421.0));
        assert_eq!(page_size((100, 200)), (421.0, 842.0));
    }

    #[test]
    fn the_table_points_at_every_object() {
        let page = |n: u8| Page { jpeg: vec![0xFF, 0xD8, n, 0xFF, 0xD9], size: (40, 20) };
        let pdf = write(&[page(1), page(2)]);
        assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
        let table = find(&pdf, b"xref\n0 9\n");
        assert_eq!(&pdf[find(&pdf, b"startxref\n") + 10..][..table.to_string().len()], table.to_string().as_bytes());
        // Skips the heading and the free entry; each entry has 20 bytes.
        let entries = &pdf[table + 9 + 20..];
        for i in 0..8 {
            let at: usize = std::str::from_utf8(&entries[i * 20..i * 20 + 10]).unwrap().parse().unwrap();
            assert!(pdf[at..].starts_with(format!("{} 0 obj", i + 1).as_bytes()), "object {}", i + 1);
        }
    }

    #[test]
    fn merge_split_and_rotate_pdf_preserve_originals() {
        let root = std::env::temp_dir().join(format!("kortex-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let page = |n: u8| Page { jpeg: vec![0xFF, 0xD8, n, 0xFF, 0xD9], size: (40, 20) };
        let a = root.join("a.pdf");
        let b = root.join("b.pdf");
        let a_bytes = write(&[page(1)]);
        let b_bytes = write(&[page(2), page(3)]);
        std::fs::write(&a, &a_bytes).unwrap();
        std::fs::write(&b, &b_bytes).unwrap();

        let merged = root.join("merged.pdf");
        merge(&[a.clone(), b.clone()], &merged).unwrap();
        let m_doc = Document::load(&merged).unwrap();
        assert_eq!(m_doc.get_pages().len(), 3);

        let split_dir = root.join("split");
        let parts = split_pages(&merged, &split_dir).unwrap();
        assert_eq!(parts.len(), 3);

        let rotated = root.join("rotated.pdf");
        rotate_pages(&a, &rotated, 90).unwrap();
        let r_doc = Document::load(&rotated).unwrap();
        let first_id = *r_doc.get_pages().values().next().unwrap();
        let rot = r_doc.get_object(first_id).unwrap().as_dict().unwrap().get(b"Rotate").unwrap().as_i64().unwrap();
        assert_eq!(rot, 90);

        assert_eq!(std::fs::read(&a).unwrap(), a_bytes);
        assert_eq!(std::fs::read(&b).unwrap(), b_bytes);

        let organized = root.join("organized.pdf");
        organize_pages(&merged, &[(3, 90), (1, 0), (1, 180)], &organized).unwrap();
        let o_doc = Document::load(&organized).unwrap();
        assert_eq!(o_doc.get_pages().len(), 3);

        let _ = std::fs::remove_dir_all(&root);
    }
}
