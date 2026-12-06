//! Native publication extraction, bounded evidence selection and text-only PDF conversion.

use crate::config::Settings;
use base64::{Engine, engine::general_purpose::STANDARD};
use hayro::{PixmapSettings, RenderCache, RenderSettings, hayro_syntax::Pdf};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

// Keep prompt evidence separate from extracted pages used for conversion and visual fallback.
pub struct Evidence {
    // Named text sources that the model can cite in its metadata response.
    pub sources: BTreeMap<String, String>,
    // Extracted text before prompt-budget truncation.
    pub pages: Vec<String>,
    // Named image data URLs available for multimodal inference.
    pub images: Vec<(String, String)>,
}

// Text-only conversion; refuse unsupported characters rather than silently
// replacing them. The complete original is always preserved separately.
pub fn write_text_pdf(pages: &[String], output: &mut fs::File) -> Result<(), String> {
    use lopdf::{
        Document, Object, Stream,
        content::{Content, Operation},
        dictionary,
    };
    let mut doc = Document::with_version("1.5");
    let root = doc.new_object_id();
    let font=doc.add_object(dictionary!{"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica","Encoding"=>"WinAnsiEncoding"});
    // Wrap text to fit the simple fixed-width PDF layout without dropping content.
    let mut lines = Vec::new();
    for page in pages {
        for line in page.lines() {
            if !line.is_ascii() {
                return Err("Text-only PDF conversion cannot preserve non-ASCII characters; source retained".into());
            }
            let chars: Vec<_> = line.chars().collect();
            for chunk in chars.chunks(90) {
                lines.push(chunk.iter().collect::<String>());
            }
            if chars.is_empty() {
                lines.push(String::new());
            }
        }
        lines.push(String::new());
    }
    if !lines.iter().any(|s| !s.trim().is_empty()) {
        return Err("No convertible text".into());
    }
    // Create one PDF page per group of lines and assemble the page tree.
    let mut kids = Vec::new();
    for chunk in lines.chunks(52) {
        let mut ops = vec![
            Operation::new("BT", vec![]),
            Operation::new("Tf", vec![Object::Name(b"F1".to_vec()), 10.into()]),
            Operation::new("Td", vec![40.into(), 800.into()]),
            Operation::new("TL", vec![14.into()]),
        ];
        for line in chunk {
            ops.push(Operation::new(
                "Tj",
                vec![Object::string_literal(line.as_str())],
            ));
            ops.push(Operation::new("T*", vec![]));
        }
        ops.push(Operation::new("ET", vec![]));
        let stream = doc.add_object(Stream::new(
            dictionary! {},
            Content { operations: ops }.encode().map_err(err)?,
        ));
        let page=doc.add_object(dictionary!{"Type"=>"Page","Parent"=>root,"Contents"=>stream,"MediaBox"=>vec![0.into(),0.into(),595.into(),842.into()],"Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}}});
        kids.push(Object::Reference(page));
    }
    doc.objects.insert(
        root,
        dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}.into(),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>root});
    doc.trailer.set("Root", catalog);
    doc.compress();
    doc.save_to(output).map_err(err)
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn html(bytes: &[u8]) -> Result<String, String> {
    html2text::from_read(bytes, 100).map_err(err)
}
// Bound individual EPUB entry sizes to limit memory use when decompressing archives.
fn read_zip(z: &mut zip::ZipArchive<fs::File>, name: &str) -> Result<Vec<u8>, String> {
    let f = z.by_name(name).map_err(err)?;
    if f.size() > 32 * 1024 * 1024 {
        return Err("EPUB entry exceeds 32 MiB".into());
    }
    let mut bytes = Vec::new();
    f.take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    Ok(bytes)
}

// EPUB extraction returns reading-order text, package metadata and image evidence.
type EpubContents = (Vec<String>, String, Vec<(String, String)>);

// Locate the OPF package through the EPUB container, then inspect its manifest and spine.
fn epub(path: &Path, limit: usize) -> Result<EpubContents, String> {
    let mut z = zip::ZipArchive::new(fs::File::open(path).map_err(err)?).map_err(err)?;
    let container =
        String::from_utf8_lossy(&read_zip(&mut z, "META-INF/container.xml")?).into_owned();
    let doc = roxmltree::Document::parse(&container).map_err(err)?;
    let package = doc
        .descendants()
        .find(|n| n.has_tag_name("rootfile"))
        .and_then(|n| n.attribute("full-path"))
        .ok_or("EPUB package missing")?;
    let xml = String::from_utf8_lossy(&read_zip(&mut z, package)?).into_owned();
    let doc = roxmltree::Document::parse(&xml).map_err(err)?;
    let base = Path::new(package).parent().unwrap_or(Path::new(""));
    let mut native = String::new();
    // Index manifest entries by ID while collecting native bibliographic metadata.
    let mut items = BTreeMap::new();
    for n in doc.descendants().filter(|n| n.is_element()) {
        let name = n.tag_name().name();
        let text = n.text().unwrap_or("").trim();
        let label = match name {
            "title" => "Title",
            "creator" => "Author",
            "date" => "Publication date",
            "identifier" if crate::metadata::isbn(text).is_some() => "ISBN (EPUB)",
            "publisher" => "Publisher",
            "language" => "Language",
            _ => "",
        };
        if !label.is_empty() && !text.is_empty() {
            native.push_str(&format!("{label}: {text}\n"));
        }
        if name == "item"
            && let (Some(id), Some(href)) = (n.attribute("id"), n.attribute("href"))
        {
            items.insert(id, (href, n.attribute("media-type").unwrap_or("")));
        }
    }
    let mut pages = Vec::new();
    // Follow spine order rather than ZIP entry order when extracting publication text.
    for n in doc
        .descendants()
        .filter(|n| n.has_tag_name("itemref"))
        .take(limit)
    {
        if let Some((href, kind)) = n.attribute("idref").and_then(|id| items.get(id))
            && kind.contains("html")
        {
            let entry = base.join(href.split('#').next().unwrap_or(href));
            pages.push(html(&read_zip(&mut z, &entry.to_string_lossy())?)?);
        }
    }
    let mut images = Vec::new();
    // Collect bounded JPEG and PNG resources for optional visual identification.
    for (href, kind) in items
        .values()
        .filter(|(_, kind)| matches!(*kind, "image/png" | "image/jpeg"))
        .take(limit)
    {
        let entry = base.join(href);
        if let Ok(bytes) = read_zip(&mut z, &entry.to_string_lossy()) {
            images.push((
                format!("IMAGE_EPUB{}", images.len() + 1),
                format!("data:{kind};base64,{}", STANDARD.encode(bytes)),
            ));
        }
    }
    Ok((pages, native, images))
}

// Isolate individual PDF text parser failures and retain usable front matter.
fn pdf_pages(path: &Path, limit: usize) -> Result<(Vec<String>, String), String> {
    let mut doc = lopdf::Document::load(path).map_err(err)?;
    if doc.is_encrypted() {
        doc.decrypt("").map_err(err)?;
    }
    // Read the PDF Info dictionary before relying on potentially fragmented page text.
    let mut native = String::new();
    if let Ok(info) = doc.get_dict_in_dict(&doc.trailer, b"Info") {
        for (key, label) in [
            (b"Title".as_slice(), "Title"),
            (b"Author".as_slice(), "Author"),
        ] {
            if let Ok(value) = info
                .get_deref(key, &doc)
                .and_then(lopdf::decode_text_string)
            {
                let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                if !value.is_empty() {
                    native.push_str(&format!("{label}: {value}\n"));
                }
            }
        }
    }
    let mut pages = Vec::new();
    for number in doc.get_pages().keys().copied().take(limit) {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut text = String::new();
            pdf_extract::output_doc_page(
                &doc,
                &mut pdf_extract::PlainTextOutput::new(&mut text),
                number,
            )
            .map(|_| text)
        }));
        match result {
            Ok(Ok(text)) => pages.push(text),
            _ => {
                crate::progress(format_args!(
                    "  PDF text extraction failed on page {number}; continuing with other evidence."
                ));
                // Retain the page position so later text citations still refer to the correct page.
                pages.push(String::new());
            }
        }
    }
    if pages.is_empty() {
        return Err("PDF has no readable pages".into());
    }
    Ok((pages, native))
}

// Dispatch native format readers and construct a bounded, citeable evidence packet.
pub fn extract(path: &Path, c: &Settings) -> Result<Evidence, String> {
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let limit = c["MULTIMODAL_SCAN_PAGES"].as_u64().unwrap() as usize;
    let mut native = String::new();
    let mut images = Vec::new();
    let pages = match ext.as_str() {
        "pdf" => {
            let (p, n) = pdf_pages(path, limit)?;
            native = n;
            p
        }
        "epub" => {
            let (p, n, i) = epub(path, limit)?;
            native = n;
            images = i;
            p
        }
        "mobi" => {
            let book = mobi::Mobi::from_path(path).map_err(err)?;
            native = format!("Title: {}\n", book.title());
            for (k, v) in [
                ("Author", book.author()),
                ("ISBN (MOBI)", book.isbn()),
                ("Publication date", book.publish_date()),
            ] {
                if let Some(v) = v {
                    native.push_str(&format!("{k}: {v}\n"));
                }
            }
            vec![html(book.content_as_string().map_err(err)?.as_bytes())?]
        }
        "chm" => {
            let mut book = libchm::ChmFile::open(path).map_err(err)?;
            let entries = book
                .entries(libchm::EntrySel::NORMAL | libchm::EntrySel::FILES)
                .map_err(err)?;
            let mut pages = Vec::new();
            for entry in entries {
                let p = entry.path.to_lowercase();
                if entry.length <= 32 * 1024 * 1024 && (p.ends_with(".html") || p.ends_with(".htm"))
                {
                    pages.push(html(&book.read(&entry).map_err(err)?)?);
                }
            }
            pages
        }
        _ => return Err("unsupported ebook format".into()),
    };
    if !c["ENABLE_MULTIMODAL"].as_bool().unwrap() {
        images.clear();
    }
    let mut sources = BTreeMap::new();
    let budget = c["LLM_CONTEXT_CHARS"].as_u64().unwrap() as usize;
    // Reserve part of the character budget for native metadata before adding page text.
    let mut remaining = budget;
    if !native.is_empty() {
        let n: String = native.chars().take(budget / 5).collect();
        remaining = remaining.saturating_sub(n.chars().count());
        let id = if ext == "pdf" {
            "PDF_METADATA"
        } else {
            "EPUB_METADATA"
        };
        sources.insert(id.into(), n);
    }
    // Track ordinary front-matter lines separately from bibliographic clue lines.
    let mut front_lines = c["LLM_HEAD_LINES"].as_u64().unwrap() as usize;
    let mut clue_lines = c["LLM_METADATA_LINES"].as_u64().unwrap() as usize;
    let mut total_lines = c["EXTRACT_SENT_TO_LLM_LENGTH"].as_u64().unwrap() as usize;
    for (i, page) in pages.iter().take(limit).enumerate() {
        let mut selected = Vec::new();
        for line in page.lines() {
            if total_lines == 0 {
                break;
            }
            total_lines -= 1;
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let low = line.to_lowercase();
            let clue = [
                "isbn",
                "copyright",
                "published",
                "edition",
                "volume",
                "author",
                "edited by",
                "©",
            ]
            .iter()
            .any(|s| low.contains(s));
            if clue && clue_lines > 0 {
                selected.push(line);
                clue_lines -= 1;
            } else if front_lines > 0 {
                selected.push(line);
                front_lines -= 1;
            }
        }
        // Cap each page allocation so one large page cannot consume the entire evidence budget.
        let allocation = remaining.min((budget / 2).max(1));
        let text: String = selected.join("\n").chars().take(allocation).collect();
        remaining = remaining.saturating_sub(text.chars().count());
        if !text.is_empty() {
            sources.insert(format!("TEXT_P{}", i + 1), text);
        }
    }
    // Include the original filename as secondary evidence, not authoritative metadata.
    sources.insert(
        "SOURCE_FILENAME".into(),
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    );
    Ok(Evidence {
        sources,
        pages,
        images,
    })
}

// Render a limited number of nonblank PDF pages into PNG data URLs for vision inference.
pub fn render_pdf(path: &Path, c: &Settings) -> Result<Vec<(String, String)>, String> {
    let pdf =
        Pdf::new(fs::read(path).map_err(err)?).map_err(|e| format!("PDF rendering: {e:?}"))?;
    let cache = RenderCache::new();
    let scale = (c["MULTIMODAL_IMAGE_DPI"].as_u64().unwrap() as f32 / 72.0).min(4.0);
    let mut result = Vec::new();
    for (i, page) in pdf
        .pages()
        .iter()
        .take(c["MULTIMODAL_SCAN_PAGES"].as_u64().unwrap() as usize)
        .enumerate()
    {
        // Reject invalid or oversized render dimensions before allocating a pixmap.
        let (w, h) = page.render_dimensions();
        if !w.is_finite()
            || !h.is_finite()
            || w * scale > 4096.0
            || h * scale > 4096.0
            || w * scale < 1.0
            || h * scale < 1.0
        {
            continue;
        }
        let pix = hayro::render(
            page,
            &cache,
            &Default::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: hayro::vello_cpu::color::palette::css::WHITE,
            },
        );
        let bytes = pix.data_as_u8_slice();
        // Estimate visible content from RGB values to skip nearly blank pages.
        let nonwhite = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[..3].iter().any(|v| *v < 245))
            .count() as f64
            / (bytes.len() / 4).max(1) as f64;
        if nonwhite < c["MULTIMODAL_NONWHITE_FRACTION"].as_f64().unwrap() {
            continue;
        }
        let mut png = Vec::new();
        use image::ImageEncoder;
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                bytes,
                pix.width() as u32,
                pix.height() as u32,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(err)?;
        result.push((
            format!("IMAGE_P{}", i + 1),
            format!("data:image/png;base64,{}", STANDARD.encode(png)),
        ));
        if result.len() >= c["MULTIMODAL_MAX_IMAGES"].as_u64().unwrap() as usize {
            break;
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::dictionary;
    #[test]
    fn embedded_pdf_title_and_author_are_citable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unknown.pdf");
        write_text_pdf(
            &["R E A D I N G R O U T E S".into()],
            &mut fs::File::create(&path).unwrap(),
        )
        .unwrap();
        let mut doc = lopdf::Document::load(&path).unwrap();
        let info = doc.add_object(lopdf::dictionary! {
            "Title" => lopdf::text_string("The Forward Deployed Engineer Field Guide"),
            "Author" => lopdf::text_string("FDEInterviews.com"),
        });
        doc.trailer.set("Info", info);
        doc.save(&path).unwrap();
        let evidence = extract(&path, &crate::config::defaults()).unwrap();
        assert_eq!(
            evidence.sources["PDF_METADATA"],
            "Title: The Forward Deployed Engineer Field Guide\nAuthor: FDEInterviews.com\n"
        );
    }
    #[test]
    fn native_pdf_roundtrip() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write_text_pdf(
            &["Rust Programming\nJane Smith\nCopyright 2024".into()],
            file.as_file_mut(),
        )
        .unwrap();
        let text = pdf_extract::extract_text(file.path()).unwrap();
        assert!(text.contains("Rust Programming"));
        assert!(text.contains("Jane Smith"));
        let pdf = Pdf::new(fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(pdf.pages().iter().count(), 1);
    }
    #[test]
    fn conversion_refuses_unsupported_text() {
        let mut file = tempfile::tempfile().unwrap();
        assert!(write_text_pdf(&["日本語".into()], &mut file).is_err());
    }
}
