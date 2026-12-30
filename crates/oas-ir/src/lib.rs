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

/// Parse a spec from a string. `strict` makes duplicate explicit
/// operationIds hard errors (used by `validate`); non-strict mode
/// suffixes them with a warning (used by `generate`). `allOf` property
/// conflicts resolve later-wins with a warning in both modes, matching
/// the override semantics real-world specs rely on.
pub fn parse_str(input: &str, fmt: InputFormat, strict: bool) -> Result<Document> {
    let root: Value = match fmt {
        InputFormat::Json => serde_json::from_str(input).map_err(|e| Error::Parse {
            fmt: fmt.name().into(),
            message: e.to_string(),
        })?,
        InputFormat::Yaml => {
            let yaml: YamlVal = serde_yaml_ng::from_str(input).map_err(|e| Error::Parse {
                fmt: fmt.name().into(),
                message: e.to_string(),
            })?;
            yaml_to_json(yaml)
        }
    };
    document_from_value(root, strict)
}

/// YAML value tree with a permissive number visitor: integers beyond
/// u64 (seen in real specs, e.g. a `maximum` near 2^64) fold to f64
/// instead of failing the whole parse. `serde_yaml_ng::Value` and
/// `serde_json::Value` both reject such literals at the visitor level.
#[derive(Debug)]
enum YamlVal {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Seq(Vec<YamlVal>),
    Map(Vec<(YamlVal, YamlVal)>),
}

impl<'de> serde::Deserialize<'de> for YamlVal {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = YamlVal;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any YAML value")
            }
            fn visit_bool<E>(self, v: bool) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::Bool(v))
            }
            fn visit_i64<E>(self, v: i64) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::I64(v))
            }
            fn visit_i128<E>(self, v: i128) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::F64(v as f64))
            }
            fn visit_u64<E>(self, v: u64) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::U64(v))
            }
            fn visit_u128<E>(self, v: u128) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::F64(v as f64))
            }
            fn visit_f64<E>(self, v: f64) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::F64(v))
            }
            fn visit_str<E>(self, v: &str) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::Str(v.to_string()))
            }
            fn visit_string<E>(self, v: String) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::Str(v))
            }
            fn visit_none<E>(self) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::Null)
            }
            fn visit_unit<E>(self) -> std::result::Result<YamlVal, E> {
                Ok(YamlVal::Null)
            }
            fn visit_some<D>(self, d: D) -> std::result::Result<YamlVal, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                <YamlVal as serde::Deserialize>::deserialize(d)
            }
            fn visit_seq<A>(self, mut seq: A) -> std::result::Result<YamlVal, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let mut out = Vec::new();
                while let Some(elem) = seq.next_element::<YamlVal>()? {
                    out.push(elem);
                }
                Ok(YamlVal::Seq(out))
            }
            fn visit_map<A>(self, mut map: A) -> std::result::Result<YamlVal, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut out = Vec::new();
                while let Some((k, v)) = map.next_entry::<YamlVal, YamlVal>()? {
                    out.push((k, v));
                }
                Ok(YamlVal::Map(out))
            }
        }
        deserializer.deserialize_any(V)
    }
}

fn yaml_to_json(v: YamlVal) -> Value {
    match v {
        YamlVal::Null => Value::Null,
        YamlVal::Bool(b) => Value::Bool(b),
        YamlVal::I64(i) => Value::Number(i.into()),
        YamlVal::U64(u) => Value::Number(u.into()),
        YamlVal::F64(f) => serde_json::Number::from_f64(f).map_or(Value::Null, Value::Number),
        YamlVal::Str(s) => Value::String(s),
        YamlVal::Seq(items) => Value::Array(items.into_iter().map(yaml_to_json).collect()),
        YamlVal::Map(map) => {
            let mut out = serde_json::Map::new();
            for (k, val) in map {
                let key = match &k {
                    YamlVal::Str(s) => s.clone(),
                    YamlVal::Bool(b) => b.to_string(),
                    YamlVal::I64(i) => i.to_string(),
                    YamlVal::U64(u) => u.to_string(),
                    YamlVal::F64(f) => f.to_string(),
                    _ => continue,
                };
                out.insert(key, yaml_to_json(val));
            }
            Value::Object(out)
        }
    }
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
