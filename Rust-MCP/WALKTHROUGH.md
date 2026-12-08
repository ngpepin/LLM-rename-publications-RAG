# Hermes Agent walkthrough

## 1. Build the server on the Hermes execution host

Open a terminal on the machine where Hermes launches its local MCP processes. Use the actual filesystem path visible to that host, not a browser or gateway path unless they are identical.

```bash
cd /workspace/Projects/rename-ebooks/Rust-MCP
./install-update.sh --check
./install-update.sh
```

If your host checkout is elsewhere, substitute that absolute directory throughout this walkthrough. The installer does not change Hermes settings or install Ollama automatically.

## 2. Verify Ollama

```bash
ollama list
curl --fail --silent http://localhost:11434/v1/models
```

Confirm that `minicpm-v4.6:latest` is present. If missing, run `ollama pull minicpm-v4.6:latest`. If the endpoint is unavailable, start Ollama using your existing service manager. Do not restart an already-running shared server unnecessarily. Localhost refers to the host executing the MCP process.

The server uses the OpenAI-compatible `/v1/chat/completions` endpoint. It tests the metadata response contract before processing publications. This is stronger than merely checking whether the HTTP server is listening.

## 3. Register with Hermes

From the Rust-MCP directory:

```bash
hermes mcp list
hermes mcp add rename-ebooks --command "$(pwd -P)/target/release/rename-ebooks-mcp"
hermes mcp test rename-ebooks
hermes mcp list
```

If `rename-ebooks` is already registered, inspect its existing configuration rather than adding a duplicate. The installed Hermes CLI supports the `add`, `test` and `list` commands above. Successful discovery should display the five tools documented in README.md. Restart or open a new Hermes conversation if necessary to refresh its available tools.

An equivalent manual entry in the existing Hermes `config.yaml` is shown below. Merge only this entry under the existing `mcp_servers` mapping; do not replace other servers.

```yaml
mcp_servers:
  rename-ebooks:
    command: /workspace/Projects/rename-ebooks/Rust-MCP/target/release/rename-ebooks-mcp
    args: []
    timeout: 1800
    env:
      RENAME_MCP_HOME: /workspace/Projects/rename-ebooks/Rust-MCP
```

Use the actual host path. The per-server `timeout` is in seconds; the installed Hermes version defaults to 300 seconds when no override is configured. Large directories may need longer, but begin with a small batch. A timeout does not establish that a filesystem operation was rolled back.

## 4. Inspect settings

Ask Hermes: “Use the rename-ebooks MCP server to show its effective configuration. Do not process any books.”

The underlying MCP tool is `get_config`, with arguments `{}`. Check the model, endpoint and online lookup policy. Tool names displayed by Hermes may include a server namespace.

## 5. Override settings

Ask Hermes: “Disable online metadata lookup for this session, and keep all other settings unchanged.” The corresponding `set_config` arguments are:

```json
{"settings":{"ENABLE_ONLINE_METADATA":false}}
```

For a single operation, use the `overrides` object on `rename_books` instead. Session changes survive calls within the same server process but not restarts. `reset_config` reloads local configuration and discards session changes.

To make a preference persistent, create the optional private `config.json` beside the defaults file. For example:

```json
{"ENABLE_ONLINE_METADATA":false,"LLM_MAX_TOKENS":4096,"LLM_MAX_OUTPUT_TOKENS":8192}
```

Do not put secrets in Hermes prompts. Store any required API key in the private local config and restrict its filesystem permissions. The default Ollama endpoint has an empty API key.

## 6. Inventory and preview

Create an isolated test directory containing copies of a few representative books. Ask Hermes: “List supported publications in `/absolute/path/to/test-books`, without changing anything.” This calls `list_books`:

```json
{"path":"/absolute/path/to/test-books"}
```

Then ask: “Preview bibliographic renaming of that directory using the rename-ebooks MCP server. Do not modify the original files. Show each proposed title and any failures.”

```json
{"path":"/absolute/path/to/test-books","apply":false,"overrides":{"ENABLE_ONLINE_METADATA":false}}
```

Preview reads the original files without modifying them. Review each returned candidate and outcome. Conversion is tested in temporary storage. Apply repeats inference and collision allocation; optional online lookup contacts public catalogs.

To include automatic online metadata completion, omit the `ENABLE_ONLINE_METADATA` override or explicitly set it to `true`. Missing fields are searched after local recovery using Open Library, Google Books and Crossref. Check `online_metadata_changed` and `rename_method` in the result. Conflicting or unavailable catalog information does not prevent a locally valid rename.

## 7. Apply only after review

After reviewing the preview, explicitly tell Hermes to apply the rename to the intended directory. For example: “Apply the rename to `/absolute/path/to/test-books` using the same settings. Report failures and the log location.”

```json
{"path":"/absolute/path/to/test-books","apply":true,"overrides":{"ENABLE_ONLINE_METADATA":false}}
```

Verify the working files and sibling `Originals/` directories. EPUB and PDF retain their format; MOBI and CHM produce text-only PDFs with formatting and images omitted. Unsupported characters cause conversion failure. Failed sources remain in place. Inspect the returned `success`, `processed`, `failures`, `results` and `log_directory` fields.

## 8. Troubleshooting and updates

- Discovery fails: verify executable permissions, the absolute host binary path, and `hermes mcp test rename-ebooks`. Inspect Hermes errors before changing registration.
- Preflight fails: inspect the returned diagnostics and verify the model, endpoint, response mode and token limits. An empty directory does not perform model preflight.
- Timeout during apply: inspect the filesystem, archives and logs before attempting another call. Do not launch concurrent renamers against the same directory.
- To update: rerun `./install-update.sh`, then refresh the Hermes MCP connection. Existing local configuration is preserved. Do not overwrite user preferences with defaults.
- To unregister: use `hermes mcp remove rename-ebooks` if you no longer want the integration. This does not delete books or the component.

The server operates with the local user's filesystem permissions. Only connect trusted clients and use explicit paths. No remote listener or authentication service is installed.

On repeat runs, matching existing bibliographic filenames serve as secondary evidence for missing fields and subtitles. Unchanged publications are not archived again. Review preview results before applying, especially for previously malformed filenames.

Standalone numeric edition or volume values are ignored. Previously generated trailing comma-number suffixes are not restored through subtitle recovery. Explicit bibliographic labels such as Volume 1 and First Edition remain supported.

PDF identification also considers embedded title and author metadata. Fragmented letter-spaced titles are rejected and retried rather than used as filenames. Exhausted retries leave the source in place.

Embedded template titles and associated suspect author metadata are excluded from PDF evidence. Production identifiers, distribution-site tags and redundant contributor credits are not valid title components. Final validation prevents online enrichment or existing filename recovery from reintroducing invalid metadata. Use preview to inspect previously malformed filenames before applying corrections.

Incomplete embedded titles do not invalidate a complete title and subtitle corroborated by another supplied document source. Incorrect title citations can be recovered deterministically without another model request. When validation still fails, terminal diagnostics identify the rejected title, its citations, the reason for rejection and whether the invalid-response retry limit was reached. Contributor spacing is also repaired when intact spelling is supported by independent document evidence.

PDF page-discovery failures no longer prevent independent Hayro rendering. When document text and native metadata are unavailable, the first inference attempt uses rendered images if multimodal processing is enabled. Diagnostics distinguish parser failures, rendering failures and unavailable evidence. The original PDF is never rewritten by this fallback.

Contributor spacing can now be corroborated by a secondary PDF content-stream decoder even when every occurrence in the layout-aware text contains the same artificial split. This correction is performed before evidence selection, so both the model and final metadata recovery receive the corrected spelling.

For incomplete publication metadata, inspect the copyright-page visual verification diagnostics. Later front-matter images can be examined while retaining the cover and respecting the configured image count per request. A failed supplementary verification retains previously validated metadata. Existing filename text is no longer presented to the model or permitted as a citation. Format labels are not bibliographic editions, and dated cover or front-matter headings can establish publication years when explicit copyright dates are unavailable.
