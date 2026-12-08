# Rename Ebooks MCP — v1.0.0

A local Rust MCP server exposing the repository's LLM-assisted publication renaming workflow to Hermes Agent and other stdio MCP clients.

## Architecture

The server implements bibliographic extraction, PDF rendering, HTTP requests, validation, catalog lookup and file operations in Rust. No Python, Bash processing engine, Calibre, Poppler, jq or curl is invoked at runtime. The executable uses compiled Rust libraries and the bundled ring cryptographic implementation.

Supported inputs: PDF, EPUB, MOBI and CHM. PDF and EPUB retain their format. MOBI and CHM conversion produces a text-only PDF, not a layout-preserving reproduction; images and formatting are not retained, and unsupported non-ASCII text causes conversion to fail without deleting the source. The canonical name is `Title - Author(s) (YYYY|NA) [ISBN|NA].ext`. Originals are archived before successful renames.

## Installation

On Linux, from this directory:

```bash
./install-update.sh --check
./install-update.sh
```

The installer checks Rust/Cargo and a C compiler/linker. Rust 1.95 or newer is required. It builds the locked release binary at `target/release/rename-ebooks-mcp`. Existing settings are not overwritten. `--dry-run` is non-mutating; `--yes` authorizes missing apt package installation. Install Ollama separately if using the default local endpoint, then ensure `minicpm-v4.6:latest` is available.

## Configuration

`config.defaults.json` contains the active settings captured from the parent workflow at implementation time. Its defaults are compiled into the binary. No parent configuration is loaded at runtime. Optional `config.json` in this directory contains only overrides. The `PROJ_DIR` default is intentionally relocated to this component (`.`), rather than retaining a machine-specific parent path. Applied-run logs are stored under `PROJ_DIR/logs/run-*/`. Set `RENAME_MCP_HOME` to the absolute directory containing this component and optional local configuration when relocating the binary.

Default endpoint: `http://localhost:11434/v1/chat/completions`; model: `minicpm-v4.6:latest`; response format: `json_schema`; temperature: `0`; output token limits: `4096` and `8192`; reasoning effort: `none`; online metadata and text-first multimodal extraction enabled. See the defaults file for every available setting.

Configuration precedence: compiled defaults, local `config.json`, session overrides, per-call overrides. Unknown keys and invalid values are rejected atomically. JSON booleans must be booleans and numeric settings must be numbers. `LLM_SEED` is an integer string or empty. Keys are not returned in clear text by configuration tools. Store credentials in a private local configuration file, not a chat transcript.

## MCP tools

| Tool | Arguments | Behavior |
|---|---|---|
| `get_config` | `{}` | Read effective settings, redacting API key |
| `set_config` | `settings` object | Update session settings atomically |
| `reset_config` | `{}` | Reload defaults and local config |
| `list_books` | `path` | Read-only recursive inventory |
| `rename_books` | `path`, optional `apply`, optional `overrides` | Preview or execute directory workflow |

Preview is read-only and does not copy source ebooks. It performs inference and optional online lookups, and tests conversion in a temporary file. Apply mode explicitly archives originals in sibling `Originals/` directories. Failed inputs remain in place. Inspect `success`, `processed`, `failures`, and per-file diagnostics.

The server is local, serial and synchronous. Large batches can exceed client timeouts. Do not blindly retry a timed-out apply call: inspect the filesystem and logs first. Preview candidates are advisory, not a committed rename plan, and a subsequent apply performs inference again. Unlike the standalone parent workflow, the MCP engine does not stop the shared Ollama model after each invocation.

## Security and privacy

Run as an ordinary trusted local user. The server has access to directories writable by that account; it is not a filesystem sandbox or a remotely authenticated service. Do not expose it to untrusted clients. Explicit apply authorization is the client's responsibility. Publication excerpts/images go to the configured model endpoint; online catalog providers receive bibliographic search hints. Disable `ENABLE_ONLINE_METADATA` for offline processing. Logs may contain private metadata. Do not run concurrent renamers against the same directory.

## Online bibliographic lookup

Enabled by default (`ENABLE_ONLINE_METADATA=true`), the native Rust engine searches Open Library, Google Books and Crossref when locally validated metadata still contains missing contributor, publication year or ISBN fields. It first recovers available document and matching existing filename evidence, then searches by ISBN when available or by title and known contributors. Each provider has a configurable `ONLINE_METADATA_TIMEOUT_SECONDS` timeout (default: 8 seconds).

Known ISBNs must match checksum-valid catalog identifiers, including equivalent ISBN-10/ISBN-13 forms. Without an ISBN, missing values require agreement from two independent catalogs. Distinctive titles alone can recover contributors, but cannot establish an edition-specific year or ISBN. Open Library work-level records are not used as edition evidence. Existing populated fields are preserved; ambiguous, conflicting or unavailable results leave missing fields as `NA`. Invalid enrichment is discarded rather than failing an otherwise valid rename. Both preview and apply report successful enrichment through `online_metadata_changed` and `rename_method`.

## Development

```bash
cargo fmt --check
cargo test --locked
bash -n install-update.sh
```

See [WALKTHROUGH.md](WALKTHROUGH.md) for Hermes integration, [AGENTS.md](AGENTS.md) for maintenance rules, and [RELEASE-v1.0.md](RELEASE-v1.0.md) for release notes. MIT licensed.

Repeat runs preserve matching existing subtitles and recover known authors, years and checksum-valid ISBNs when the new response omits them. Conflicting evidence is not blindly merged. Unchanged files are not archived again. PDF text extraction is bounded to front-matter scan pages, and individual page parser failures do not discard other readable pages. The JSON result identifies existing metadata recovery.

Standalone numeric edition or volume values (such as `1`) are ignored rather than appended to titles. Explicit supported edition and volume labels are retained. Repeat-run metadata recovery does not restore a trailing comma-number suffix from an older filename when recovering a longer title.

Embedded PDF title and author metadata is supplied as `PDF_METADATA` evidence. Titles containing sustained fragmented letter spacing are rejected, triggering the existing bounded inference retry and visual fallback when enabled. Running headers and section headings are not publication titles. If validation cannot establish a readable title, the source remains unchanged.

Bibliographic validation rejects placeholder titles, including those with edition labels, and explicitly identified publisher-only contributor credits. Publisher production codes are removed when corroborated by document text. Recognized distribution-site suffixes and redundant author credits are removed before existing-title recovery. Final metadata is checked again before any filesystem mutation. ISBN ranking distinguishes multiple identifiers on the same copyright-page line.

Contributor names with isolated letter-spacing artifacts are repaired only when the intact spelling is independently supported by document evidence. For example, `Mei W ong` becomes `Mei Wong` when the latter appears in the document. Ordinary initials and unsupported spellings are preserved. The check also runs after existing metadata recovery.

When a model cites incomplete embedded metadata, title validation searches the other supplied document sources for the complete title and subtitle. A complete match in one independent source is sufficient; filename-only matches, invented subtitles and matches constructed across separate pages are not accepted. Recovered citations count as deterministic recovery. Validation retries retain the last validation error independently of transport failures, and terminal diagnostics report rejected titles, citation identifiers and retry-limit exhaustion.

If the native PDF text parser cannot discover pages, the independent Hayro parser checks the document and permits multimodal identification from bounded front-matter images. Documents without usable text, metadata or images fail safely. No external PDF utilities are required at runtime.

When layout-aware PDF text extraction inserts spaces inside contributor names, a secondary native content-stream decoder cross-checks suspicious short credit lines. Repairs require the complete corrected name to occur in the secondary page text; unsupported guesses and legitimate initials or name particles are retained. Corrected evidence is available both to inference and final metadata recovery.

Existing filenames are excluded from model prompts and citation schemas; matching prior metadata remains available for post-inference recovery. Multimodal retries retain a cover image and rotate later front-matter pages within the configured per-request image limit. Missing copyright metadata can trigger visual verification even after a valid text identification. Format-only suffixes such as `, EPUB` are removed before existing-title recovery. Explicit publication years, dated front-matter headings and format-ranked ISBNs are also checked against the full bounded extracted text, rather than only the truncated inference prompt. PDF creation and modification timestamps are not publication dates.

## MiniCPM-V 4.6 context tuning

The optional `Modelfile.minicpm-16k` provides a dedicated 16384-token context alias without changing the original model or global Ollama settings. Create it with `ollama create minicpm-v4.6:ebook-16k -f Rust-MCP/Modelfile.minicpm-16k` from the repository root. In local config.json set MODEL to the alias, LLM_EXPECTED_CONTEXT_TOKENS to 16384, LLM_MAX_TOKENS to 1024, LLM_MAX_OUTPUT_TOKENS to 2048, and optionally LLM_SEED to the string 42. Expected context is advisory; actual allocation is controlled by Ollama. Progress output reports usage when supplied by the API. Compiled defaults remain portable and do not require the alias.

Research: https://github.com/OpenBMB/MiniCPM-V ; https://docs.ollama.com/context-length ; https://docs.ollama.com/api/openai-compatibility . Live synthetic testing on RTX 4080 Laptop Q4_K_M: 1518-token inputs succeeded at 4K, 8K and 16K; a 7224-token input exceeded 4K, while 8K and 16K both recovered the title, author and ISBN but returned an incorrect year. Larger context prevents overflow, not hallucinations. The stress fixture was synthetic, not a real-book accuracy benchmark.
