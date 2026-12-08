# Release v1.0.0

Initial standalone Rust-based MCP server for LLM-assisted publication renaming.

## Features

- Local stdio MCP protocol with tool discovery and configuration management.
- Native Rust bibliographic processing with PDF, EPUB, MOBI and CHM support.
- Default Ollama integration using `minicpm-v4.6:latest`, structured metadata extraction, bounded retries, multimodal evidence and online catalog recovery.
- Validated session and per-call configuration overrides; optional private local JSON configuration.
- Read-only inventory and read-only preview; explicit apply mode with original archives and structured outcomes.
- Idempotent Linux build/dependency installer and Hermes integration walkthrough.

## Compatibility and limitations

Requires Rust 1.95+, a C compiler and linker at build time, and an accessible OpenAI-compatible model endpoint. The runtime has no Python or shell processing dependencies. MOBI and CHM conversion is text-only and does not preserve images or layout. Failed sources remain in place. Calls execute serially and synchronously. Preview does not guarantee identical inference or destination allocation during apply. Session overrides reset when the server restarts. No HTTP listener, remote authentication, or background job API is provided. Shared Ollama model state is left untouched.

See README and WALKTHROUGH for installation, privacy considerations and operating procedures.

## Metadata preservation and extraction robustness

- Preserve matching existing subtitles and recover missing known fields on repeat runs.
- Do not archive unchanged files again.
- Isolate individual PDF text extraction failures and use multimodal evidence when text is unavailable.
- Ignore standalone numeric edition and volume values and avoid restoring trailing comma-number suffixes through existing-title recovery.
- Extract embedded PDF title and author evidence and reject fragmented letter-spaced titles before renaming.
- Reject template titles and publisher-only contributor credits; corroborate production-code removal against document text.
- Sanitize distribution tags and redundant author credits before metadata recovery, and revalidate final metadata before mutation.
- Correct ISBN ranking when print and electronic identifiers share a copyright-page line.
- Repair corroborated contributor-name spacing artifacts during validation and after metadata recovery, preserving legitimate initials and name particles.
- Recover complete title and subtitle evidence from independently supplied document sources when model citations are incomplete or incorrect, without accepting filename-only matches.
- Preserve corrective validation feedback across transport retries and report rejected titles, cited source identifiers and invalid-response retry exhaustion through terminal diagnostics.
- Recover from PDF page-discovery and text-parser failures through independent Hayro rendering, report unavailable evidence explicitly and retain original files.
- Cross-check suspicious PDF name spacing against native content-stream decoding when layout extraction consistently inserts artificial spaces; repair corroborated credits before inference and final validation.
- Exclude existing filenames from inference prompts and citation schemas, rotate later PDF page images on retries and attempt visual recovery of missing copyright metadata.
- Remove format-only title suffixes, recognize dated front matter, and recover publication years and format-ranked ISBNs from full bounded document text.
- Search public catalogs after local metadata recovery; use edition-specific Open Library ISBN records, require independent corroboration without a known ISBN, and reject conflicting or invalid enrichment without losing locally validated metadata.
