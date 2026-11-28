use regex::Regex;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub const FIELDS: [&str; 6] = ["title", "authors", "edition", "volume", "year", "isbn"];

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
    if !releases.is_empty() {
        years = releases;
    }
    if years.len() == 1 {
        years.into_iter().next()
    } else {
        None
    }
}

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

#[derive(Clone, Debug)]
pub struct Book {
    pub title: String,
    pub authors: String,
    pub year: String,
    pub isbn: String,
}

impl Book {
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
        let edition = Regex::new(
            r"(?i),?\s+(?:first|second|third|fourth|fifth|[0-9]+(?:st|nd|rd|th)) edition$",
        )
        .unwrap();
        let old_title = folded(&previous.title);
        let new_title = folded(&self.title);
        let new_base = folded(&edition.replace(&self.title, ""));
        let old_base = folded(&edition.replace(&previous.title, ""));
        if old_title.is_empty() || new_title.is_empty() {
            return false;
        }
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
        let mut changed = false;
        if old_title.len() > new_title.len()
            && (prefix_match(&old_title, &new_title)
                || (new_base != new_title
                    && old_base != old_title
                    && old_title.strip_prefix(&old_base) == new_title.strip_prefix(&new_base)
                    && prefix_match(&old_base, &new_base)))
        {
            self.title.clone_from(&previous.title);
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
    pub fn parse(s: &str) -> Result<Self, String> {
        let re = Regex::new(r"^(.+) - (.+) \((\d{4}|NA)\) \[([^\[\]]+)\]$").unwrap();
        let m = re.captures(s.trim()).ok_or("invalid canonical filename")?;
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

// Brackets are reserved for the final ISBN field. In particular, never
// accept a previously generated bibliographic filename as the title.
fn contaminated_field(s: &str) -> bool {
    s.contains(['[', ']', '{', '}'])
}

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

fn scalar<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().map(str::trim).filter(|s| {
        !s.is_empty()
            && !matches!(
                s.to_lowercase().as_str(),
                "na" | "unknown" | "none" | "null" | "title" | "author"
            )
    })
}

pub fn validate(
    v: &Value,
    sources: &BTreeMap<String, String>,
    visual: &BTreeSet<String>,
    extension: &str,
) -> Result<(Book, bool), String> {
    if v["status"] != "identified" {
        return Err("publication unidentified".into());
    }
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
    if contaminated_field(title) || contaminated_field(original) {
        return Err("Title contains stray brackets or embedded bibliographic metadata; return the publication title only".into());
    }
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
    let identity = sources
        .iter()
        .filter(|(k, _)| k.as_str() != "SOURCE_FILENAME")
        .map(|(_, v)| v.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let (text, img) = &cited["authors"];
    let names = v["authors"].as_array().ok_or("authors must be an array")?;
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
    for field in ["volume", "edition"] {
        if let Some(mark) = scalar(v, field) {
            if contaminated_field(mark) {
                return Err("Edition or volume contains stray brackets".into());
            }
            let (text, img) = &cited[field];
            if (*img || folded(text).contains(&folded(mark)))
                && !folded(&title).contains(&folded(mark))
            {
                title.push_str(", ");
                title.push_str(mark);
            }
        }
    }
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
    let isbn = observed_isbn(&identity, extension)
        .or_else(|| {
            scalar(v, "isbn").and_then(isbn).filter(|i| {
                cited["isbn"].1 || observed_isbn(&cited["isbn"].0, extension).as_ref() == Some(i)
            })
        })
        .unwrap_or_else(|| "NA".into());
    let deterministic = year != scalar(v, "year").unwrap_or("NA")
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
