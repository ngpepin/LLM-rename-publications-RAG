# AGENTS.md — Rust MCP component

## Scope and invariants

- Keep this directory runnable independently of parent repository configuration and scripts. Rust extraction changes must be deliberate and regression-tested.
- Implement all runtime processing in Rust; do not introduce shell subprocesses or Python dependencies.
- Preserve `Title - Author(s) (YYYY|NA) [ISBN|NA].ext`, final author separator, legitimate title-internal `by`, explicit editions and volumes, ISBN checksums and format-specific identifiers.
- Preserve sibling `Originals/`, failure handling, no spurious collision suffix and supported PDF/EPUB/MOBI/CHM behavior.
- Default to preview; never mutate source publications during preview. Require explicit `apply=true` for real operations. Never overwrite unrelated existing publications or archives.
- MCP stdout is exclusively newline-delimited JSON-RPC. Route diagnostics to logs, not protocol stdout. Report incomplete/failed operations accurately.
- Validate runtime overrides before executing; never interpolate arbitrary user text into executable shell syntax. Redact credentials in responses and do not commit local config.
- Do not stop or restart shared Ollama instances. Do not change Hermes configuration without explicit authorization.

## Verification

Run `cargo fmt --check`, `cargo test --locked`, Bash syntax checks and `git diff --check`. Exercise initialization, tool discovery, configuration override/reset, malformed requests, inventory exclusions, preview safety, actual archive/rename on isolated fixtures, and failure reporting. Use mock endpoints for reproducible tests; clearly distinguish live Ollama verification from mock validation.

Update README, walkthrough and release notes whenever tool schemas, dependencies, configuration or behavior change. Keep Cargo.lock tracked. Never commit target, local configuration, logs or publication fixtures containing private content.