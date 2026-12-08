//! Publication inventory, collision-safe file operations and batch reporting.

use crate::{config::Settings, extraction, inference, metadata::Book, online};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

// Recursively collect supported regular files without following symlinks or entering archives.
fn walk(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let kind = entry.file_type().map_err(|e| e.to_string())?;
        let path = entry.path();
        if kind.is_dir() && !matches!(entry.file_name().to_str(), Some("Originals" | "Failed")) {
            walk(&path, files)?;
        } else if kind.is_file()
            && path.extension().and_then(|x| x.to_str()).is_some_and(|x| {
                matches!(
                    x.to_ascii_lowercase().as_str(),
                    "pdf" | "epub" | "mobi" | "chm"
                )
            })
        {
            if path.to_str().is_none() || path.to_string_lossy().contains(['\n', '\r']) {
                return Err("unsupported filename encoding or newline".into());
            }
            files.push(path);
        }
    }
    Ok(())
}

// Validate the requested directory and return a sorted, repeatable publication inventory.
pub fn inventory(path: &Path) -> Result<Vec<PathBuf>, String> {
    let root = path.canonicalize().map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err("path must be a directory".into());
    }
    if root
        .components()
        .any(|c| matches!(c.as_os_str().to_str(), Some("Originals" | "Failed")))
    {
        return Err("cannot process archive or failure directories".into());
    }
    let mut files = Vec::new();
    walk(&root, &mut files)?;
    files.sort();
    Ok(files)
}

// Select an unused destination by adding numeric suffixes; existing symlinks count as occupied.
fn available(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path.extension().unwrap_or_default().to_string_lossy();
    let mut next = path.to_owned();
    let mut i = 1;
    while fs::symlink_metadata(&next).is_ok() {
        next = path.with_file_name(format!("{stem}_{i}.{ext}"));
        i += 1;
    }
    next
}

// Create or validate a sibling archive directory, rejecting symlink and non-directory targets.
fn archive_dir(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = parent.join(name);
    match fs::symlink_metadata(&dir) {
        Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
            return Err(format!("Unsafe archive directory: {}", dir.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&dir).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    }
    Ok(dir)
}

// Copy and sync an original without overwriting an existing archive; remove incomplete copies on failure.
fn copy_new(source: &Path, dest: &Path) -> Result<(), String> {
    let mut input = fs::File::open(source).map_err(|e| e.to_string())?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        fs::set_permissions(dest, input.metadata()?.permissions())?;
        Ok::<(), std::io::Error>(())
    })();
    if let Err(e) = result {
        drop(output);
        let _ = fs::remove_file(dest);
        return Err(e.to_string());
    }
    Ok(())
}

// Preserve the original before publishing the renamed or converted working file.
fn apply_book(source: &Path, dest: &Path, pages: &[String]) -> Result<PathBuf, String> {
    let dir = archive_dir(source.parent().unwrap(), "Originals")?;
    let archive = available(&dir.join(source.file_name().unwrap()));
    copy_new(source, &archive)?;
    if source != dest {
        if matches!(
            source
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_lowercase()
                .as_str(),
            "mobi" | "chm"
        ) {
            // Stage converted content in the source directory and publish it without clobbering another file.
            let mut converted = tempfile::NamedTempFile::new_in(source.parent().unwrap())
                .map_err(|e| e.to_string())?;
            crate::extraction::write_text_pdf(pages, converted.as_file_mut())?;
            converted.as_file().sync_all().map_err(|e| e.to_string())?;
            converted
                .persist_noclobber(dest)
                .map_err(|e| e.to_string())?;
        } else {
            // Publish unchanged file content at the destination without replacing an existing file.
            fs::hard_link(source, dest).map_err(|e| e.to_string())?;
        }
        // Remove the new destination if deleting the old working name fails.
        if let Err(e) = fs::remove_file(source) {
            let _ = fs::remove_file(dest);
            return Err(e.to_string());
        }
    }
    Ok(archive)
}

// Revalidate the canonical stem and enforce a UTF-8 byte budget while retaining bibliographic suffix fields.
fn filename(book: &Book, ext: &str) -> Result<String, String> {
    let candidate = book.candidate();
    let parsed = Book::parse(&candidate)?;
    if parsed.title.trim().is_empty() || parsed.authors.trim().is_empty() {
        return Err("Empty filename field".into());
    }
    let suffix = format!(
        " - {} ({}) [{}].{ext}",
        parsed.authors, parsed.year, parsed.isbn
    );
    if suffix.len() >= 230 {
        return Err("Contributor fields exceed filename budget".into());
    }
    let title: String = parsed
        .title
        .chars()
        .scan(0, |n, c| {
            *n += c.len_utf8();
            (*n <= 230 - suffix.len()).then_some(c)
        })
        .collect();
    Ok(format!("{}{suffix}", title.trim_end()))
}

// Coordinate inventory, identification, enrichment, preview or apply, and per-file reporting.
pub fn run(root: &Path, path: &Path, settings: &Settings, apply: bool) -> Result<Value, String> {
    let files = inventory(path)?;
    let total = files.len();
    let batch_start = Instant::now();
    crate::progress(format_args!("Found {total} publication(s) to process."));
    // Create persistent metrics directories only for nonempty applied runs.
    let run_dir = if apply && !files.is_empty() {
        let configured = PathBuf::from(settings["PROJ_DIR"].as_str().unwrap());
        let logs = root.join(configured).join("logs");
        fs::create_dir_all(&logs).map_err(|e| e.to_string())?;
        Some(
            tempfile::Builder::new()
                .prefix("run-")
                .tempdir_in(logs)
                .map_err(|e| e.to_string())?
                .keep(),
        )
    } else {
        None
    };
    let mut results = Vec::new();
    // Reserve selected destinations across the batch, including read-only previews.
    let mut planned = std::collections::BTreeSet::new();
    for (index, source) in files.iter().enumerate() {
        let start = Instant::now();
        let current = index + 1;
        let (pink, reset) = if crate::progress_color() {
            ("\x1b[1;95m", "\x1b[0m")
        } else {
            ("", "")
        };
        crate::progress(format_args!(
            "\n[{current}/{total}] Processing: {pink}{:?}{reset}",
            source
        ));
        let ext = source.extension().unwrap().to_string_lossy().to_lowercase();
        // Contain parser panics to a single publication so the rest of the batch can continue.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<Value, String> {
                crate::progress(format_args!("  Extracting document evidence..."));
                let mut evidence = extraction::extract(source, settings)?;
                crate::progress(format_args!("  Identifying publication with the LLM..."));
                let (mut book, attempts, images, mut deterministic) =
                    inference::identify(source, settings, &mut evidence)?;
                // Use recognizable previous metadata to protect repeat runs from information loss.
                let recovered_existing = source
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(Book::from_existing_stem)
                    .is_some_and(|previous| book.recover_existing(&previous));
                deterministic |= recovered_existing;
                if recovered_existing {
                    crate::progress(format_args!(
                        " Recovered existing bibliographic metadata to prevent regression."
                    ));
                }
                let document_text = evidence.pages.join("\n");
                // Recover bibliographic values from the full bounded extraction,
                // not just the character-limited evidence sent to the model.
                if let Some(year) = crate::metadata::observed_year(&document_text) {
                    deterministic |= book.year != year;
                    book.year = year;
                }
                if let Some(isbn) = crate::metadata::observed_isbn(&document_text, &ext) {
                    deterministic |= book.isbn != isbn;
                    book.isbn = isbn;
                }
                deterministic |= book.repair_author_spacing(&document_text);
                book.validate_final(&document_text)?;
                // Search only after local recovery, using the strongest available edition identifiers.
                let before_online = book.clone();
                let mut enriched = book.clone();
                online::enrich(&mut enriched, settings);
                // Invalid external metadata must never prevent a locally valid rename.
                if enriched.validate_final(&document_text).is_ok()
                    && filename(&enriched, &ext).is_ok()
                {
                    book = enriched;
                } else {
                    crate::progress(format_args!(
                        "  Rejected invalid online metadata; retaining local evidence."
                    ));
                }
                let online = book.authors != before_online.authors
                    || book.year != before_online.year
                    || book.isbn != before_online.isbn
                    || book.title != before_online.title;
                let ext = if matches!(ext.as_str(), "mobi" | "chm") {
                    "pdf".to_owned()
                } else {
                    ext
                };
                // Keep an already selected filename unchanged; otherwise find an unused destination.
                let desired = source.with_file_name(filename(&book, &ext)?);
                let mut dest = if desired == *source {
                    desired.clone()
                } else {
                    available(&desired)
                };
                let mut i = 1;
                while planned.contains(&dest) {
                    dest = available(&desired.with_file_name(format!(
                        "{}_{i}.{ext}",
                        desired.file_stem().unwrap().to_string_lossy()
                    )));
                    i += 1;
                }
                // Archive and mutate only when applying a changed filename.
                let archived = if apply && dest != *source {
                    crate::progress(format_args!(
                        "  Archiving original and applying filename..."
                    ));
                    Some(apply_book(source, &dest, &evidence.pages)?)
                } else {
                    if matches!(
                        source
                            .extension()
                            .and_then(|v| v.to_str())
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                            .as_str(),
                        "mobi" | "chm"
                    ) {
                        // Verify conversion feasibility during preview without publishing a destination.
                        let mut preview = tempfile::tempfile().map_err(|e| e.to_string())?;
                        extraction::write_text_pdf(&evidence.pages, &mut preview)?;
                    }
                    None
                };
                planned.insert(dest.clone());
                let changed = dest != *source;
                let method = match (online, deterministic) {
                    (true, true) => "LLM + online lookup + deterministic recovery",
                    (true, false) => "LLM + online lookup",
                    (false, true) => "LLM + deterministic recovery",
                    (false, false) => "LLM only",
                };
                Ok(
                    json!({"source":source,"candidate":book.candidate(),"destination":dest,"archived_original":archived,"outcome":"success","attempts":attempts,"images":images,"pages":evidence.pages.len(),"rename_method":method,"online_metadata_changed":online,"deterministic_metadata_changed":deterministic,"existing_metadata_recovered":recovered_existing,"renamed":apply && changed,"would_rename":changed}),
                )
            },
        ));
        // Normalize recoverable errors and panics into per-file failure records.
        let mut row = match result {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => json!({"source":source,"outcome":"failed","error":e}),
            Err(_) => {
                json!({"source":source,"outcome":"failed","error":"Document parser panicked; source retained"})
            }
        };
        row["elapsed_seconds"] = json!(start.elapsed().as_secs_f64());
        let source_format = source
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        // Distinguish actual conversion from a proposed conversion and ordinary renaming.
        let conversion_required = matches!(source_format.as_str(), "mobi" | "chm");
        let success = row["outcome"] == "success";
        row["source_format"] = json!(source_format);
        row["conversion_method"] = json!(match (success, conversion_required) {
            (false, _) => "failed",
            (true, false) => "none",
            (true, true) => "native Rust text-only PDF",
        });
        row["converted"] = json!(success && apply && conversion_required);
        row["would_convert"] = json!(success && conversion_required);
        row["destination_format"] = if success && conversion_required {
            json!("pdf")
        } else if success {
            json!(source_format)
        } else {
            Value::Null
        };
        if !success {
            row["rename_method"] = json!("failed");
            row["renamed"] = json!(false);
            row["would_rename"] = json!(false);
        }
        if row["outcome"] == "success" {
            let action = if apply { "Completed" } else { "Proposed" };
            let method = row["rename_method"].as_str().unwrap_or("Unknown");
            if row["would_rename"] == true {
                let name = Path::new(row["destination"].as_str().unwrap())
                    .file_name()
                    .unwrap()
                    .to_string_lossy();
                // Escape control characters so filenames cannot inject terminal control sequences.
                let safe: String = name
                    .chars()
                    .flat_map(|c| {
                        if c.is_control() {
                            c.escape_default().collect::<Vec<_>>()
                        } else {
                            vec![c]
                        }
                    })
                    .collect();
                let (green, reset) = if crate::progress_color() {
                    ("\x1b[1;32m", "\x1b[0m")
                } else {
                    ("", "")
                };
                let verb = if apply { "renamed" } else { "would rename" };
                crate::progress(format_args!(
                    "  {action} ({method}): {verb} to {green}{safe}{reset}"
                ));
            } else {
                let (yellow, reset) = if crate::progress_color() {
                    ("\x1b[1;33m", "\x1b[0m")
                } else {
                    ("", "")
                };
                crate::progress(format_args!(
                    "  {action} ({method}): {yellow}unchanged — already has the selected filename{reset}"
                ));
            }
        } else {
            crate::progress(format_args!("  FAILED: {}", row["error"]));
        }
        let percent = current as f64 * 100.0 / total as f64;
        crate::progress(format_args!(
            "  Progress: {current}/{total} ({percent:.1}%) | Book: {:.1}s | Total: {:.1}s",
            start.elapsed().as_secs_f64(),
            batch_start.elapsed().as_secs_f64()
        ));
        row["model"] = settings["MODEL"].clone();
        row["mode"] = settings["LLM_RESPONSE_FORMAT"].clone();
        // Append each completed result to the applied-run JSONL metrics log.
        if let Some(dir) = &run_dir {
            let mut log = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("metrics.jsonl"))
                .map_err(|e| e.to_string())?;
            writeln!(log, "{row}").map_err(|e| e.to_string())?;
        }
        results.push(row);
    }
    // Aggregate final outcomes separately from metadata and conversion methods.
    let failures = results.iter().filter(|v| v["outcome"] != "success").count();
    let mut method_counts = std::collections::BTreeMap::<String, usize>::new();
    let mut conversion_counts = std::collections::BTreeMap::<String, usize>::new();
    let mut renamed = 0;
    let mut unchanged = 0;
    let mut proposed = 0;
    for row in &results {
        let method = if row["outcome"] != "success" {
            "failed"
        } else if row["would_rename"] != true {
            unchanged += 1;
            "unchanged"
        } else {
            if row["renamed"] == true {
                renamed += 1;
            } else {
                proposed += 1;
            }
            row["rename_method"].as_str().unwrap_or("unknown")
        };
        *method_counts.entry(method.to_owned()).or_default() += 1;
        *conversion_counts
            .entry(
                row["conversion_method"]
                    .as_str()
                    .unwrap_or("failed")
                    .to_owned(),
            )
            .or_default() += 1;
    }
    crate::progress(format_args!(
        "\nFinished: {} succeeded, {failures} failed, {:.1}s elapsed.",
        results.len() - failures,
        batch_start.elapsed().as_secs_f64()
    ));
    Ok(
        json!({"success":failures==0,"apply":apply,"exit_code":if failures==0{0}else{1},"discovered":files.len(),"processed":results.len(),"failures":failures,"renamed":renamed,"unchanged":unchanged,"proposed_renames":proposed,"rename_method_counts":method_counts,"conversion_method_counts":conversion_counts,"results":results,"log_directory":run_dir,"diagnostic":if failures==0{None}else{Some("One or more publications failed; inspect per-file outcomes. Failed sources retained.")}}),
    )
}
