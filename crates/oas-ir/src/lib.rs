//! `oas-ir`: parses OpenAPI 3.0 / 3.1 (JSON or YAML) into a normalized,
//! fully resolved intermediate representation for code generators.
//!
//! Normalization performed here (so generators never re-parse raw specs):
//! - local `$ref` resolution, including recursive/circular references
//!   (represented as definition-index edges, never inlined infinitely)
//! - `allOf` object merging (conflicts are errors in strict mode)
//! - `oneOf` / `anyOf` unions preserved, single-variant unions collapsed
//! - 3.0 `nullable:true` and 3.1 null types folded into `nullable` flags
//! - enums, parameters (path/query/header/cookie), request bodies,
//!   responses per status code, and security schemes
//! - deterministic identifier sanitization + deduplication for type names

pub mod build;
pub mod model;

pub use build::{escape_pointer_segment, lookup_pointer, sanitize_type_name, Builder};
pub use model::*;

use serde_json::Value;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to parse {fmt} spec: {message}")]
    Parse { fmt: String, message: String },
    #[error("unsupported OpenAPI version '{0}' (only 3.0.x and 3.1.x are supported)")]
    UnsupportedVersion(String),
    #[error("unresolved $ref '{ref_}' referenced from '{from}'")]
    UnresolvedRef { ref_: String, from: String },
    #[error("unsupported $ref '{ref_}' referenced from '{from}' (only local fragment refs are supported)")]
    UnsupportedRef { ref_: String, from: String },
    #[error("circular pure-alias $ref chain: {chain}")]
    CircularAlias { chain: String },
    #[error("duplicate operationId '{0}'")]
    DuplicateOperationId(String),
    #[error("invalid spec at {pointer}: {msg}")]
    InvalidSpec { pointer: String, msg: String },
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    Json,
    Yaml,
}

impl InputFormat {
    pub fn from_path(path: &Path) -> Self {
        match path.extension().and_then(|e| e.to_str()) {
            Some("json") => InputFormat::Json,
            Some("yaml") | Some("yml") => InputFormat::Yaml,
            _ => InputFormat::Yaml,
        }
    }
    fn name(&self) -> &'static str {
        match self {
            InputFormat::Json => "JSON",
            InputFormat::Yaml => "YAML",
        }
    }
}

/// Parse a spec from a string. `strict` makes `allOf` property conflicts
/// and duplicate explicit operationIds hard errors (used by `validate`);
/// non-strict mode warns and continues (used by `generate`).
pub fn parse_str(input: &str, fmt: InputFormat, strict: bool) -> Result<Document> {
    let root: Value = match fmt {
        InputFormat::Json => serde_json::from_str(input).map_err(|e| Error::Parse {
            fmt: fmt.name().into(),
            message: e.to_string(),
        })?,
        InputFormat::Yaml => serde_yaml_ng::from_str::<Value>(input).map_err(|e| Error::Parse {
            fmt: fmt.name().into(),
            message: e.to_string(),
        })?,
    };
    document_from_value(root, strict)
}

pub fn parse_file(path: &Path, strict: bool) -> Result<Document> {
    let input = std::fs::read_to_string(path).map_err(|e| Error::Parse {
        fmt: "file".into(),
        message: format!("{}: {e}", path.display()),
    })?;
    // Sniff JSON by extension or leading brace, YAML otherwise.
    let fmt = if path.extension().and_then(|e| e.to_str()) == Some("json")
        || input.trim_start().starts_with('{')
    {
        InputFormat::Json
    } else {
        InputFormat::Yaml
    };
    parse_str(&input, fmt, strict)
}

pub fn document_from_value(root: Value, strict: bool) -> Result<Document> {
    let version_str = root
        .get("openapi")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let version = if let Some(rest) = version_str.strip_prefix("3.0") {
        let _ = rest;
        SpecVersion::V30
    } else if version_str.starts_with("3.1") {
        SpecVersion::V31
    } else {
        return Err(Error::UnsupportedVersion(version_str));
    };
    Builder::new(root, version, strict).finish()
}

#[cfg(test)]
mod tests;
