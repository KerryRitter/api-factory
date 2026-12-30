//! Two-pass IR builder: registers every component schema up front (so
//! `$ref`s resolve by pointer in O(1)), then builds definition bodies
//! through a worklist so circular references become `Ref` edges instead
//! of infinite recursion.

use indexmap::IndexMap;
use serde_json::Value;

use crate::model::*;
use crate::{Error, Result};

pub fn escape_pointer_segment(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

pub fn unescape_pointer_segment(seg: &str) -> String {
    seg.replace("~1", "/").replace("~0", "~")
}

/// Navigate a local JSON Pointer (`#/a/b`) in a document value.
pub fn lookup_pointer<'a>(root: &'a Value, pointer: &str) -> Option<&'a Value> {
    let path = pointer.strip_prefix('#')?;
    if path.is_empty() {
        return Some(root);
    }
    let mut cur = root;
    for raw_seg in path.split('/').skip(1) {
        let seg = unescape_pointer_segment(raw_seg);
        cur = match cur {
            Value::Object(map) => map.get(&seg)?,
            Value::Array(items) => {
                let idx: usize = seg.parse().ok()?;
                items.get(idx)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

/// PascalCase a name for use as a type identifier base: split on
/// non-alphanumerics, capitalize each token's first character.
pub fn sanitize_type_name(raw: &str) -> String {
    let mut out = String::new();
    for token in raw.split(|c: char| !c.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let mut chars = token.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    if out.is_empty() {
        out.push_str("Unnamed");
    }
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out = format!("N{out}");
    }
    out
}

fn get_str<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}
fn get_bool(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub struct Builder {
    root: Value,
    version: SpecVersion,
    defs: Vec<SchemaDef>,
    raws: Vec<Value>,
    by_pointer: IndexMap<String, usize>,
    built: Vec<bool>,
    building: Vec<bool>,
    warnings: Vec<String>,
    strict: bool,
}

impl Builder {
    pub fn new(root: Value, version: SpecVersion, strict: bool) -> Self {
        Self {
            root,
            version,
            defs: Vec::new(),
            raws: Vec::new(),
            by_pointer: IndexMap::new(),
            built: Vec::new(),
            building: Vec::new(),
            warnings: Vec::new(),
            strict,
        }
    }

    fn warn(&mut self, msg: String) {
        self.warnings.push(msg);
    }

    fn dedup_name(&self, base: &str) -> String {
        let mut candidate = base.to_string();
        let mut n = 2;
        while self.defs.iter().any(|d| d.name == candidate) {
            candidate = format!("{base}_{n}");
            n += 1;
        }
        candidate
    }

    fn mint(&mut self, suggested: &str, raw: Value, pointer: String) -> usize {
        let name = self.dedup_name(&sanitize_type_name(suggested));
        let idx = self.defs.len();
        self.defs.push(SchemaDef {
            name,
            pointer,
            node: SchemaNode::FreeForm { nullable: false },
            recursive: false,
            description: get_str(&raw, "description").unwrap_or("").to_string(),
            deprecated: get_bool(&raw, "deprecated"),
        });
        self.raws.push(raw);
        self.built.push(false);
        self.building.push(false);
        idx
    }

    fn nullable_of(&self, raw: &Value) -> bool {
        match self.version {
            SpecVersion::V30 => get_bool(raw, "nullable"),
            SpecVersion::V31 => match raw.get("type") {
                Some(Value::Array(types)) => types.iter().any(|t| t.as_str() == Some("null")),
                _ => false,
            },
        }
    }

    /// Resolve a `$ref` string to a canonical local pointer.
    fn resolve_ref(&self, refstr: &str, from: &str) -> Result<String> {
        if let Some(rest) = refstr.strip_prefix('#') {
            if rest.is_empty() || rest.starts_with('/') {
                return Ok(refstr.to_string());
            }
            return Err(Error::UnsupportedRef {
                ref_: refstr.to_string(),
                from: from.to_string(),
            });
        }
        Err(Error::UnsupportedRef {
            ref_: refstr.to_string(),
            from: from.to_string(),
        })
    }

    fn register_components(&mut self) {
        let Some(schemas) = self
            .root
            .get("components")
            .and_then(|c| c.get("schemas"))
            .and_then(Value::as_object)
            .cloned()
        else {
            return;
        };
        for (key, raw) in &schemas {
            let pointer = format!("#/components/schemas/{}", escape_pointer_segment(key));
            let idx = self.mint(key, raw.clone(), pointer.clone());
            self.by_pointer.insert(pointer, idx);
        }
    }

    fn build_all_defs(&mut self) -> Result<()> {
        let mut i = 0;
        while i < self.defs.len() {
            self.build_def(i)?;
            i += 1;
        }
        Ok(())
    }

    fn build_def(&mut self, idx: usize) -> Result<()> {
        if self.built[idx] || self.building[idx] {
            return Ok(());
        }
        self.building[idx] = true;
        let raw = self.raws[idx].clone();
        let name = self.defs[idx].name.clone();
        let description = self.defs[idx].description.clone();
        let node = self.node_body(&raw, &name, Some(idx))?;
        self.defs[idx].node = node;
        if !description.is_empty() && self.defs[idx].description.is_empty() {
            self.defs[idx].description = description;
        }
        self.building[idx] = false;
        self.built[idx] = true;
        Ok(())
    }

    /// Build a schema node for `raw`. Structural results found at a use
    /// site are minted as new definitions and returned as `Ref`; when
    /// `own` is set the caller is filling that definition directly.
    fn build_schema(&mut self, raw: &Value, suggested: &str) -> Result<SchemaNode> {
        if let Some(refstr) = get_str(raw, "$ref") {
            let canonical = self.resolve_ref(refstr, suggested)?;
            let Some(&idx) = self.by_pointer.get(&canonical) else {
                return Err(Error::UnresolvedRef {
                    ref_: refstr.to_string(),
                    from: suggested.to_string(),
                });
            };
            let nullable = self.nullable_of(raw);
            return Ok(SchemaNode::Ref {
                index: idx,
                nullable,
            });
        }
        self.node_body(raw, suggested, None)
    }

    fn node_body(
        &mut self,
        raw: &Value,
        suggested: &str,
        own: Option<usize>,
    ) -> Result<SchemaNode> {
        // $ref (only reached when filling a component definition directly)
        if let Some(refstr) = get_str(raw, "$ref") {
            let canonical = self.resolve_ref(refstr, suggested)?;
            let Some(&target) = self.by_pointer.get(&canonical) else {
                return Err(Error::UnresolvedRef {
                    ref_: refstr.to_string(),
                    from: suggested.to_string(),
                });
            };
            let nullable = self.nullable_of(raw);
            return Ok(SchemaNode::Ref {
                index: target,
                nullable,
            });
        }
        if let Some(allof) = raw.get("allOf").and_then(Value::as_array) {
            return self.build_all_of(raw, allof, suggested, own);
        }
        if let Some(oneof) = raw.get("oneOf").and_then(Value::as_array) {
            return self.build_union(raw, oneof, UnionKind::OneOf, suggested, own);
        }
        if let Some(anyof) = raw.get("anyOf").and_then(Value::as_array) {
            return self.build_union(raw, anyof, UnionKind::AnyOf, suggested, own);
        }
        let nullable = self.nullable_of(raw);
        if let Some(enum_vals) = raw.get("enum").and_then(Value::as_array) {
            let node = self.build_enum(raw, enum_vals, nullable);
            return Ok(match own {
                Some(_) => node,
                None => {
                    let idx = self.mint(suggested, raw.clone(), format!("#/inline/{suggested}"));
                    self.defs[idx].node = node;
                    self.built[idx] = true;
                    SchemaNode::Ref {
                        index: idx,
                        nullable: false,
                    }
                }
            });
        }
        if let Some(const_val) = raw.get("const") {
            let nullable = nullable || const_val.is_null();
            let kind = match const_val {
                Value::String(_) => PrimKind::String,
                Value::Number(_) => PrimKind::Int,
                Value::Bool(_) => PrimKind::Bool,
                _ => PrimKind::Any,
            };
            return Ok(SchemaNode::Primitive {
                kind,
                format: String::new(),
                nullable,
            });
        }
        // Multi-type arrays (3.1): strip null, collapse or union.
        if let Some(Value::Array(types)) = raw.get("type") {
            let non_null: Vec<&str> = types
                .iter()
                .filter_map(Value::as_str)
                .filter(|t| *t != "null")
                .collect();
            if non_null.len() > 1 {
                let mut variants = Vec::new();
                for t in &non_null {
                    let mut synth = serde_json::Map::new();
                    synth.insert("type".into(), Value::String((*t).to_string()));
                    if let Some(f) = raw.get("format") {
                        synth.insert("format".into(), f.clone());
                    }
                    let n = self.build_schema(&Value::Object(synth), suggested)?;
                    variants.push(n);
                }
                let node = SchemaNode::Union {
                    kind: UnionKind::AnyOf,
                    variants,
                    discriminator: None,
                    nullable,
                };
                return Ok(self.wrap_structural(node, raw, suggested, own));
            }
            if non_null.is_empty() {
                return Ok(SchemaNode::FreeForm { nullable: true });
            }
            // single type: fall through with that type
            return self.build_typed(raw, non_null[0], suggested, own, nullable);
        }
        match get_str(raw, "type") {
            Some(t) => self.build_typed(raw, t, suggested, own, nullable),
            None => {
                if raw.get("properties").is_some() || raw.get("additionalProperties").is_some() {
                    self.build_typed(raw, "object", suggested, own, nullable)
                } else if raw.get("items").is_some() {
                    self.build_typed(raw, "array", suggested, own, nullable)
                } else {
                    Ok(SchemaNode::FreeForm { nullable })
                }
            }
        }
    }

    fn wrap_structural(
        &mut self,
        node: SchemaNode,
        raw: &Value,
        suggested: &str,
        own: Option<usize>,
    ) -> SchemaNode {
        match own {
            Some(_) => node,
            None => {
                let nullable = node.nullable();
                let idx = self.mint(suggested, raw.clone(), format!("#/inline/{suggested}"));
                self.defs[idx].node = node;
                self.built[idx] = true;
                SchemaNode::Ref {
                    index: idx,
                    nullable,
                }
            }
        }
    }

    fn build_typed(
        &mut self,
        raw: &Value,
        type_name: &str,
        suggested: &str,
        own: Option<usize>,
        nullable: bool,
    ) -> Result<SchemaNode> {
        let format = get_str(raw, "format").unwrap_or("").to_string();
        match type_name {
            "object" => {
                let node = self.build_object(raw, suggested, nullable)?;
                Ok(self.wrap_structural(node, raw, suggested, own))
            }
            "array" => {
                let items = match raw.get("items") {
                    Some(item_raw) => {
                        let item_name = format!("{suggested}Item");
                        self.build_schema(item_raw, &item_name)?
                    }
                    None => {
                        if raw.get("prefixItems").is_some() {
                            self.warn(format!(
                                "{suggested}: prefixItems tuples degrade to free-form array"
                            ));
                        }
                        SchemaNode::FreeForm { nullable: false }
                    }
                };
                let node = SchemaNode::Array {
                    items: Box::new(items),
                    nullable,
                };
                // Arrays of structural items are minted; primitive arrays inline.
                let structural = matches!(&node, SchemaNode::Array { items, .. } if matches!(**items, SchemaNode::Ref{..}));
                if structural {
                    Ok(self.wrap_structural(node, raw, suggested, own))
                } else {
                    Ok(node)
                }
            }
            "string" => Ok(SchemaNode::Primitive {
                kind: PrimKind::String,
                format,
                nullable,
            }),
            "integer" => Ok(SchemaNode::Primitive {
                kind: PrimKind::Int,
                format,
                nullable,
            }),
            "number" => Ok(SchemaNode::Primitive {
                kind: PrimKind::Float,
                format,
                nullable,
            }),
            "boolean" => Ok(SchemaNode::Primitive {
                kind: PrimKind::Bool,
                format,
                nullable,
            }),
            "null" => Ok(SchemaNode::FreeForm { nullable: true }),
            other => {
                self.warn(format!(
                    "{suggested}: unknown type '{other}' treated as free-form"
                ));
                Ok(SchemaNode::FreeForm { nullable })
            }
        }
    }

    fn build_object(&mut self, raw: &Value, suggested: &str, nullable: bool) -> Result<SchemaNode> {
        let required: Vec<String> = raw
            .get("required")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let mut props = Vec::new();
        if let Some(pmap) = raw.get("properties").and_then(Value::as_object) {
            for (pname, praw) in pmap {
                let pname_suggested = format!("{suggested}{}", sanitize_type_name(pname));
                let schema = self.build_schema(praw, &pname_suggested)?;
                props.push(Property {
                    name: pname.clone(),
                    schema,
                    required: required.iter().any(|r| r == pname),
                    description: get_str(praw, "description").unwrap_or("").to_string(),
                    deprecated: get_bool(praw, "deprecated"),
                });
            }
        }
        let additional = match raw.get("additionalProperties") {
            None => {
                if props.is_empty() {
                    AdditionalProps::FreeForm
                } else {
                    AdditionalProps::None
                }
            }
            Some(Value::Bool(false)) => AdditionalProps::Forbidden,
            Some(Value::Bool(true)) => AdditionalProps::FreeForm,
            Some(other) => {
                let node = self.build_schema(other, &format!("{suggested}Additional"))?;
                if matches!(node, SchemaNode::FreeForm { .. }) {
                    AdditionalProps::FreeForm
                } else {
                    AdditionalProps::Typed(Box::new(node))
                }
            }
        };
        Ok(SchemaNode::Object {
            props,
            additional,
            nullable,
        })
    }

    fn build_enum(&mut self, raw: &Value, vals: &[Value], nullable: bool) -> SchemaNode {
        let mut nullable = nullable;
        let mut values = Vec::new();
        let mut used: Vec<String> = Vec::new();
        for v in vals {
            if v.is_null() {
                nullable = true;
                continue;
            }
            let base = match v {
                Value::String(s) => sanitize_type_name(s),
                Value::Number(n) => sanitize_type_name(&n.to_string()),
                Value::Bool(b) => sanitize_type_name(if *b { "true" } else { "false" }),
                _ => "Unknown".to_string(),
            };
            let mut name = base.clone();
            let mut n = 2;
            while used.contains(&name) {
                name = format!("{base}_{n}");
                n += 1;
            }
            used.push(name.clone());
            values.push(EnumValue {
                raw: v.clone(),
                name,
            });
        }
        let value_ty = match values.first().map(|v| &v.raw) {
            Some(Value::Number(n)) if n.is_f64() && n.as_i64().is_none() => PrimKind::Float,
            Some(Value::Number(_)) => PrimKind::Int,
            Some(Value::Bool(_)) => PrimKind::Bool,
            _ => PrimKind::String,
        };
        let format = get_str(raw, "format").unwrap_or("").to_string();
        SchemaNode::Enum {
            value_ty,
            format,
            values,
            nullable,
        }
    }

    fn build_union(
        &mut self,
        raw: &Value,
        variants_raw: &[Value],
        kind: UnionKind,
        suggested: &str,
        own: Option<usize>,
    ) -> Result<SchemaNode> {
        let mut nullable = self.nullable_of(raw);
        let mut variants = Vec::new();
        for (i, vraw) in variants_raw.iter().enumerate() {
            let is_null_variant = (get_str(vraw, "type") == Some("null"))
                || vraw.get("const").is_some_and(Value::is_null);
            if is_null_variant && self.version == SpecVersion::V31 {
                nullable = true;
                continue;
            }
            let vsuggested = format!("{suggested}Variant{}", i + 1);
            variants.push(self.build_schema(vraw, &vsuggested)?);
        }
        if variants.is_empty() {
            return Err(Error::InvalidSpec {
                pointer: suggested.to_string(),
                msg: "empty oneOf/anyOf union".to_string(),
            });
        }
        if variants.len() == 1 {
            let only = variants.into_iter().next().unwrap();
            return Ok(only.with_nullable(nullable));
        }
        let discriminator = raw
            .get("discriminator")
            .and_then(|d| d.get("propertyName"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let node = SchemaNode::Union {
            kind,
            variants,
            discriminator,
            nullable,
        };
        Ok(self.wrap_structural(node, raw, suggested, own))
    }

    /// Follow a node through alias definitions to its structural node.
    fn follow_to_structural(&self, mut node: SchemaNode) -> SchemaNode {
        let mut seen = Vec::new();
        loop {
            match &node {
                SchemaNode::Ref { index, .. } => {
                    if seen.contains(index) {
                        return node;
                    }
                    seen.push(*index);
                    node = self.defs[*index].node.clone();
                }
                _ => return node,
            }
        }
    }

    fn build_all_of(
        &mut self,
        raw: &Value,
        members: &[Value],
        suggested: &str,
        own: Option<usize>,
    ) -> Result<SchemaNode> {
        let nullable = self.nullable_of(raw);
        // Single-member allOf is just a $ref/schema wrapper (commonly
        // emitted as `{nullable: ..., allOf: [$ref]}`): collapse directly
        // without the object-merge machinery or a warning.
        if members.len() == 1 {
            let only = self.build_schema(&members[0], suggested)?;
            let merged_nullable = nullable || only.nullable();
            return Ok(only.with_nullable(merged_nullable));
        }
        // Merge when every member is (or resolves to) an object.
        let mut merged_props: Vec<Property> = Vec::new();
        let mut merged_additional: Option<AdditionalProps> = None;
        let mut all_objects = true;
        for member in members {
            let mnode = self.node_body(member, suggested, Some(usize::MAX))?;
            if let SchemaNode::Ref { index, .. } = &mnode {
                let target = *index;
                self.build_def(target)?;
            }
            let structural = self.follow_to_structural(mnode);
            match structural {
                SchemaNode::Object {
                    props, additional, ..
                } => {
                    for p in props {
                        if let Some(slot) = merged_props.iter_mut().find(|e| e.name == p.name) {
                            if slot.schema != p.schema {
                                // Later allOf members refine earlier ones
                                // (the standard extension pattern in real
                                // specs): later definition wins, required
                                // flags are OR-ed, and the override is
                                // surfaced as a warning.
                                self.warn(format!(
                                    "{suggested}: allOf overrides property '{}' (later definition wins)",
                                    p.name
                                ));
                                let required = slot.required || p.required;
                                *slot = p;
                                slot.required = required;
                            }
                            continue;
                        }
                        merged_props.push(p);
                    }
                    match additional {
                        AdditionalProps::None | AdditionalProps::Forbidden => {
                            merge_additional(&mut merged_additional, additional);
                        }
                        other => merge_additional(&mut merged_additional, other),
                    }
                }
                _ => {
                    all_objects = false;
                    break;
                }
            }
        }
        if all_objects {
            // Sibling properties on the allOf wrapper itself.
            if let Some(pmap) = raw.get("properties").and_then(Value::as_object) {
                let required: Vec<String> = raw
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                for (pname, praw) in pmap {
                    if merged_props.iter().any(|p| p.name == *pname) {
                        continue;
                    }
                    let pname_suggested = format!("{suggested}{}", sanitize_type_name(pname));
                    let schema = self.build_schema(praw, &pname_suggested)?;
                    merged_props.push(Property {
                        name: pname.clone(),
                        schema,
                        required: required.iter().any(|r| r == pname),
                        description: get_str(praw, "description").unwrap_or("").to_string(),
                        deprecated: get_bool(praw, "deprecated"),
                    });
                }
            }
            // required = union of member required flags is already encoded
            // per-property when merging (flags OR-ed below for duplicates).
            let node = SchemaNode::Object {
                props: merged_props,
                additional: merged_additional.unwrap_or(AdditionalProps::None),
                nullable,
            };
            return Ok(self.wrap_structural(node, raw, suggested, own));
        }
        // Non-object allOf: preserve members as a union (documented).
        self.warn(format!("{suggested}: non-object allOf preserved as union"));
        let mut variants = Vec::new();
        for (i, member) in members.iter().enumerate() {
            let vsuggested = format!("{suggested}Variant{}", i + 1);
            variants.push(self.build_schema(member, &vsuggested)?);
        }
        if variants.len() == 1 {
            let only = variants.into_iter().next().unwrap();
            return Ok(only.with_nullable(nullable));
        }
        let node = SchemaNode::Union {
            kind: UnionKind::AnyOf,
            variants,
            discriminator: None,
            nullable,
        };
        Ok(self.wrap_structural(node, raw, suggested, own))
    }
}

impl Builder {
    fn deref_value(&self, raw: &Value, from: &str) -> Result<Value> {
        if let Some(refstr) = get_str(raw, "$ref") {
            let canonical = self.resolve_ref(refstr, from)?;
            return lookup_pointer(&self.root, &canonical)
                .cloned()
                .ok_or_else(|| Error::UnresolvedRef {
                    ref_: refstr.to_string(),
                    from: from.to_string(),
                });
        }
        Ok(raw.clone())
    }

    fn security_requirement(&self, raw: Option<&Value>) -> Option<Vec<Vec<String>>> {
        let arr = raw?.as_array()?;
        let mut out = Vec::new();
        for item in arr {
            let keys: Vec<String> = item
                .as_object()
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            out.push(keys);
        }
        Some(out)
    }

    fn build_param(&mut self, raw: &Value, op_name: &str) -> Result<Parameter> {
        let raw = self.deref_value(raw, op_name)?;
        let name = get_str(&raw, "name").unwrap_or("").to_string();
        let location = match get_str(&raw, "in").unwrap_or("query") {
            "path" => ParamLocation::Path,
            "header" => ParamLocation::Header,
            "cookie" => ParamLocation::Cookie,
            _ => ParamLocation::Query,
        };
        let mut required = get_bool(&raw, "required");
        if location == ParamLocation::Path {
            required = true;
        }
        let suggested = format!("{op_name}{}", sanitize_type_name(&name));
        let schema = match raw.get("schema") {
            Some(s) => self.build_schema(s, &suggested)?,
            None => SchemaNode::Primitive {
                kind: PrimKind::String,
                format: String::new(),
                nullable: false,
            },
        };
        Ok(Parameter {
            name,
            location,
            required,
            schema,
            description: get_str(&raw, "description").unwrap_or("").to_string(),
            deprecated: get_bool(&raw, "deprecated"),
        })
    }

    fn build_content(
        &mut self,
        content_raw: &Value,
        base_suggested: &str,
    ) -> Result<Vec<(String, SchemaNode)>> {
        let mut out = Vec::new();
        if let Some(map) = content_raw.as_object() {
            for (media, mraw) in map {
                let suggested = format!("{base_suggested}{}", sanitize_type_name(media));
                let node = match mraw.get("schema") {
                    Some(s) => self.build_schema(s, &suggested)?,
                    None => SchemaNode::FreeForm { nullable: false },
                };
                out.push((media.clone(), node));
            }
        }
        Ok(out)
    }

    fn build_operations(&mut self) -> Result<Vec<Operation>> {
        let paths = self
            .root
            .get("paths")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let methods: [(&str, Method); 8] = [
            ("get", Method::Get),
            ("post", Method::Post),
            ("put", Method::Put),
            ("patch", Method::Patch),
            ("delete", Method::Delete),
            ("head", Method::Head),
            ("options", Method::Options),
            ("trace", Method::Trace),
        ];
        let mut operations = Vec::new();
        let mut used_ids: IndexMap<String, ()> = IndexMap::new();
        for (path, path_item_raw) in &paths {
            let path_item = self.deref_value(path_item_raw, path)?;
            let path_params_raw: Vec<Value> = path_item
                .get("parameters")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (mname, method) in &methods {
                let Some(op_raw) = path_item.get(mname) else {
                    continue;
                };
                let op_raw = op_raw.clone();
                // Synthesize / dedup operationId.
                let explicit = get_str(&op_raw, "operationId").map(ToString::to_string);
                let base_id = explicit.clone().unwrap_or_else(|| {
                    let mut id = sanitize_type_name(method.as_str().to_lowercase().as_str());
                    for token in path.split(|c: char| !c.is_alphanumeric()) {
                        if !token.is_empty() {
                            id.push_str(&sanitize_type_name(token));
                        }
                    }
                    id
                });
                let mut op_id = base_id.clone();
                if used_ids.contains_key(&op_id) {
                    if explicit.is_some() && self.strict {
                        return Err(Error::DuplicateOperationId(op_id));
                    }
                    self.warn(format!("duplicate operationId '{op_id}' suffixed"));
                    let mut n = 2;
                    while used_ids.contains_key(&op_id) {
                        op_id = format!("{base_id}{n}");
                        n += 1;
                    }
                }
                used_ids.insert(op_id.clone(), ());
                let op_name = sanitize_type_name(&op_id);
                // Params: path-level merged, operation wins on (name, in).
                let mut params: Vec<Parameter> = Vec::new();
                for praw in &path_params_raw {
                    params.push(self.build_param(praw, &op_name)?);
                }
                if let Some(oparams) = op_raw.get("parameters").and_then(Value::as_array) {
                    for praw in oparams {
                        let p = self.build_param(praw, &op_name)?;
                        if let Some(slot) = params
                            .iter_mut()
                            .find(|e| e.name == p.name && e.location == p.location)
                        {
                            *slot = p;
                        } else {
                            params.push(p);
                        }
                    }
                }
                let request_body = match op_raw.get("requestBody") {
                    Some(rb) => {
                        let rb = self.deref_value(rb, &op_name)?;
                        let suggested = format!("{op_name}RequestBody");
                        let content = self
                            .build_content(rb.get("content").unwrap_or(&Value::Null), &suggested)?;
                        Some(RequestBody {
                            required: get_bool(&rb, "required"),
                            description: get_str(&rb, "description").unwrap_or("").to_string(),
                            content,
                        })
                    }
                    None => None,
                };
                let mut responses = Vec::new();
                if let Some(rmap) = op_raw.get("responses").and_then(Value::as_object) {
                    for (status_key, rraw) in rmap {
                        let rraw = self.deref_value(rraw, &op_name)?;
                        let status = if status_key.eq_ignore_ascii_case("default") {
                            None
                        } else if status_key.len() == 3
                            && status_key.chars().all(|c| c.is_ascii_digit())
                        {
                            status_key.parse::<u16>().ok()
                        } else if status_key.len() == 3 && status_key.ends_with("XX") {
                            status_key[..1].parse::<u16>().ok().map(|d| d * 100)
                        } else {
                            None
                        };
                        let suggested = format!(
                            "{op_name}{}Response",
                            status
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| "Default".to_string())
                        );
                        let content = self.build_content(
                            rraw.get("content").unwrap_or(&Value::Null),
                            &suggested,
                        )?;
                        responses.push(Response {
                            status,
                            description: get_str(&rraw, "description").unwrap_or("").to_string(),
                            content,
                        });
                    }
                }
                let security = if op_raw.get("security").is_some() {
                    self.security_requirement(op_raw.get("security"))
                } else {
                    None
                };
                let tags: Vec<String> = op_raw
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                operations.push(Operation {
                    operation_id: op_id,
                    method: *method,
                    path: path.clone(),
                    params,
                    request_body,
                    responses,
                    security,
                    tags,
                    summary: get_str(&op_raw, "summary").unwrap_or("").to_string(),
                    description: get_str(&op_raw, "description").unwrap_or("").to_string(),
                    deprecated: get_bool(&op_raw, "deprecated"),
                });
            }
        }
        Ok(operations)
    }

    fn check_alias_cycles(&self) -> Result<()> {
        for (i, def) in self.defs.iter().enumerate() {
            if !matches!(def.node, SchemaNode::Ref { .. }) {
                continue;
            }
            let mut seen: Vec<usize> = vec![i];
            let mut cur = i;
            while let SchemaNode::Ref { index, .. } = &self.defs[cur].node {
                let t = *index;
                if seen.contains(&t) {
                    let chain: Vec<String> =
                        seen.iter().map(|&x| self.defs[x].name.clone()).collect();
                    return Err(Error::CircularAlias {
                        chain: chain.join(" -> "),
                    });
                }
                seen.push(t);
                cur = t;
            }
        }
        Ok(())
    }

    fn mark_recursive(&mut self) {
        let n = self.defs.len();
        let mut edges: Vec<Vec<usize>> = Vec::with_capacity(n);
        for def in &self.defs {
            let mut targets = Vec::new();
            def.node.ref_targets(&mut targets);
            edges.push(targets);
        }
        let mut tarjan = Tarjan::new(n);
        for v in 0..n {
            if tarjan.index[v] == NONE {
                tarjan.strongconnect(v, &edges);
            }
        }
        for (scc_i, scc) in tarjan.sccs.iter().enumerate() {
            let _ = scc_i;
            if scc.len() > 1 {
                for &v in scc {
                    self.defs[v].recursive = true;
                }
            } else if let Some(&v) = scc.first() {
                if edges[v].contains(&v) {
                    self.defs[v].recursive = true;
                }
            }
        }
    }

    pub fn finish(mut self) -> Result<Document> {
        self.register_components();
        self.build_all_defs()?;
        let operations = self.build_operations()?;
        self.check_alias_cycles()?;
        self.mark_recursive();

        let info = Info {
            title: self
                .root
                .get("info")
                .and_then(|i| i.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("API")
                .to_string(),
            version: self
                .root
                .get("info")
                .and_then(|i| i.get("version"))
                .and_then(Value::as_str)
                .unwrap_or("0.1.0")
                .to_string(),
            description: self
                .root
                .get("info")
                .and_then(|i| i.get("description"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
        let servers = self
            .root
            .get("servers")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|s| Server {
                        url: get_str(s, "url").unwrap_or("").to_string(),
                        description: get_str(s, "description").unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let tags = self
            .root
            .get("tags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|t| Tag {
                        name: get_str(t, "name").unwrap_or("").to_string(),
                        description: get_str(t, "description").unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut security_schemes: IndexMap<String, SecurityScheme> = IndexMap::new();
        if let Some(schemes) = self
            .root
            .get("components")
            .and_then(|c| c.get("securitySchemes"))
            .and_then(Value::as_object)
        {
            for (name, raw) in schemes {
                let scheme = match get_str(raw, "type").unwrap_or("") {
                    "http" => {
                        if get_str(raw, "scheme")
                            .unwrap_or("")
                            .eq_ignore_ascii_case("basic")
                        {
                            SecurityScheme::HttpBasic
                        } else {
                            SecurityScheme::HttpBearer {
                                format: get_str(raw, "bearerFormat").unwrap_or("").to_string(),
                            }
                        }
                    }
                    "apiKey" => {
                        let place = match get_str(raw, "in").unwrap_or("header") {
                            "query" => ParamLocation::Query,
                            "cookie" => ParamLocation::Cookie,
                            _ => ParamLocation::Header,
                        };
                        SecurityScheme::ApiKey {
                            place,
                            name: get_str(raw, "name").unwrap_or("").to_string(),
                        }
                    }
                    "openIdConnect" => SecurityScheme::OpenIdConnect,
                    _ => SecurityScheme::OAuth2,
                };
                security_schemes.insert(name.clone(), scheme);
            }
        }
        let global_security = self
            .security_requirement(self.root.get("security"))
            .unwrap_or_default();
        Ok(Document {
            version: self.version,
            info,
            servers,
            tags,
            security_schemes,
            global_security,
            schemas: self.defs,
            operations,
            warnings: self.warnings,
        })
    }
}

const NONE: usize = usize::MAX;

struct Tarjan {
    index: Vec<usize>,
    low: Vec<usize>,
    on_stack: Vec<bool>,
    stack: Vec<usize>,
    counter: usize,
    sccs: Vec<Vec<usize>>,
}

impl Tarjan {
    fn new(n: usize) -> Self {
        Self {
            index: vec![NONE; n],
            low: vec![0; n],
            on_stack: vec![false; n],
            stack: Vec::new(),
            counter: 0,
            sccs: Vec::new(),
        }
    }
    fn strongconnect(&mut self, v: usize, edges: &[Vec<usize>]) {
        self.index[v] = self.counter;
        self.low[v] = self.counter;
        self.counter += 1;
        self.stack.push(v);
        self.on_stack[v] = true;
        for &w in &edges[v] {
            if w >= edges.len() {
                continue;
            }
            if self.index[w] == NONE {
                self.strongconnect(w, edges);
                self.low[v] = self.low[v].min(self.low[w]);
            } else if self.on_stack[w] {
                self.low[v] = self.low[v].min(self.index[w]);
            }
        }
        if self.low[v] == self.index[v] {
            let mut scc = Vec::new();
            loop {
                let w = self.stack.pop().unwrap();
                self.on_stack[w] = false;
                scc.push(w);
                if w == v {
                    break;
                }
            }
            self.sccs.push(scc);
        }
    }
}

fn merge_additional(slot: &mut Option<AdditionalProps>, next: AdditionalProps) {
    match slot {
        None => *slot = Some(next),
        Some(AdditionalProps::Typed(_)) => {}
        Some(current) => {
            if matches!(next, AdditionalProps::Typed(_)) {
                *current = next;
            }
        }
    }
}
