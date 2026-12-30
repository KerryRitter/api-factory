use super::*;

fn parse(json: &str) -> Document {
    parse_str(json, InputFormat::Json, false).expect("spec parses")
}
fn parse_strict(json: &str) -> Result<Document> {
    parse_str(json, InputFormat::Json, true)
}

const MINIMAL: &str = r##"{
  "openapi": "3.0.0",
  "info": {"title": "T", "version": "1"},
  "paths": {}
}"##;

#[test]
fn circular_self_ref() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "Tree":{"type":"object","properties":{"name":{"type":"string"},"children":{"type":"array","items":{"$ref":"#/components/schemas/Tree"}}}}
        }}}"##,
    );
    let tree = doc.schemas.iter().find(|s| s.name == "Tree").unwrap();
    assert!(tree.recursive, "Tree should be marked recursive");
    assert!(matches!(tree.node, SchemaNode::Object { .. }));
}

#[test]
fn circular_mutual_ref() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "A":{"type":"object","properties":{"b":{"$ref":"#/components/schemas/B"}}},
          "B":{"type":"object","properties":{"a":{"$ref":"#/components/schemas/A"}}}
        }}}"##,
    );
    assert!(doc.schemas.iter().all(|s| s.recursive));
}

#[test]
fn pure_alias_cycle_is_error() {
    let err = parse_str(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "A":{"$ref":"#/components/schemas/B"},
          "B":{"$ref":"#/components/schemas/A"}
        }}}"##,
        InputFormat::Json,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, Error::CircularAlias { .. }), "got {err:?}");
}

#[test]
fn alias_to_structural_resolves() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "Pet":{"type":"object","properties":{"id":{"type":"integer"}}},
          "MyPet":{"$ref":"#/components/schemas/Pet"}
        }}}"##,
    );
    let mypet = doc.schemas.iter().find(|s| s.name == "MyPet").unwrap();
    assert!(matches!(mypet.node, SchemaNode::Ref { .. }));
}

#[test]
fn allof_merges_disjoint_props() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "Base":{"type":"object","required":["id"],"properties":{"id":{"type":"integer"}}},
          "Ext":{"allOf":[{"$ref":"#/components/schemas/Base"},{"type":"object","properties":{"name":{"type":"string"}}}]}
        }}}"##,
    );
    let ext = doc.schemas.iter().find(|s| s.name == "Ext").unwrap();
    match &ext.node {
        SchemaNode::Object { props, .. } => {
            let names: Vec<&str> = props.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, vec!["id", "name"]);
            assert!(props[0].required);
        }
        other => panic!("expected merged object, got {other:?}"),
    }
}

#[test]
fn allof_conflict_later_wins_with_warning() {
    let spec = r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "Ext":{"allOf":[{"type":"object","properties":{"x":{"type":"string"}}},{"type":"object","properties":{"x":{"type":"integer"}}}]}
        }}}"##;
    let doc = parse_strict(spec).expect("later-wins merge is not an error");
    assert!(doc.warnings.iter().any(|w| w.contains("overrides")));
    let ext = doc.schemas.iter().find(|s| s.name == "Ext").unwrap();
    match &ext.node {
        SchemaNode::Object { props, .. } => {
            assert_eq!(props.len(), 1);
            assert!(matches!(
                props[0].schema,
                SchemaNode::Primitive {
                    kind: PrimKind::Int,
                    ..
                }
            ));
        }
        other => panic!("expected merged object, got {other:?}"),
    }
}

#[test]
fn union_preserved_and_null_stripped_31() {
    let doc = parse(
        r##"{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "U":{"oneOf":[{"$ref":"#/components/schemas/A"},{"type":"null"},{"type":"string"}]},
          "A":{"type":"object","properties":{"a":{"type":"string"}}}
        }}}"##,
    );
    let u = doc.schemas.iter().find(|s| s.name == "U").unwrap();
    match &u.node {
        SchemaNode::Union {
            variants, nullable, ..
        } => {
            assert!(*nullable);
            assert_eq!(variants.len(), 2);
        }
        other => panic!("expected union, got {other:?}"),
    }
}

#[test]
fn single_variant_union_collapses() {
    let doc = parse(
        r##"{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "U":{"anyOf":[{"type":"string"}]}
        }}}"##,
    );
    let u = doc.schemas.iter().find(|s| s.name == "U").unwrap();
    assert!(matches!(u.node, SchemaNode::Primitive { .. }));
}

#[test]
fn nullable_30_and_31_normalize_same() {
    let doc30 = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{"S":{"type":"string","nullable":true}}}}"##,
    );
    let doc31 = parse(
        r##"{"openapi":"3.1.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{"S":{"type":["string","null"]}}}}"##,
    );
    for doc in [&doc30, &doc31] {
        let s = &doc.schemas[0];
        assert!(s.node.nullable());
        assert!(matches!(
            s.node,
            SchemaNode::Primitive {
                kind: PrimKind::String,
                ..
            }
        ));
    }
}

#[test]
fn enum_sanitized_and_deduped() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "E":{"type":"string","enum":["foo-bar","foo_bar","FooBar","available",null]}
        }}}"##,
    );
    let e = &doc.schemas[0];
    match &e.node {
        SchemaNode::Enum {
            values, nullable, ..
        } => {
            assert!(*nullable);
            assert_eq!(values.len(), 4);
            assert_eq!(values[0].name, "FooBar");
            assert_eq!(values[1].name, "FooBar_2");
            assert_eq!(values[3].name, "Available");
        }
        other => panic!("expected enum, got {other:?}"),
    }
}

#[test]
fn naming_collisions_deduped_deterministically() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "foo-bar":{"type":"object","properties":{}},
          "foo_bar":{"type":"object","properties":{}},
          "FooBar":{"type":"object","properties":{}}
        }}}"##,
    );
    let names: Vec<&str> = doc.schemas.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["FooBar", "FooBar_2", "FooBar_3"]);
}

#[test]
fn unresolved_ref_errors_not_panics() {
    let err = parse_str(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{"A":{"$ref":"#/components/schemas/Missing"}}}}"##,
        InputFormat::Json,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnresolvedRef { .. }), "got {err:?}");
}

#[test]
fn external_ref_is_unsupported() {
    let err = parse_str(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{"A":{"$ref":"other.yaml#/components/schemas/B"}}}}"##,
        InputFormat::Json,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsupportedRef { .. }), "got {err:?}");
}

#[test]
fn swagger2_unsupported() {
    let err = parse_str(
        r##"{"swagger":"2.0","info":{"title":"T","version":"1"},"paths":{}}"##,
        InputFormat::Json,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, Error::UnsupportedVersion(_)), "got {err:?}");
}

#[test]
fn malformed_yaml_errors() {
    let err = parse_str("openapi: [unclosed", InputFormat::Yaml, false).unwrap_err();
    assert!(matches!(err, Error::Parse { .. }), "got {err:?}");
}

#[test]
fn yaml_with_anchors_parses() {
    let yaml = "openapi: 3.0.0\ninfo:\n  title: T\n  version: '1'\npaths: {}\ncomponents:\n  schemas:\n    Base: &base\n      type: object\n      properties:\n        id:\n          type: integer\n    Ext:\n      allOf:\n        - $ref: '#/components/schemas/Base'\n        - type: object\n          properties:\n            name:\n              type: string\n";
    let doc = parse_str(yaml, InputFormat::Yaml, false).expect("yaml parses");
    let ext = doc.schemas.iter().find(|s| s.name == "Ext").unwrap();
    assert!(matches!(ext.node, SchemaNode::Object { .. }));
}

#[test]
fn duplicate_operation_id_strict_errors_lenient_suffixes() {
    let spec = r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},
    "paths":{
      "/a":{"get":{"operationId":"dup","responses":{"200":{"description":"ok"}}}},
      "/b":{"get":{"operationId":"dup","responses":{"200":{"description":"ok"}}}}
    }}"##;
    let err = parse_strict(spec).unwrap_err();
    assert!(matches!(err, Error::DuplicateOperationId(_)), "got {err:?}");
    let doc = parse(spec);
    let ids: Vec<&str> = doc
        .operations
        .iter()
        .map(|o| o.operation_id.as_str())
        .collect();
    assert_eq!(ids, vec!["dup", "dup2"]);
}

#[test]
fn missing_operation_id_synthesized() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},
        "paths":{"/pet/{petId}":{"get":{"parameters":[{"name":"petId","in":"path","required":true,"schema":{"type":"integer"}}],"responses":{"200":{"description":"ok"}}}}}}"##,
    );
    assert_eq!(doc.operations[0].operation_id, "GetPetPetId");
    assert!(doc.operations[0]
        .params
        .iter()
        .any(|p| p.name == "petId" && p.location == ParamLocation::Path && p.required));
}

#[test]
fn params_all_locations_and_auth_schemes() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},
        "paths":{"/x":{"get":{
          "operationId":"op",
          "parameters":[
            {"name":"q","in":"query","schema":{"type":"string"}},
            {"name":"X-H","in":"header","required":true,"schema":{"type":"integer"}},
            {"name":"sess","in":"cookie","schema":{"type":"string"}}
          ],
          "responses":{"200":{"description":"ok"}}
        }}},
        "components":{"securitySchemes":{
          "bearer":{"type":"http","scheme":"bearer"},
          "basic":{"type":"http","scheme":"basic"},
          "key":{"type":"apiKey","in":"header","name":"X-Key"}
        }}}"##,
    );
    let op = &doc.operations[0];
    assert_eq!(op.params.len(), 3);
    assert!(matches!(
        doc.security_schemes["bearer"],
        SecurityScheme::HttpBearer { .. }
    ));
    assert!(matches!(
        doc.security_schemes["basic"],
        SecurityScheme::HttpBasic
    ));
    assert!(matches!(
        doc.security_schemes["key"],
        SecurityScheme::ApiKey {
            place: ParamLocation::Header,
            ..
        }
    ));
}

#[test]
fn inline_object_minted_with_structural_name() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "Order":{"type":"object","properties":{"address":{"type":"object","properties":{"city":{"type":"string"}}}}}
        }}}"##,
    );
    assert!(
        doc.schemas.iter().any(|s| s.name == "OrderAddress"),
        "schemas: {:?}",
        doc.schemas.iter().map(|s| &s.name).collect::<Vec<_>>()
    );
}

#[test]
fn sanitize_type_name_cases() {
    assert_eq!(sanitize_type_name("pet_store"), "PetStore");
    assert_eq!(sanitize_type_name("PetStore"), "PetStore");
    assert_eq!(sanitize_type_name("123abc"), "N123abc");
    assert_eq!(sanitize_type_name(""), "Unnamed");
    assert_eq!(sanitize_type_name("a-b_c d"), "ABCD");
}

#[test]
fn minimal_spec_parses() {
    let doc = parse(MINIMAL);
    assert_eq!(doc.info.title, "T");
    assert!(doc.operations.is_empty());
}

#[test]
fn hybrid_additional_props_typed() {
    let doc = parse(
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},
        "components":{"schemas":{
          "M":{"type":"object","properties":{"id":{"type":"integer"}},"additionalProperties":{"type":"string"}}
        }}}"##,
    );
    match &doc.schemas[0].node {
        SchemaNode::Object { additional, .. } => {
            assert!(
                matches!(additional, AdditionalProps::Typed(_)),
                "got {additional:?}"
            );
        }
        other => panic!("expected object, got {other:?}"),
    }
}
