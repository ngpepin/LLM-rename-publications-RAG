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
            Ok(Ok(text)) => {
                // The layout-aware extractor can insert spaces inside a glyph run.
                // Cross-check suspicious name-like lines using the independent
                // content-stream decoder, without replacing the primary page text.
                let mut text = repair_pdf_name_lines(&doc, number, &text);
                // A copyright page with no readable year or ISBN can indicate
                // a broken font mapping rather than missing publication data.
                if number <= 8
                    && text.to_lowercase().contains("copyright")
                    && crate::metadata::observed_year(&text).is_none()
                    && let Ok(Ok(decoded)) =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            doc.extract_text(&[number])
                        }))
                    && (crate::metadata::observed_year(&decoded).is_some()
                        || crate::metadata::observed_isbn(&decoded, "pdf").is_some())
                {
                    text.push('\n');
                    text.push_str(&decoded);
                }
                pages.push(text);
            }
            _ => {
                crate::progress(format_args!(
                    "  PDF text extraction failed on page {number}; continuing with other evidence."
                ));
                // Retain the page position so later text citations still refer to the correct page.
                pages.push(String::new());
            }
        }
    }
    // An empty lopdf page tree is not proof that the PDF is unreadable.
    // Leave independent parser/render fallback to the evidence dispatcher.
    Ok((pages, native))
}

// Restrict secondary decoding to short name-like lines containing an isolated
// capital followed by a lowercase fragment. Preserve original text unless the
// entire repaired credit occurs in independently decoded page text.
fn repair_pdf_name_lines(doc: &lopdf::Document, number: u32, text: &str) -> String {
    let suspicious = regex::Regex::new(r"\b\p{Lu}[ \t]+\p{Ll}{2,}\b").unwrap();
    let name_line = regex::Regex::new(r"^[\p{L}\p{M} .’'\-\t]{3,100}$").unwrap();
    let eligible = |line: &str| {
        let line = line.trim();
        name_line.is_match(line)
            && line.split_whitespace().count() <= 7
            && suspicious.is_match(line)
    };
    if !text.lines().any(eligible) {
        return text.to_owned();
    }
    let secondary =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| doc.extract_text(&[number])));
    let Ok(Ok(secondary)) = secondary else {
        return text.to_owned();
    };
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.strip_suffix('\n').unwrap_or(line);
        if eligible(body) {
            let repaired = crate::metadata::repair_contributor_spacing(body, &secondary);
            if repaired != body {
                crate::progress(format_args!(
                    " Corrected corroborated PDF name spacing on page {number}."
                ));
            }
            result.push_str(&repaired);
        } else {
            result.push_str(body);
        }
        if line.ends_with('\n') {
            result.push('\n');
        }
    }
    result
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
            let (p, n, failure) = match pdf_pages(path, limit) {
                Ok((pages, native)) if !pages.is_empty() => (pages, native, None),
                Ok((pages, native)) => (
                    pages,
                    native,
                    Some("PDF text parser discovered no pages".to_owned()),
                ),
                Err(error) => (
                    Vec::new(),
                    String::new(),
                    Some(format!("PDF text parser failed: {error}")),
                ),
            };
            native = n;
            if let Some(reason) = failure {
                crate::progress(format_args!(" {reason}; checking independent PDF parser."));
                let pdf = Pdf::new(fs::read(path).map_err(err)?).map_err(|error| {
                    format!("{reason}; independent PDF parser failed: {error:?}")
                })?;
                let count = pdf.pages().iter().take(limit).count();
                if count == 0 {
                    return Err(format!(
                        "{reason}; independent PDF parser also discovered no pages"
                    ));
                }
                crate::progress(format_args!(
                    " Independent PDF parser discovered {count} bounded front-matter pages."
                ));
                // The independent parser can also recover the document Info dictionary.
                for (label, value) in [
                    ("Title", &pdf.metadata().title),
                    ("Author", &pdf.metadata().author),
                ] {
                    if let Some(bytes) = value {
                        let object = lopdf::Object::string_literal(bytes.to_vec());
                        if let Ok(value) = lopdf::decode_text_string(&object) {
                            let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
                            if !value.is_empty() {
                                native.push_str(&format!("{label}: {value}\n"));
                            }
                        }
                    }
                }
                vec![String::new(); count]
            } else {
                p
            }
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
    // Native PDF metadata can contain publishing templates rather than book identity.
    if ext == "pdf" {
        let placeholder = native.lines().any(|line| {
            line.strip_prefix("Title: ")
                .is_some_and(crate::metadata::placeholder_title)
        });
        let page_text = pages.join("\n");
        native = native
            .lines()
            .filter(|line| {
                if let Some(title) = line.strip_prefix("Title: ") {
                    return !crate::metadata::placeholder_title(title);
                }
                if let Some(author) = line.strip_prefix("Author: ") {
                    return !placeholder && !crate::metadata::publisher_only(author, &page_text);
                }
                true
            })
            .map(|line| format!("{line}\n"))
            .collect();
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
    // Sanitize recognizable previous filenames before offering secondary evidence.
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let filename = if let Some(book) = crate::metadata::Book::from_existing_stem(&stem) {
        book.candidate()
    } else if crate::metadata::placeholder_title(&stem)
        || stem.to_lowercase().starts_with("book title -")
        || stem.to_lowercase().starts_with("book title,")
    {
        String::new()
    } else {
        crate::metadata::clean_title_artifacts(&stem, "NA")
    };
    sources.insert("SOURCE_FILENAME".into(), filename);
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
        if result.len()
            >= (c["MULTIMODAL_MAX_IMAGES"].as_u64().unwrap()
                + c["MAX_INVALID_RESPONSE_RETRIES"]
                    .as_u64()
                    .unwrap()
                    .saturating_sub(1)) as usize
        {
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
    #[ignore = "Optional local reproduction against explicitly selected publications"]
    fn probe_publication_dates() {
        let path = std::env::var_os("RENAME_PDF_PROBE").unwrap();
        let evidence = extract(Path::new(&path), &crate::config::defaults()).unwrap();
        let all = evidence.pages.join("\n");
        for (i, page) in evidence.pages.iter().take(5).enumerate() {
            for line in page.lines().filter(|line| {
                line.contains("2026")
                    || line.to_lowercase().contains("isbn")
                    || line.to_lowercase().contains("copyright")
            }) {
                eprintln!("Page {}: {line:?}", i + 1);
            }
        }
        eprintln!(
            "Full bounded evidence: year={:?}, isbn={:?}",
            crate::metadata::observed_year(&all),
            crate::metadata::observed_isbn(&all, "pdf")
        );
        assert_eq!(
            crate::metadata::observed_year(&all).as_deref(),
            Some("2026")
        );
    }
    #[test]
    fn pdf_name_spacing_uses_content_stream_corroboration() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        write_text_pdf(
            &["Mei Wong\nJ. R. Smith\nLudwig van Beethoven\nA de Silva\nCopyright 2026".into()],
            file.as_file_mut(),
        )
        .unwrap();
        let mut doc = lopdf::Document::load(file.path()).unwrap();
        let page = doc.get_pages()[&1];
        // Separate text objects emulate the original PDF's credit lines.
        // The generic text-PDF writer uses T*, which lopdf's decoder does
        // not interpret as a newline, so it is unsuitable without this fixture adjustment.
        let stream = doc.add_object(lopdf::Stream::new(dictionary! {}, b"BT /F1 10 Tf 40 800 Td (Mei Wong) Tj ET\nBT /F1 10 Tf 40 780 Td (--Mei Wong) Tj ET\nBT /F1 10 Tf 40 760 Td (J. R. Smith) Tj ET\nBT /F1 10 Tf 40 740 Td (Ludwig van Beethoven) Tj ET\nBT /F1 10 Tf 40 720 Td (A de Silva) Tj ET".to_vec()));
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Contents", stream);
        let decoded = doc.extract_text(&[1]).unwrap();
        assert!(
            decoded.lines().any(|line| line == "Mei Wong"),
            "{decoded:?}"
        );
        let layout = "Mei W ong\n--Mei W ong\nJ. R. Smith\nLudwig van Beethoven\nA de Silva\nJane S mith\nCopyright 2026\n";
        let expected = "Mei Wong\n--Mei Wong\nJ. R. Smith\nLudwig van Beethoven\nA de Silva\nJane S mith\nCopyright 2026\n";
        assert_eq!(repair_pdf_name_lines(&doc, 1, layout), expected);
        assert_eq!(repair_pdf_name_lines(&doc, 1, expected), expected);
        assert_eq!(repair_pdf_name_lines(&doc, 999, layout), layout);
    }
    #[test]
    #[ignore = "Optional local reproduction against an explicitly selected PDF"]
    fn probe_author_spacing() {
        let path = std::env::var_os("RENAME_PDF_PROBE").expect("RENAME_PDF_PROBE must be set");
        let doc = lopdf::Document::load(Path::new(&path)).unwrap();
        for page in [1, 5] {
            match doc.extract_text(&[page]) {
                Ok(text) => {
                    for line in text
                        .lines()
                        .filter(|line| line.to_lowercase().contains("mei"))
                    {
                        eprintln!("Independent text decoder page {page}: {line:?}");
                    }
                }
                Err(error) => eprintln!("Independent text decoder page {page}: {error}"),
            }
        }
        let evidence = extract(Path::new(&path), &crate::config::defaults()).unwrap();
        for (i, page) in evidence.pages.iter().enumerate() {
            for line in page
                .lines()
                .filter(|line| line.to_lowercase().contains("mei"))
            {
                eprintln!("Raw page {}: {:?}", i + 1, line);
            }
        }
        for (id, text) in &evidence.sources {
            for line in text
                .lines()
                .filter(|line| line.to_lowercase().contains("mei"))
            {
                eprintln!("Evidence {id}: {line:?}");
            }
        }
        let mut book = crate::metadata::Book::parse(
            "Neural Networks with Python Second Edition - Mei W ong (2026) [NA]",
        )
        .unwrap();
        let changed = book.repair_author_spacing(&evidence.pages.join("\n"));
        eprintln!("Repair changed={changed}, authors={:?}", book.authors);
        assert!(changed);
        assert_eq!(book.authors, "Mei Wong");
    }
    #[test]
    fn independent_renderer_handles_textless_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image-only.pdf");
        write_text_pdf(
            &["Temporary fixture text".into()],
            &mut fs::File::create(&path).unwrap(),
        )
        .unwrap();
        let mut doc = lopdf::Document::load(&path).unwrap();
        let page = *doc.get_pages().values().next().unwrap();
        let stream = doc.add_object(lopdf::Stream::new(
            dictionary! {},
            b"0 0 0 rg 40 500 300 120 re f".to_vec(),
        ));
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Contents", stream);
        doc.save(&path).unwrap();
        let original = fs::read(&path).unwrap();
        let settings = crate::config::defaults();
        let evidence = extract(&path, &settings).unwrap();
        assert!(evidence.pages.iter().all(|page| page.trim().is_empty()));
        let images = render_pdf(&path, &settings).unwrap();
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, "IMAGE_P1");
        assert!(images[0].1.starts_with("data:image/png;base64,"));
        assert_eq!(fs::read(&path).unwrap(), original);
    }

    #[test]
    #[ignore = "Optional local reproduction against an explicitly selected PDF"]
    fn probe_independent_pdf_parser() {
        let path = std::env::var_os("RENAME_PDF_PROBE").expect("RENAME_PDF_PROBE must be set");
        let path = Path::new(&path);
        let original = fs::read(path).unwrap();
        let doc = lopdf::Document::load(path).unwrap();
        eprintln!(
            "lopdf: objects={}, pages={}, catalog={:?}, root={:?}",
            doc.objects.len(),
            doc.get_pages().len(),
            doc.catalog().map(|c| c.get(b"Pages")),
            doc.trailer.get(b"Root")
        );
        let pdf = Pdf::new(original.clone()).unwrap();
        eprintln!("Hayro: pages={}", pdf.pages().iter().count());
        let settings = crate::config::defaults();
        let evidence = extract(path, &settings).unwrap();
        let images = render_pdf(path, &settings).unwrap();
        eprintln!(
            "Evidence: pages={}, text sources={:?}, rendered images={:?}",
            evidence.pages.len(),
            evidence.sources.keys().collect::<Vec<_>>(),
            images.iter().map(|(id, _)| id).collect::<Vec<_>>()
        );
        assert!(!images.is_empty());
        assert_eq!(fs::read(path).unwrap(), original);
    }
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
