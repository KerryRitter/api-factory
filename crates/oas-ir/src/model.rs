//! Normalized, resolved intermediate representation (IR) for OpenAPI 3.0/3.1.
//!
//! Generators consume only these types: `$ref`s are already resolved to
//! schema-definition indices, `allOf` object merges are already applied,
//! 3.0 `nullable:true` and 3.1 null-types are already folded into
//! `nullable` flags, and every structural inline schema (object, enum,
//! union, array-of-object) has been given a deterministic minted name.

use indexmap::IndexMap;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SpecVersion {
    V30,
    V31,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Info {
    pub title: String,
    pub version: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Server {
    pub url: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tag {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Document {
    pub version: SpecVersion,
    pub info: Info,
    pub servers: Vec<Server>,
    pub tags: Vec<Tag>,
    pub security_schemes: IndexMap<String, SecurityScheme>,
    /// Document-level security requirement (OR of ANDs of scheme names).
    pub global_security: Vec<Vec<String>>,
    pub schemas: Vec<SchemaDef>,
    pub operations: Vec<Operation>,
    pub warnings: Vec<String>,
}

impl Document {
    pub fn schema(&self, index: usize) -> &SchemaDef {
        &self.schemas[index]
    }
    pub fn node(&self, index: usize) -> &SchemaNode {
        &self.schemas[index].node
    }
    /// Base server URL with `{var}` templates left intact.
    pub fn base_url(&self) -> String {
        self.servers
            .first()
            .map(|s| s.url.trim_end_matches('/').to_string())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SchemaDef {
    /// Sanitized, deduplicated PascalCase type name.
    pub name: String,
    /// JSON Pointer the schema was defined at (or minted from).
    pub pointer: String,
    pub node: SchemaNode,
    /// True when this definition (transitively) references itself.
    pub recursive: bool,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum SchemaNode {
    /// Reference to `schemas[index]`.
    Ref {
        index: usize,
        nullable: bool,
    },
    Primitive {
        kind: PrimKind,
        format: String,
        nullable: bool,
    },
    Array {
        items: Box<SchemaNode>,
        nullable: bool,
    },
    Object {
        props: Vec<Property>,
        additional: AdditionalProps,
        nullable: bool,
    },
    Enum {
        value_ty: PrimKind,
        format: String,
        values: Vec<EnumValue>,
        nullable: bool,
    },
    Union {
        kind: UnionKind,
        variants: Vec<SchemaNode>,
        discriminator: Option<String>,
        nullable: bool,
    },
    FreeForm {
        nullable: bool,
    },
}

impl SchemaNode {
    pub fn nullable(&self) -> bool {
        match self {
            SchemaNode::Ref { nullable, .. }
            | SchemaNode::Primitive { nullable, .. }
            | SchemaNode::Array { nullable, .. }
            | SchemaNode::Object { nullable, .. }
            | SchemaNode::Enum { nullable, .. }
            | SchemaNode::Union { nullable, .. }
            | SchemaNode::FreeForm { nullable } => *nullable,
        }
    }
    pub fn with_nullable(mut self, nullable: bool) -> Self {
        match &mut self {
            SchemaNode::Ref { nullable: n, .. }
            | SchemaNode::Primitive { nullable: n, .. }
            | SchemaNode::Array { nullable: n, .. }
            | SchemaNode::Object { nullable: n, .. }
            | SchemaNode::Enum { nullable: n, .. }
            | SchemaNode::Union { nullable: n, .. }
            | SchemaNode::FreeForm { nullable: n } => *n = nullable,
        }
        self
    }
    /// Collect every referenced schema-definition index reachable through
    /// this node (one level; does not follow into definitions).
    pub fn ref_targets(&self, out: &mut Vec<usize>) {
        match self {
            SchemaNode::Ref { index, .. } => out.push(*index),
            SchemaNode::Array { items, .. } => items.ref_targets(out),
            SchemaNode::Object {
                props, additional, ..
            } => {
                for p in props {
                    p.schema.ref_targets(out);
                }
                if let AdditionalProps::Typed(s) = additional {
                    s.ref_targets(out);
                }
            }
            SchemaNode::Union { variants, .. } => {
                for v in variants {
                    v.ref_targets(out);
                }
            }
            SchemaNode::Primitive { .. }
            | SchemaNode::Enum { .. }
            | SchemaNode::FreeForm { .. } => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PrimKind {
    String,
    Int,
    Float,
    Bool,
    Any,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum AdditionalProps {
    /// `additionalProperties: false`
    Forbidden,
    /// `additionalProperties: true` or `{}` (free-form map values).
    FreeForm,
    /// `additionalProperties: {schema}`.
    Typed(Box<SchemaNode>),
    /// Absent: no index signature modelled.
    None,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Property {
    /// Original property name as in the spec.
    pub name: String,
    pub schema: SchemaNode,
    pub required: bool,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EnumValue {
    /// Raw JSON value (string / number / bool).
    pub raw: serde_json::Value,
    /// Sanitized variant name (PascalCase, deduplicated within the enum).
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum UnionKind {
    OneOf,
    AnyOf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ParamLocation {
    Path,
    Query,
    Header,
    Cookie,
}

#[derive(Debug, Clone, Serialize)]
pub struct Parameter {
    pub name: String,
    pub location: ParamLocation,
    pub required: bool,
    pub schema: SchemaNode,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestBody {
    pub required: bool,
    pub description: String,
    /// All media types in spec order; generators pick deterministically.
    pub content: Vec<(String, SchemaNode)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Response {
    /// HTTP status code, or `None` for `default`.
    pub status: Option<u16>,
    pub description: String,
    pub content: Vec<(String, SchemaNode)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
    Trace,
}

impl Method {
    pub fn as_str(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
            Method::Options => "OPTIONS",
            Method::Trace => "TRACE",
        }
    }
    pub fn order(&self) -> u8 {
        match self {
            Method::Get => 0,
            Method::Post => 1,
            Method::Put => 2,
            Method::Patch => 3,
            Method::Delete => 4,
            Method::Head => 5,
            Method::Options => 6,
            Method::Trace => 7,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Operation {
    pub operation_id: String,
    pub method: Method,
    /// Raw path template, e.g. `/pet/{petId}`.
    pub path: String,
    pub params: Vec<Parameter>,
    pub request_body: Option<RequestBody>,
    pub responses: Vec<Response>,
    /// `None` = inherit document security; `Some(vec![])` = explicitly none.
    pub security: Option<Vec<Vec<String>>>,
    pub tags: Vec<String>,
    pub summary: String,
    pub description: String,
    pub deprecated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum SecurityScheme {
    HttpBearer {
        format: String,
    },
    HttpBasic,
    ApiKey {
        place: ParamLocation,
        name: String,
    },
    /// OAuth2 / OpenID Connect: parsed and preserved; generators treat as
    /// a bearer token supplied via configuration.
    OAuth2,
    OpenIdConnect,
}
