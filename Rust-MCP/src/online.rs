//! Conservative online catalogue enrichment for missing bibliographic fields.

use crate::{
    config::Settings,
    inference::agent,
    metadata::{Book, folded, isbn},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

// Normalize catalogue-specific responses into comparable bibliographic records.
#[derive(Default)]
struct Record {
    title: String,
    authors: String,
    year: String,
    isbns: Vec<String>,
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}
fn names(v: &Value) -> String {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}
fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
fn year(v: &str) -> String {
    v.chars().take(4).collect::<String>()
}
// Convert valid ISBN-10 values into equivalent ISBN-13 keys for cross-provider comparison.
fn key(s: &str) -> Option<String> {
    let s = isbn(s)?;
    if s.len() == 13 {
        return Some(s);
    }
    let stem = format!("978{}", &s[..9]);
    let sum: u32 = stem
        .bytes()
        .enumerate()
        .map(|(i, b)| u32::from(b - b'0') * if i % 2 == 0 { 1 } else { 3 })
        .sum();
    Some(format!("{stem}{}", (10 - sum % 10) % 10))
}
// Perform a bounded best-effort JSON request; unavailable catalogues do not fail the rename.
fn fetch(url: &str, query: &[(&str, &str)], timeout: Duration) -> Option<Value> {
    let a = agent(timeout);
    let mut req = a
        .get(url)
        .header("User-Agent", "rename-ebooks-mcp/1.0")
        .header("Accept", "application/json");
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut r = req.call().ok()?;
    if !r.status().is_success() {
        return None;
    }
    r.body_mut()
        .with_config()
        .limit(4 * 1024 * 1024)
        .read_json()
        .ok()
}

// Fill missing fields from corroborated public catalogue records without overwriting existing metadata.
pub fn enrich(book: &mut Book, c: &Settings) {
    if !c["ENABLE_ONLINE_METADATA"].as_bool().unwrap()
        || [&book.authors, &book.year, &book.isbn]
            .iter()
            .all(|v| v.as_str() != "NA")
    {
        return;
    }
    let timeout = Duration::from_secs(c["ONLINE_METADATA_TIMEOUT_SECONDS"].as_u64().unwrap());
    // Prefer an exact ISBN query when possible; otherwise search by title and known author.
    let known = key(&book.isbn);
    let q = if known.is_some() {
        format!("isbn:{}", book.isbn)
    } else {
        format!(
            "{} {}",
            book.title,
            if book.authors == "NA" {
                ""
            } else {
                &book.authors
            }
        )
    };
    // Collect normalized records from Open Library, Google Books and Crossref.
    let mut records = Vec::new();
    if let Some(v) = fetch(
        "https://openlibrary.org/search.json",
        &[
            ("q", &q),
            ("limit", "20"),
            ("fields", "title,author_name,first_publish_year,isbn"),
        ],
        timeout,
    ) && let Some(a) = v["docs"].as_array()
    {
        for item in a {
            records.push((
                "openlibrary",
                Record {
                    title: text(&item["title"]),
                    authors: names(&item["author_name"]),
                    year: item["first_publish_year"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    isbns: strings(&item["isbn"]),
                },
            ));
        }
    }
    // Use Google Books field-specific query syntax when no ISBN is available.
    let google_q = if known.is_some() {
        q.clone()
    } else {
        format!(
            "intitle:{} {}",
            book.title,
            if book.authors == "NA" {
                String::new()
            } else {
                format!("inauthor:{}", book.authors)
            }
        )
    };
    if let Some(v) = fetch(
        "https://www.googleapis.com/books/v1/volumes",
        &[
            ("q", &google_q),
            ("maxResults", "20"),
            ("printType", "books"),
        ],
        timeout,
    ) && let Some(a) = v["items"].as_array()
    {
        for item in a {
            let i = &item["volumeInfo"];
            let mut title = text(&i["title"]);
            if let Some(sub) = i["subtitle"].as_str() {
                title.push_str(": ");
                title.push_str(sub);
            }
            records.push((
                "google",
                Record {
                    title,
                    authors: names(&i["authors"]),
                    year: year(&text(&i["publishedDate"])),
                    isbns: i["industryIdentifiers"]
                        .as_array()
                        .map(|a| a.iter().map(|v| text(&v["identifier"])).collect())
                        .unwrap_or_default(),
                },
            ));
        }
    }
    // Search Crossref for book records using bibliographic text.
    let cross_query = format!(
        "{} {}",
        book.title,
        if book.authors == "NA" {
            ""
        } else {
            &book.authors
        }
    );
    if let Some(v) = fetch(
        "https://api.crossref.org/works",
        &[
            ("query.bibliographic", &cross_query),
            ("filter", "type:book"),
            ("rows", "10"),
        ],
        timeout,
    ) && let Some(a) = v["message"]["items"].as_array()
    {
        for i in a {
            let authors = i["author"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|n| {
                            format!("{} {}", text(&n["given"]), text(&n["family"]))
                                .trim()
                                .to_owned()
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            records.push((
                "crossref",
                Record {
                    title: text(&i["title"][0]),
                    authors,
                    year: i["published"]["date-parts"][0][0]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_default(),
                    isbns: strings(&i["ISBN"]),
                },
            ));
        }
    }
    // Group proposed field values by normalized value and distinct supporting provider.
    let mut proposals: BTreeMap<String, (String, BTreeSet<&str>)> = BTreeMap::new();
    // Reject title, contributor, year or known-ISBN conflicts before considering missing fields.
    for (provider, r) in &records {
        if folded(&r.title) != folded(&book.title)
            || (book.authors != "NA" && folded(&r.authors) != folded(&book.authors))
            || (book.year != "NA" && !r.year.is_empty() && r.year != book.year)
        {
            continue;
        }
        if let Some(k) = &known {
            if !r.isbns.iter().any(|s| key(s).as_ref() == Some(k)) {
                continue;
            }
        } else if book.authors == "NA" && book.year == "NA" {
            continue;
        }
        let mut options = Vec::new();
        if book.authors == "NA" && !r.authors.is_empty() {
            options.push(("authors", r.authors.clone()));
        }
        if book.year == "NA"
            && known.is_some()
            && r.year.len() == 4
            && r.year.bytes().all(|b| b.is_ascii_digit())
        {
            options.push(("year", r.year.clone()));
        }
        // Require a matching author and year for new ISBNs; omit work-level Open Library identifiers.
        if book.isbn == "NA"
            && book.authors != "NA"
            && book.year != "NA"
            && r.year == book.year
            && *provider != "openlibrary"
        {
            for id in &r.isbns {
                if let Some(k) = key(id) {
                    options.push(("isbn", k));
                }
            }
        }
        for (field, value) in options {
            proposals
                .entry(format!("{field}:{}", folded(&value)))
                .or_insert_with(|| (value, BTreeSet::new()))
                .1
                .insert(provider);
        }
    }
    // Accept only a unique proposal backed by the known ISBN or at least two providers.
    for field in ["authors", "year", "isbn"] {
        let matches: Vec<_> = proposals
            .iter()
            .filter(|(k, _)| k.starts_with(&format!("{field}:")))
            .map(|(_, v)| v)
            .collect();
        if matches.len() == 1 && (known.is_some() || matches[0].1.len() >= 2) {
            let value = matches[0].0.clone();
            match field {
                "authors" => book.authors = value,
                "year" => book.year = value,
                "isbn" => book.isbn = value,
                _ => {}
            }
        }
    }
}
