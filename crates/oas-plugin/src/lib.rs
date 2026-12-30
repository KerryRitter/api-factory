//! `oas-plugin`: the pluggable generator interface for `oas-gen`.
//!
//! A [`Generator`] turns a resolved [`oas_ir::Document`] into a list of
//! [`GeneratedFile`]s. Generation is pure (no IO) so it is unit-testable
//! without a filesystem; the CLI alone writes files. External whole-file
//! template overrides (MiniJinja) are applied by
//! [`apply_template_overrides`] after a generator runs.

use oas_ir::{Document, Operation, Response};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PluginError {
    #[error("unknown generator '{0}'")]
    UnknownGenerator(String),
    #[error("duplicate generator registration '{0}'")]
    DuplicateGenerator(String),
    #[error("unknown option '{key}' (valid options: {valid})")]
    UnknownOption { key: String, valid: String },
    #[error("invalid value '{value}' for option '{key}' (expected {expected})")]
    InvalidOptionValue {
        key: String,
        value: String,
        expected: String,
    },
    #[error("template error: {0}")]
    Template(String),
    #[error("io error: {0}")]
    Io(String),
    #[error("code generation error: {0}")]
    Codegen(String),
}

pub type Result<T> = std::result::Result<T, PluginError>;

#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedFile {
    /// Relative path with forward slashes, e.g. `src/models/Pet.ts`.
    pub path: String,
    pub contents: String,
}

impl GeneratedFile {
    pub fn new(path: impl Into<String>, contents: impl Into<String>) -> Result<Self> {
        let path = path.into();
        if path.starts_with('/') || path.split('/').any(|seg| seg == ".." || seg.is_empty()) {
            return Err(PluginError::Codegen(format!(
                "invalid generated file path '{path}'"
            )));
        }
        Ok(Self {
            path,
            contents: contents.into(),
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum OptionType {
    Str,
    Bool,
    Int,
    Enum(Vec<String>),
}

impl OptionType {
    pub fn describe(&self) -> String {
        match self {
            OptionType::Str => "string".to_string(),
            OptionType::Bool => "bool".to_string(),
            OptionType::Int => "integer".to_string(),
            OptionType::Enum(vals) => format!("one of {}", vals.join("|")),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionSpec {
    pub name: String,
    pub ty: OptionType,
    pub default: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Options {
    pub values: BTreeMap<String, String>,
}

impl Options {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_defaults(specs: &[OptionSpec]) -> Self {
        let mut values = BTreeMap::new();
        for spec in specs {
            values.insert(spec.name.clone(), spec.default.clone());
        }
        Self { values }
    }
    pub fn merged(&self, over: &Options) -> Options {
        let mut values = self.values.clone();
        values.extend(over.values.iter().map(|(k, v)| (k.clone(), v.clone())));
        Options { values }
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }
    pub fn validate(&self, specs: &[OptionSpec]) -> Result<()> {
        let valid: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        for key in self.values.keys() {
            if !valid.contains(&key.as_str()) {
                return Err(PluginError::UnknownOption {
                    key: key.clone(),
                    valid: valid.join(", "),
                });
            }
        }
        for spec in specs {
            if let Some(value) = self.values.get(&spec.name) {
                match &spec.ty {
                    OptionType::Bool => {
                        if value.parse::<bool>().is_err() && value != "0" && value != "1" {
                            return Err(PluginError::InvalidOptionValue {
                                key: spec.name.clone(),
                                value: value.clone(),
                                expected: "bool".to_string(),
                            });
                        }
                    }
                    OptionType::Int => {
                        if value.parse::<i64>().is_err() {
                            return Err(PluginError::InvalidOptionValue {
                                key: spec.name.clone(),
                                value: value.clone(),
                                expected: "integer".to_string(),
                            });
                        }
                    }
                    OptionType::Enum(allowed) => {
                        if !allowed.contains(value) {
                            return Err(PluginError::InvalidOptionValue {
                                key: spec.name.clone(),
                                value: value.clone(),
                                expected: spec.ty.describe(),
                            });
                        }
                    }
                    OptionType::Str => {}
                }
            }
        }
        Ok(())
    }
    pub fn get_bool(&self, key: &str) -> bool {
        self.values
            .get(key)
            .is_some_and(|v| v == "true" || v == "1")
    }
}

pub trait Generator: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn default_options(&self) -> Vec<OptionSpec> {
        Vec::new()
    }
    fn aliases(&self) -> &[&str] {
        &[]
    }
    /// Generate files for `doc`. Implementations must return errors
    /// rather than panic on unusual-but-valid specs.
    fn generate(&self, doc: &Document, opts: &Options) -> Result<Vec<GeneratedFile>>;
}

#[derive(Default)]
pub struct GeneratorRegistry {
    generators: BTreeMap<String, Arc<dyn Generator>>,
    aliases: BTreeMap<String, String>,
}

impl GeneratorRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn register(&mut self, gen: Box<dyn Generator>) -> Result<()> {
        let name = gen.name().to_string();
        if self.generators.contains_key(&name) || self.aliases.contains_key(&name) {
            return Err(PluginError::DuplicateGenerator(name));
        }
        for alias in gen.aliases() {
            if self.generators.contains_key(*alias) || self.aliases.contains_key(*alias) {
                return Err(PluginError::DuplicateGenerator(alias.to_string()));
            }
        }
        for alias in gen.aliases() {
            self.aliases.insert(alias.to_string(), name.clone());
        }
        self.generators.insert(name, Arc::from(gen));
        Ok(())
    }
    pub fn get(&self, name: &str) -> Option<Arc<dyn Generator>> {
        if let Some(g) = self.generators.get(name) {
            return Some(g.clone());
        }
        let canonical = self.aliases.get(name)?;
        self.generators.get(canonical).cloned()
    }
    pub fn canonical_name(&self, name: &str) -> Option<String> {
        if self.generators.contains_key(name) {
            Some(name.to_string())
        } else {
            self.aliases.get(name).cloned()
        }
    }
    /// (name, description, aliases) sorted by canonical name.
    pub fn list(&self) -> Vec<(String, String, Vec<String>)> {
        self.generators
            .iter()
            .map(|(name, g)| {
                let aliases: Vec<String> = self
                    .aliases
                    .iter()
                    .filter(|(_, c)| *c == name)
                    .map(|(a, _)| a.clone())
                    .collect();
                (name.clone(), g.description().to_string(), aliases)
            })
            .collect()
    }
    pub fn is_empty(&self) -> bool {
        self.generators.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Shared helpers for generator implementations
// ---------------------------------------------------------------------------

pub fn pascal(s: &str) -> String {
    heck::ToUpperCamelCase::to_upper_camel_case(s)
}
pub fn camel(s: &str) -> String {
    heck::ToLowerCamelCase::to_lower_camel_case(s)
}
pub fn snake(s: &str) -> String {
    heck::ToSnakeCase::to_snake_case(s)
}
pub fn screaming(s: &str) -> String {
    heck::ToShoutySnakeCase::to_shouty_snake_case(s)
}
pub fn kebab(s: &str) -> String {
    heck::ToKebabCase::to_kebab_case(s)
}

pub const RUST_KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate",
    "do", "dyn", "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl",
    "in", "let", "loop", "macro", "match", "mod", "move", "mut", "override", "priv", "pub", "ref",
    "return", "self", "Self", "static", "struct", "super", "trait", "true", "try", "type",
    "typeof", "unsafe", "unsized", "use", "virtual", "where", "while", "yield",
];

/// Escape an identifier for Rust: snake_case, with `r#` raw prefix for
/// keywords and a suffix fallback for the idents that cannot be raw.
pub fn rust_ident(raw: &str) -> String {
    let base = snake(raw);
    let base = if base.is_empty() {
        "unnamed".to_string()
    } else if base.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("_{base}")
    } else {
        base
    };
    match base.as_str() {
        "self" | "Self" | "crate" | "super" => format!("{base}_"),
        kw if RUST_KEYWORDS.contains(&kw) => format!("r#{kw}"),
        _ => base,
    }
}

pub const TS_RESERVED: &[&str] = &[
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "let",
    "static",
    "yield",
    "async",
    "await",
    "of",
    "type",
    "interface",
    "namespace",
    "module",
    "declare",
    "abstract",
    "implements",
    "readonly",
    "string",
    "number",
    "boolean",
    "object",
    "any",
    "unknown",
    "never",
];

/// Escape a TypeScript type name: reserved words gain a `$` suffix.
pub fn ts_type_name(raw: &str) -> String {
    let base = pascal(raw);
    if TS_RESERVED.contains(&base.to_lowercase().as_str()) {
        format!("{base}$")
    } else {
        base
    }
}

/// Sanitize text for a doc comment: collapse newlines, strip characters
/// that could break out of the comment syntax of the target language.
pub fn doc_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        if !out.is_empty() {
            out.push(' ');
        }
        for c in line.chars() {
            if c.is_control() {
                out.push(' ');
            } else {
                out.push(c);
            }
        }
    }
    out.replace("*/", "* /")
}

/// JSON string literal for embedding in generated code.
pub fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Group operations by sanitized tag name (`Default` when untagged),
/// each group ordered by (path, canonical method order).
pub fn operations_by_tag(doc: &Document) -> BTreeMap<String, Vec<&Operation>> {
    let mut groups: BTreeMap<String, Vec<&Operation>> = BTreeMap::new();
    for op in &doc.operations {
        let tag = op
            .tags
            .first()
            .map(|t| oas_ir::sanitize_type_name(t))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "Default".to_string());
        groups.entry(tag).or_default().push(op);
    }
    for ops in groups.values_mut() {
        ops.sort_by(|a, b| {
            a.path
                .cmp(&b.path)
                .then_with(|| a.method.order().cmp(&b.method.order()))
        });
    }
    groups
}

/// The response a generated method should deserialize: prefer exact 200,
/// then the lowest other 2xx, then `default`, then the first declared.
pub fn preferred_response(
    op: &Operation,
) -> Option<(&Response, Option<(String, oas_ir::SchemaNode)>)> {
    let mut ranked: Vec<&Response> = op.responses.iter().collect();
    ranked.sort_by_key(|r| match r.status {
        Some(200) => 0,
        Some(s) if (200..300).contains(&s) => 1 + u32::from(s - 200),
        Some(_) => 1000,
        None => 2000,
    });
    let resp = ranked.first().copied()?;
    let content = resp.content.first().cloned();
    Some((resp, content))
}

/// The request-body schema a generated method should serialize: prefer
/// `application/json`, then any `+json` media type, then the first.
pub fn preferred_body(op: &Operation) -> Option<(String, oas_ir::SchemaNode)> {
    let body = op.request_body.as_ref()?;
    if body.content.is_empty() {
        return None;
    }
    for (media, node) in &body.content {
        if media == "application/json" {
            return Some((media.clone(), node.clone()));
        }
    }
    for (media, node) in &body.content {
        if media.ends_with("+json") {
            return Some((media.clone(), node.clone()));
        }
    }
    body.content.first().cloned()
}

/// Whether any scheme in the effective security requirement is satisfied
/// by a token the generated Configuration can hold (Phase-1 auth model).
pub fn effective_security<'a>(doc: &'a Document, op: &'a Operation) -> Vec<Vec<String>> {
    match &op.security {
        Some(req) => req.clone(),
        None => doc.global_security.clone(),
    }
}

// ---------------------------------------------------------------------------
// Whole-file MiniJinja template overrides
// ---------------------------------------------------------------------------

fn collect_template_files(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) -> Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| PluginError::Io(format!("{}: {e}", dir.display())))?
        .filter_map(|e| e.ok())
        .collect();
    entries.sort_by_key(|e| e.path());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_template_files(&path, base, out)?;
        } else if let Ok(contents) = std::fs::read_to_string(&path) {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, contents));
        }
    }
    Ok(())
}

/// Replace generated files whose relative path matches a file under
/// `dir` with that file rendered as a MiniJinja template. Context:
/// `{generator, options, schema_version: 1, ir}` plus case filters.
pub fn apply_template_overrides(
    files: Vec<GeneratedFile>,
    dir: &Path,
    doc: &Document,
    generator: &str,
    opts: &Options,
) -> Result<Vec<GeneratedFile>> {
    let mut templates = Vec::new();
    collect_template_files(dir, dir, &mut templates)?;
    let mut env = minijinja::Environment::new();
    env.add_filter("pascalCase", |s: String| pascal(&s));
    env.add_filter("camelCase", |s: String| camel(&s));
    env.add_filter("snakeCase", |s: String| snake(&s));
    env.add_filter("screamingSnakeCase", |s: String| screaming(&s));
    env.add_filter("kebabCase", |s: String| kebab(&s));
    let ir_value = serde_json::to_value(doc)
        .map_err(|e| PluginError::Template(format!("serializing IR context: {e}")))?;
    let mut matched = vec![false; templates.len()];
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let mut replaced = file.clone();
        for (i, (rel, template_src)) in templates.iter().enumerate() {
            if *rel == file.path {
                matched[i] = true;
                let name = format!("override_{i}");
                env.add_template_owned(name.clone(), template_src.clone())
                    .map_err(|e| PluginError::Template(format!("{rel}: {e}")))?;
                let tmpl = env
                    .get_template(&name)
                    .map_err(|e| PluginError::Template(format!("{rel}: {e}")))?;
                let ctx = minijinja::context! {
                    generator => generator,
                    options => opts.values.clone(),
                    schema_version => 1,
                    ir => ir_value.clone(),
                };
                let rendered = tmpl
                    .render(ctx)
                    .map_err(|e| PluginError::Template(format!("{rel}: {e}")))?;
                replaced = GeneratedFile {
                    path: file.path.clone(),
                    contents: rendered,
                };
                break;
            }
        }
        out.push(replaced);
    }
    for (i, (rel, _)) in templates.iter().enumerate() {
        if !matched[i] {
            eprintln!("warning: template '{rel}' does not match any generated file; ignored");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy;
    impl Generator for Dummy {
        fn name(&self) -> &str {
            "dummy"
        }
        fn description(&self) -> &str {
            "test generator"
        }
        fn aliases(&self) -> &[&str] {
            &["dum"]
        }
        fn generate(&self, _d: &Document, _o: &Options) -> Result<Vec<GeneratedFile>> {
            Ok(vec![])
        }
    }

    #[test]
    fn registry_alias_and_duplicate() {
        let mut reg = GeneratorRegistry::new();
        reg.register(Box::new(Dummy)).unwrap();
        assert!(reg.get("dum").is_some());
        assert_eq!(reg.canonical_name("dum"), Some("dummy".to_string()));
        assert!(reg.register(Box::new(Dummy)).is_err());
        assert_eq!(reg.list().len(), 1);
    }

    #[test]
    fn case_helpers() {
        assert_eq!(pascal("pet_store"), "PetStore");
        assert_eq!(camel("pet_store"), "petStore");
        assert_eq!(snake("PetStore"), "pet_store");
        assert_eq!(screaming("petStore"), "PET_STORE");
        assert_eq!(kebab("PetStore"), "pet-store");
    }

    #[test]
    fn rust_ident_escapes_keywords() {
        assert_eq!(rust_ident("type"), "r#type");
        assert_eq!(rust_ident("self"), "self_");
        assert_eq!(rust_ident("crate"), "crate_");
        assert_eq!(rust_ident("petId"), "pet_id");
        assert_eq!(rust_ident("match"), "r#match");
    }

    #[test]
    fn ts_type_name_escapes_reserved() {
        assert_eq!(ts_type_name("type"), "Type$");
        assert_eq!(ts_type_name("String"), "String$");
        assert_eq!(ts_type_name("Pet"), "Pet");
    }

    #[test]
    fn options_validation() {
        let specs = vec![OptionSpec {
            name: "flag".into(),
            ty: OptionType::Bool,
            default: "false".into(),
            description: String::new(),
        }];
        let mut opts = Options::new();
        opts.values.insert("nope".into(), "1".into());
        assert!(matches!(
            opts.validate(&specs),
            Err(PluginError::UnknownOption { .. })
        ));
        opts.values.clear();
        opts.values.insert("flag".into(), "maybe".into());
        assert!(matches!(
            opts.validate(&specs),
            Err(PluginError::InvalidOptionValue { .. })
        ));
    }

    #[test]
    fn generated_file_path_validation() {
        assert!(GeneratedFile::new("../evil.rs", "").is_err());
        assert!(GeneratedFile::new("/abs.rs", "").is_err());
        assert!(GeneratedFile::new("src/lib.rs", "").is_ok());
    }

    #[test]
    fn doc_text_neutralizes_comment_breakout() {
        let out = doc_text("a */ b\nsecond");
        assert!(!out.contains("*/"));
        assert!(!out.contains('\n'));
    }
}
