//! Bibliographic normalization, evidence validation and deterministic metadata recovery.

use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

// Fields that require evidence citations in structured model responses.
pub const FIELDS: [&str; 6] = ["title", "authors", "edition", "volume", "year", "isbn"];

// Normalize accents, case, punctuation and whitespace for evidence and catalogue comparisons.
pub fn folded(s: &str) -> String {
    s.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Normalize ISBN-10 or ISBN-13 and reject values with invalid check digits.
pub fn isbn(s: &str) -> Option<String> {
    let s = s.trim().to_uppercase();
    let s = s.strip_prefix("URN:ISBN:").unwrap_or(&s);
    let s = Regex::new(r"^ISBN(?:[- ]?1[03])?\s*:?\s*")
        .unwrap()
        .replace(s, "");
    let s: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '–' | '—' | '‐'))
        .collect();
    let bytes = s.as_bytes();
    let valid = match bytes.len() {
        13 if (s.starts_with("978") || s.starts_with("979"))
            && bytes.iter().all(u8::is_ascii_digit) =>
        {
            bytes
                .iter()
                .enumerate()
                .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 1 } else { 3 })
                .sum::<u32>()
                % 10
                == 0
        }
        10 if bytes[..9].iter().all(u8::is_ascii_digit)
            && (bytes[9].is_ascii_digit() || bytes[9] == b'X') =>
        {
            bytes
                .iter()
                .enumerate()
                .map(|(i, b)| (10 - i) as u32 * if *b == b'X' { 10 } else { u32::from(b - b'0') })
                .sum::<u32>()
                % 11
                == 0
        }
        _ => false,
    };
    valid.then_some(s)
}

// Extract labelled ISBNs, prefer the source format and reject ties between equally ranked identifiers.
pub fn observed_isbn(text: &str, extension: &str) -> Option<String> {
    let pattern = Regex::new(r"(?im)\bISBN(?:[- ]?1[03])?(?:[ \t]*\([^\n)]*\))?[ \t]*:?[ \t]*(?:\n[ \t]*)?([0-9Xx][0-9Xx –—-]{8,}[0-9Xx])").unwrap();
    let mut ranked = BTreeMap::new();
    for m in pattern.captures_iter(text) {
        if let Some(value) = isbn(&m[1]) {
            let hit = m.get(0).unwrap();
            let end = text[hit.end()..]
                .find('\n')
                .map_or(text.len(), |n| hit.end() + n);
            let line = text[hit.start()..end].to_lowercase();
            // Rank exact-format identifiers above other digital and unqualified ISBNs.
            let score = if line.contains(extension) {
                100
            } else if ["ebook", "e-book", "electronic", "digital", "pdf", "epub"]
                .iter()
                .any(|v| line.contains(v))
            {
                50
            } else {
                0
            } + if value.len() == 13 { 10 } else { 0 };
            ranked
                .entry(value)
                .and_modify(|n: &mut i32| *n = (*n).max(score))
                .or_insert(score);
        }
    }
    let best = ranked.values().max()?;
    let mut winners = ranked.iter().filter(|(_, score)| *score == best);
    let first = winners.next()?.0.clone();
    winners.next().is_none().then_some(first)
}

// Recover a unique publication year from explicit release or copyright statements.
pub fn observed_year(text: &str) -> Option<String> {
    let year = Regex::new(r"\b(?:1[5-9]|20|21)\d{2}\b").unwrap();
    let published = Regex::new(r"(?i)\b(?:published|publication date|first release)\s*(?:(?:in|on)\s+|:\s*)?((?:1[5-9]|20|21)\d{2})").unwrap();
    let mut years = BTreeSet::new();
    let mut releases = BTreeSet::new();
    let lines: Vec<_> = text.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if let Some(m) = published.captures(line) {
            releases.insert(m[1].to_owned());
        }
        if line.to_lowercase().contains("copyright") || line.contains('©') {
            for next in lines.iter().skip(i).take(4) {
                let found: Vec<_> = year
                    .find_iter(next)
                    .map(|m| m.as_str().to_owned())
                    .collect();
                if !found.is_empty() {
                    years.extend(found);
                    break;
                }
            }
        }
    }
    // Explicit publication dates take precedence over copyright dates.
    if !releases.is_empty() {
        years = releases;
    }
    if years.len() == 1 {
        years.into_iter().next()
    } else {
        None
    }
}

// Build a strict metadata schema with citations restricted to supplied evidence IDs.
pub fn schema(ids: &[String]) -> Value {
    let mut refs = serde_json::Map::new();
    for field in FIELDS {
        refs.insert(
            field.into(),
            json!({"type":"array","maxItems":2,"items":{"type":"string","enum":ids}}),
        );
    }
    let nullable = json!({"type":["string","null"]});
    json!({"type":"object","additionalProperties":false,"required":["status","title","original_title","title_language","authors","contributor_role","edition","volume","year","isbn","sources"],"properties":{
        "status":{"type":"string","enum":["identified","unidentified"]},"title":nullable,"original_title":nullable,"title_language":{"type":"string","enum":["en","fr","es","other"]},"authors":{"type":"array","items":{"type":"string"}},"contributor_role":{"type":"string","enum":["author","editor"]},"edition":nullable,"volume":nullable,"year":nullable,"isbn":nullable,"sources":{"type":"object","additionalProperties":false,"required":FIELDS,"properties":refs}}})
}

// Canonical bibliographic fields used to construct the destination filename.
#[derive(Clone, Debug)]
pub struct Book {
    pub title: String,
    pub authors: String,
    pub year: String,
    pub isbn: String,
}

impl Book {
    // Read a recognizable existing filename after removing collision suffixes and leading year prefixes.
    pub fn from_existing_stem(stem: &str) -> Option<Self> {
        let suffix = Regex::new(r"\]_[0-9]+$").unwrap();
        let stem = suffix.replace(stem, "]");
        let prefix = Regex::new(r"^(?:1[5-9]|20|21)\d{2} - ").unwrap();
        let stem = prefix.replace(&stem, "");
        let book = Self::parse(&stem).ok()?;
        if book.title == "NA" || book.title.trim().is_empty() {
            return None;
        }
        Some(book)
    }

    // Existing filenames are weaker evidence than explicit document metadata.
    // Recover missing fields only when the publication identities agree.
    pub fn recover_existing(&mut self, previous: &Self) -> bool {
        if fragmented_title(&previous.title) {
            return false;
        }
        let edition = Regex::new(
            r"(?i),?\s+(?:first|second|third|fourth|fifth|[0-9]+(?:st|nd|rd|th)) edition$",
        )
        .unwrap();
        let numeric_suffix = Regex::new(r",\s*[0-9]+$").unwrap();
        let previous_title = numeric_suffix.replace(&previous.title, "");
        let old_title = folded(&previous_title);
        let new_title = folded(&self.title);
        let new_base = folded(&edition.replace(&self.title, ""));
        let old_base = folded(&edition.replace(&previous_title, ""));
        if old_title.is_empty() || new_title.is_empty() {
            return false;
        }
        // Match whole-word title prefixes to avoid treating partial words as identical titles.
        let prefix_match =
            |a: &str, b: &str| a == b || a.strip_prefix(b).is_some_and(|s| s.starts_with(' '));
        let same_isbn = self.isbn != "NA" && self.isbn == previous.isbn;
        let conflicting_isbn =
            self.isbn != "NA" && previous.isbn != "NA" && self.isbn != previous.isbn;
        let conflicting_year =
            self.year != "NA" && previous.year != "NA" && self.year != previous.year;
        let conflicting_edition = old_base != old_title
            && new_base != new_title
            && old_title.strip_prefix(&old_base) != new_title.strip_prefix(&new_base);
        let conflicting_author = self.authors != "NA"
            && previous.authors != "NA"
            && folded(&self.authors) != folded(&previous.authors);
        // Reject conflicting identities unless the permitted matching rules establish continuity.
        if conflicting_isbn
            || (!same_isbn
                && (conflicting_author
                    || conflicting_year
                    || conflicting_edition
                    || !(prefix_match(&old_title, &new_title)
                        || prefix_match(&new_title, &old_title)
                        || prefix_match(&old_base, &new_base))))
        {
            return false;
        }
        // Restore a matching longer title and fill missing fields without replacing populated scalar fields.
        let mut changed = false;
        if old_title.len() > new_title.len()
            && (prefix_match(&old_title, &new_title)
                || (new_base != new_title
                    && old_base != old_title
                    && old_title.strip_prefix(&old_base) == new_title.strip_prefix(&new_base)
                    && prefix_match(&old_base, &new_base)))
        {
            self.title = previous_title.into_owned();
            changed = true;
        }
        if self.authors == "NA" && previous.authors != "NA" {
            self.authors.clone_from(&previous.authors);
            changed = true;
        }
        if self.year == "NA" && previous.year != "NA" {
            self.year.clone_from(&previous.year);
            changed = true;
        }
        if self.isbn == "NA" && previous.isbn != "NA" {
            self.isbn.clone_from(&previous.isbn);
            changed = true;
        }
        changed
    }
    // Parse the canonical filename stem using the final bibliographic author separator.
    pub fn parse(s: &str) -> Result<Self, String> {
        let re = Regex::new(r"^(.+) - (.+) \((\d{4}|NA)\) \[([^\[\]]+)\]$").unwrap();
        let m = re.captures(s.trim()).ok_or("invalid canonical filename")?;
        if fragmented_title(&m[1]) {
            return Err("Title contains fragmented letter spacing; identify the actual publication title from native metadata or cover evidence".into());
        }
        if contaminated_field(&m[1]) || contaminated_field(&m[2]) {
            return Err(
                "nested bibliographic filename or stray bracket in title/contributor".into(),
            );
        }
        Ok(Self {
            title: m[1].into(),
            authors: m[2].into(),
            year: m[3].into(),
            isbn: isbn(&m[4]).unwrap_or_else(|| "NA".into()),
        })
    }
    // Build a normalized filename stem without its format extension.
    pub fn candidate(&self) -> String {
        format!(
            "{} - {} ({}) [{}]",
            clean(&title_case(&self.title)),
            clean(&self.authors),
            self.year,
            self.isbn
        )
    }
}

// Detect sustained letter-spacing artifacts without rejecting ordinary initials or acronyms.
fn fragmented_title(s: &str) -> bool {
    let mut singles = 0;
    let mut total = 0;
    let mut run = 0;
    for word in s.split_whitespace() {
        let letters = word.trim_matches(|c: char| !c.is_alphabetic());
        if letters.is_empty() {
            continue;
        }
        total += 1;
        if letters.chars().count() == 1 {
            singles += 1;
            run += 1;
            if run >= 5 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    singles >= 6 && singles * 2 >= total
}

// Brackets are reserved for the final ISBN field. In particular, never
// accept a previously generated bibliographic filename as the title.
fn contaminated_field(s: &str) -> bool {
    s.contains(['[', ']', '{', '}'])
}

// Apply title casing while preserving canonical technical terms and short uppercase acronyms.
fn title_case(s: &str) -> String {
    let terms: BTreeMap<_, _> = include_str!("../canonical-title-terms.txt")
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .map(|s| (s.to_lowercase(), s))
        .collect();
    let pattern = Regex::new(r"[A-Za-z]+(?:['’][A-Za-z]+)?").unwrap();
    let words: Vec<_> = pattern.find_iter(s).collect();
    let small = [
        "a", "an", "and", "as", "at", "but", "by", "for", "in", "nor", "of", "on", "or", "per",
        "the", "to", "via", "vs", "with",
    ];
    let ambiguous = [
        "act", "arc", "care", "can", "edge", "fast", "first", "glue", "ice", "map", "matter",
        "mode", "most", "pan", "ram", "sam", "search", "star", "swift", "thread", "turn", "var",
    ];
    pattern
        .replace_all(s, |m: &regex::Captures<'_>| {
            let hit = m.get(0).unwrap();
            let word = hit.as_str();
            let low = word.to_lowercase();
            if let Some(term) = terms.get(&low)
                && !(ambiguous.contains(&low.as_str()) && word != word.to_uppercase())
            {
                return (*term).to_owned();
            }
            if words.first().is_some_and(|w| w.start() != hit.start())
                && words.last().is_some_and(|w| w.start() != hit.start())
                && small.contains(&low.as_str())
                && !s[..hit.start()].trim_end().ends_with(':')
            {
                return low;
            }
            if word == word.to_uppercase() && word.len() <= 5 {
                return word.to_owned();
            }
            let mut chars = low.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => low,
            }
        })
        .into_owned()
}

// Remove control characters and unsafe filename punctuation, then collapse whitespace.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches(['.', ' '])
        .to_owned()
}

// Treat absent, blank and placeholder model values as unknown metadata.
fn scalar<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && !matches!(
                s.to_lowercase().as_str(),
                "na" | "unknown" | "none" | "null" | "title" | "author"
            )
    })
}

// Check model citations, normalize supported fields and recover metadata directly from document evidence.
pub fn validate(
    v: &Value,
    sources: &BTreeMap<String, String>,
    visual: &BTreeSet<String>,
    extension: &str,
) -> Result<(Book, bool), String> {
    if v["status"] != "identified" {
        return Err("publication unidentified".into());
    }
    // Resolve each citation to actual text or an image included in the request.
    let mut cited = BTreeMap::new();
    for f in FIELDS {
        let ids = v["sources"][f]
            .as_array()
            .ok_or_else(|| format!("missing sources for {f}"))?;
        if ids.len() > 2 {
            return Err("too many evidence citations".into());
        }
        let mut text = String::new();
        let mut image = false;
        for id in ids {
            let id = id.as_str().ok_or("invalid evidence identifier")?;
            if let Some(s) = sources.get(id) {
                text.push_str(s);
                text.push('\n');
            } else if visual.contains(id) {
                image = true;
            } else {
                return Err(format!("unknown evidence source: {id}"));
            }
        }
        cited.insert(f, (text, image));
    }
    let title = scalar(v, "title").ok_or("missing title")?;
    let original = scalar(v, "original_title").unwrap_or(title);
    if fragmented_title(title) || fragmented_title(original) {
        return Err("Title contains fragmented letter spacing; use the actual publication title from native metadata, cover or title page, not a running header or section heading".into());
    }
    if contaminated_field(title) || contaminated_field(original) {
        return Err("Title contains stray brackets or embedded bibliographic metadata; return the publication title only".into());
    }
    // Require a text match unless the model cites a supplied image; image contents are not independently verified here.
    let (text, img) = &cited["title"];
    if !img && !folded(text).contains(&folded(original)) {
        return Err("title not supported by cited evidence".into());
    }
    let mut title = if v["title_language"] == "other" {
        title
    } else {
        original
    }
    .to_owned();
    // Exclude filename text from document-wide deterministic metadata recovery.
    let identity = sources
        .iter()
        .filter(|(k, _)| k.as_str() != "SOURCE_FILENAME")
        .map(|(_, v)| v.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let (text, img) = &cited["authors"];
    let names = v["authors"].as_array().ok_or("authors must be an array")?;
    // Keep contributors supported by cited text, other document text or cited visual evidence.
    let mut authors = Vec::new();
    for n in names {
        let n = n.as_str().ok_or("invalid author")?.trim();
        if contaminated_field(n) {
            return Err(
                "Contributor contains stray brackets or embedded bibliographic metadata".into(),
            );
        }
        if !n.is_empty()
            && (*img || folded(text).contains(&folded(n)) || folded(&identity).contains(&folded(n)))
        {
            authors.push(n);
        }
    }
    // Format up to three credited contributors and abbreviate longer lists.
    let mut credit = if authors.is_empty() {
        "NA".into()
    } else {
        authors
            .iter()
            .take(3)
            .copied()
            .collect::<Vec<_>>()
            .join(", ")
    };
    if authors.len() > 3 {
        credit.push_str(", et al.");
    }
    if !authors.is_empty()
        && v["contributor_role"] == "editor"
        && (identity.to_lowercase().contains("edited by")
            || identity.to_lowercase().contains("editor:")
            || *img)
    {
        credit.push_str(if authors.len() == 1 {
            " (Editor)"
        } else {
            " (Editors)"
        });
    }
    // Ignore unlabelled numeric markers, even when a cited page contains the number.
    // Keep explicitly labelled editions and volumes supported by the existing evidence checks.
    let mut marker_filtered = false;
    for field in ["volume", "edition"] {
        if let Some(mark) = scalar(v, field) {
            if contaminated_field(mark) {
                return Err("Edition or volume contains stray brackets".into());
            }
            let normalized = folded(mark);
            if normalized.is_empty()
                || normalized
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace())
            {
                marker_filtered = true;
                continue;
            }
            let (text, img) = &cited[field];
            let contains_marker =
                |s: &str| format!(" {} ", folded(s)).contains(&format!(" {normalized} "));
            if (*img || contains_marker(text)) && !contains_marker(&title) {
                title.push_str(", ");
                title.push_str(mark);
            }
        }
    }
    // Prefer deterministic publication dates before accepting a cited model-supplied year.
    let year = observed_year(&identity)
        .or_else(|| {
            scalar(v, "year")
                .filter(|y| {
                    y.len() == 4
                        && y.bytes().all(|b| b.is_ascii_digit())
                        && (cited["year"].1 || cited["year"].0.contains(y))
                })
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "NA".into());
    // Prefer format-ranked document ISBNs before accepting a cited checksum-valid model value.
    let isbn = observed_isbn(&identity, extension)
        .or_else(|| {
            scalar(v, "isbn").and_then(isbn).filter(|i| {
                cited["isbn"].1 || observed_isbn(&cited["isbn"].0, extension).as_ref() == Some(i)
            })
        })
        .unwrap_or_else(|| "NA".into());
    // Report whether validation recovered or filtered bibliographic fields.
    let deterministic = marker_filtered
        || year != scalar(v, "year").unwrap_or("NA")
        || isbn
            != scalar(v, "isbn")
                .and_then(self::isbn)
                .unwrap_or_else(|| "NA".into())
        || authors.len() != names.len()
        || authors.is_empty() && !names.is_empty();
    Ok((
        Book {
            title,
            authors: credit,
            year,
            isbn,
        },
        deterministic,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_pdf_header_is_not_a_publication_title() {
        let bad = "F D E I N T E RV I E W S . C O M R E a D I N G R O U T E S";
        let good = "The Forward Deployed Engineer Field Guide";
        let sources = BTreeMap::from([
            ("TEXT_P2".into(), bad.into()),
            (
                "PDF_METADATA".into(),
                format!("Title: {good}\nAuthor: FDEInterviews.com"),
            ),
        ]);
        let mut response = json!({"status":"identified","title":bad,"original_title":bad,"title_language":"en","authors":["FDEInterviews.com"],"contributor_role":"author","edition":null,"volume":null,"year":null,"isbn":null,"sources":{"title":["TEXT_P2"],"authors":["PDF_METADATA"],"edition":[],"volume":[],"year":[],"isbn":[]}});
        assert!(
            validate(&response, &sources, &BTreeSet::new(), "pdf")
                .unwrap_err()
                .contains("fragmented")
        );
        let bad_stem = format!("{bad} - FDEInterviews.com (2026) [NA]");
        assert!(Book::parse(&bad_stem).is_err());
        assert!(Book::from_existing_stem(&bad_stem).is_none());
        response["title"] = json!(good);
        response["original_title"] = json!(good);
        response["sources"]["title"] = json!(["PDF_METADATA"]);
        let (book, _) = validate(&response, &sources, &BTreeSet::new(), "pdf").unwrap();
        assert_eq!(book.title, good);
        assert_eq!(book.authors, "FDEInterviews.com");
        for title in [
            "A Guide to AI and MCP",
            "The A B C of Programming",
            "A. B. C. of Engineering",
            "ISO 27001 in Practice",
            "Learn by Doing",
        ] {
            assert!(!fragmented_title(title), "{title}");
        }
    }
    #[test]
    fn nested_bibliographic_filename_is_rejected() {
        let malformed = "[2026 - Thinking with Machines the Brave New World of AI - Vasant Dhar (2026) [9781394359059]_1 - Vasant Dhar (2026) [9781394359073]} - Vasant Dhar (2026) [9781394359073]";
        assert!(Book::parse(malformed).is_err());
        assert!(Book::parse("[Broken Title - Jane Smith (2024) [NA]").is_err());
        assert!(Book::parse("Valid Title - Jane Smith (2024) [NA]").is_ok());
        let sources = BTreeMap::from([("SOURCE_FILENAME".into(), malformed.into())]);
        let response = json!({"status":"identified","title":malformed,"original_title":malformed,"title_language":"en","authors":["Vasant Dhar"],"contributor_role":"author","edition":null,"volume":null,"year":null,"isbn":null,"sources":{"title":["SOURCE_FILENAME"],"authors":["SOURCE_FILENAME"],"edition":[],"volume":[],"year":[],"isbn":[]}});
        assert!(validate(&response, &sources, &BTreeSet::new(), "pdf").is_err());
    }
    #[test]
    fn deterministic_metadata_recovery_is_reported() {
        let sources = BTreeMap::from([(
            "TEXT_P1".into(),
            "Rust Programming\nJane Smith\nCopyright 2024\nISBN (PDF): 9780306406157".into(),
        )]);
        let response = json!({"status":"identified","title":"Rust Programming","original_title":"Rust Programming","title_language":"en","authors":["Jane Smith"],"contributor_role":"author","edition":null,"volume":null,"year":null,"isbn":null,"sources":{"title":["TEXT_P1"],"authors":["TEXT_P1"],"edition":[],"volume":[],"year":[],"isbn":[]}});
        let (book, deterministic) = validate(&response, &sources, &BTreeSet::new(), "pdf").unwrap();
        assert!(deterministic);
        assert_eq!(book.year, "2024");
        assert_eq!(book.isbn, "9780306406157");
    }
    #[test]
    fn isolated_numeric_markers_are_not_appended() {
        let sources = BTreeMap::from([(
            "TEXT_P1".into(),
            "Foundations of Cyber Deception\nJane Smith\n1\nVolume 2\nFirst Edition".into(),
        )]);
        let mut response = json!({"status":"identified","title":"Foundations of Cyber Deception","original_title":"Foundations of Cyber Deception","title_language":"en","authors":["Jane Smith"],"contributor_role":"author","edition":"1","volume":"1","year":null,"isbn":null,"sources":{"title":["TEXT_P1"],"authors":["TEXT_P1"],"edition":["TEXT_P1"],"volume":["TEXT_P1"],"year":[],"isbn":[]}});
        let (book, deterministic) = validate(&response, &sources, &BTreeSet::new(), "pdf").unwrap();
        assert!(deterministic);
        assert_eq!(book.title, "Foundations of Cyber Deception");
        response["volume"] = json!("Volume 2");
        response["edition"] = json!("First Edition");
        let (book, _) = validate(&response, &sources, &BTreeSet::new(), "pdf").unwrap();
        assert_eq!(
            book.title,
            "Foundations of Cyber Deception, Volume 2, First Edition"
        );
        let previous =
            Book::parse("Foundations of Cyber Deception, 1 - Jane Smith (2024) [NA]").unwrap();
        let mut book =
            Book::parse("Foundations of Cyber Deception - Jane Smith (NA) [NA]").unwrap();
        assert!(book.recover_existing(&previous));
        assert_eq!(book.title, "Foundations of Cyber Deception");
        assert_eq!(book.year, "2024");
    }
    #[test]
    fn identifiers() {
        assert_eq!(isbn("978-0-306-40615-7").as_deref(), Some("9780306406157"));
        assert!(isbn("9780306406158").is_none());
        assert_eq!(
            observed_isbn(
                "ISBN (print): 9780132350884\nISBN (PDF): 9780306406157",
                "pdf"
            )
            .as_deref(),
            Some("9780306406157")
        );
    }
    #[test]
    fn final_separator() {
        let b = Book::parse("A - B - Jane Smith (2024) [NA]").unwrap();
        assert_eq!(b.title, "A - B");
        assert_eq!(b.authors, "Jane Smith");
    }
    #[test]
    fn existing_metadata_prevents_loss_of_subtitle_and_known_fields() {
        let previous = Book::from_existing_stem("2026 - Vibe Coding Pro A Step-by-Step Guide to Modern Development with Cursor, Copilot, and Beyond, First Edition - Mira Lennox (2026) [NA]").unwrap();
        let mut book = Book::parse("Vibe Coding Pro, First Edition - NA (NA) [NA]").unwrap();
        assert!(book.recover_existing(&previous));
        assert_eq!(book.title, previous.title);
        assert_eq!(book.authors, "Mira Lennox");
        assert_eq!(book.year, "2026");
        let previous = Book::from_existing_stem(
            "Rust Programming A Practical Guide - Jane Smith (2024) [9780306406157]_1",
        )
        .unwrap();
        let mut book = Book::parse("Rust Programming - NA (NA) [NA]").unwrap();
        assert!(book.recover_existing(&previous));
        assert_eq!(book.isbn, "9780306406157");
        let mut unrelated = Book::parse("Python Programming - NA (NA) [NA]").unwrap();
        assert!(!unrelated.recover_existing(&previous));
        let mut conflict =
            Book::parse("Rust Programming - Jane Smith (2025) [9780132350884]").unwrap();
        assert!(!conflict.recover_existing(&previous));
        assert!(Book::from_existing_stem("[Broken - Jane Smith (2024) [NA]").is_none());
    }
}
