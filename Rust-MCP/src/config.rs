//! Configuration defaults, validated overrides and credential-safe reporting.

use serde_json::{Map, Value};
use std::{fs, path::Path};

// Validated configuration shared by extraction, inference and workflow modules.
pub type Settings = Map<String, Value>;

// Load portable defaults embedded at compile time; no parent configuration is required.
pub fn defaults() -> Settings {
    serde_json::from_str(include_str!("../config.defaults.json")).expect("valid bundled defaults")
}

// Apply overrides to a copy so an invalid setting cannot partially modify the session.
pub fn merge(base: &Settings, overrides: &Value) -> Result<Settings, String> {
    let mut next = base.clone();
    let patch = overrides.as_object().ok_or("settings must be an object")?;
    for (key, value) in patch {
        let original = base
            .get(key)
            .ok_or_else(|| format!("unknown setting: {key}"))?;
        if original.is_string() != value.is_string()
            || original.is_boolean() != value.is_boolean()
            || original.is_number() != value.is_number()
        {
            return Err(format!("incorrect type for {key}"));
        }
        if let Some(s) = value.as_str()
            && s.chars().any(char::is_control)
        {
            return Err(format!("control characters in {key}"));
        }
        next.insert(key.clone(), value.clone());
    }
    validate(&next)?;
    Ok(next)
}

// Enforce numeric ranges, compatible limits and required settings before processing files.
pub fn validate(c: &Settings) -> Result<(), String> {
    for (key, value) in c {
        if value.is_number()
            && !matches!(
                key.as_str(),
                "LLM_TEMPERATURE"
                    | "API_RETRY_DELAY_SECONDS"
                    | "API_RETRY_MAX_DELAY_SECONDS"
                    | "MULTIMODAL_NONWHITE_FRACTION"
            )
        {
            let n = value
                .as_u64()
                .ok_or_else(|| format!("{key} must be an unsigned integer"))?;
            if n > i32::MAX as u64
                || (n == 0
                    && !matches!(
                        key.as_str(),
                        "LLM_HEAD_LINES"
                            | "LLM_TAIL_LINES"
                            | "LLM_METADATA_LINES"
                            | "LLM_EXPECTED_CONTEXT_TOKENS"
                    ))
            {
                return Err(format!("{key} out of range"));
            }
        }
    }
    // Individual values are valid; now enforce relationships between dependent settings.
    let n = |key: &str| c[key].as_f64().unwrap();
    if !(0.0..=2.0).contains(&n("LLM_TEMPERATURE"))
        || !(0.0..=1.0).contains(&n("MULTIMODAL_NONWHITE_FRACTION"))
        || n("API_RETRY_DELAY_SECONDS") < 0.0
        || n("API_RETRY_DELAY_SECONDS") > n("API_RETRY_MAX_DELAY_SECONDS")
        || n("API_RETRY_MAX_DELAY_SECONDS") > 60.0
    {
        return Err("invalid temperature, image threshold or retry delays".into());
    }
    if n("LLM_MAX_OUTPUT_TOKENS") < n("LLM_MAX_TOKENS")
        || n("MULTIMODAL_INITIAL_IMAGES") > n("MULTIMODAL_MAX_IMAGES")
    {
        return Err("initial limit exceeds maximum".into());
    }
    if !matches!(
        c["LLM_RESPONSE_FORMAT"].as_str(),
        Some("json_schema" | "json_object" | "text")
    ) {
        return Err("invalid response format".into());
    }
    let endpoint = c["API_ENDPOINT"].as_str().unwrap();
    if !(endpoint.starts_with("http://") || endpoint.starts_with("https://"))
        || endpoint.contains(char::is_whitespace)
    {
        return Err("API_ENDPOINT must be an HTTP(S) URL".into());
    }
    if c["MODEL"].as_str().unwrap().trim().is_empty()
        || c["PROJ_DIR"].as_str().unwrap().trim().is_empty()
    {
        return Err("MODEL and PROJ_DIR cannot be empty".into());
    }
    let seed = c["LLM_SEED"].as_str().unwrap();
    if !seed.is_empty() && seed.parse::<i64>().is_err() {
        return Err("LLM_SEED must be an integer string or empty".into());
    }
    Ok(())
}

// Layer optional local configuration over the compiled defaults.
pub fn load(root: &Path) -> Result<Settings, String> {
    let base = defaults();
    let path = root.join("config.json");
    match fs::read_to_string(path) {
        Ok(s) => merge(&base, &serde_json::from_str(&s).map_err(|e| e.to_string())?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(base),
        Err(e) => Err(e.to_string()),
    }
}

// Return configuration suitable for MCP clients without exposing API credentials.
pub fn redacted(c: &Settings) -> Value {
    let mut safe = c.clone();
    safe.insert(
        "API_KEY".into(),
        Value::String(
            if c["API_KEY"].as_str() == Some("") {
                ""
            } else {
                "[REDACTED]"
            }
            .into(),
        ),
    );
    Value::Object(safe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn atomic_validation() {
        let c = defaults();
        assert!(validate(&c).is_ok());
        assert!(merge(&c, &json!({"BOGUS": true})).is_err());
        assert!(merge(&c, &json!({"LLM_MAX_TOKENS": 9000})).is_err());
        assert!(merge(&c, &json!({"API_TIMEOUT_SECONDS": 1.5})).is_err());
        assert!(merge(&c, &json!({"MODEL": "different"})).is_ok());
    }
}
