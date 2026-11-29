use crate::contracts::{Rule, validate_rule};
use serde_json::{Value, json};
use std::path::Path;
fn rule(kind: &str, fields: &[&str], arguments: Value) -> Rule {
    Rule {
        kind: kind.into(),
        fields: fields.iter().map(|v| (*v).into()).collect(),
        arguments,
    }
}
#[test]
fn numeric_semantics_reject_overflow_types_and_strict_boundary() {
    let root = Path::new("/tmp/contract-root");
    let scaled = rule(
        "integer-order",
        &["/left", "/right"],
        json!({"relation":"less-than","right_scale":1000}),
    );
    assert!(validate_rule(&scaled, &json!({"left":999,"right":1}), root).is_ok());
    for left in [Value::from(1000), Value::from(u64::MAX), Value::Bool(false)] {
        assert!(validate_rule(&scaled, &json!({"left":left,"right":1}), root).is_err());
    }
    for args in [
        json!({"relation":"less-than","right_scale":0}),
        json!({"relation":"less-than","right_scale":true}),
        json!({"relation":"less-than","unknown":1}),
    ] {
        let bad = rule("integer-order", &["/left", "/right"], args);
        assert!(validate_rule(&bad, &json!({"left":0,"right":1}), root).is_err());
    }
}
#[test]
fn untrusted_material_json_cannot_repeat_fields_or_append_values() {
    for input in [
        br#"{"root":1,"root":2}"#.as_slice(),
        br#"{"nested":{"id":1,"id":2}}"#.as_slice(),
        br#"{"root":1} true"#.as_slice(),
    ] {
        assert!(crate::strict_json::decode::<Value>(input).is_err());
    }
}

#[test]
fn unsupported_installation_payloads_must_be_empty() {
    let schema: Value =
        serde_json::from_str(include_str!("../scripts/install-contract.schema.json")).unwrap();
    for pointer in [
        "/properties/secrets",
        "/$defs/database/properties/validation",
    ] {
        let validator = jsonschema::validator_for(schema.pointer(pointer).unwrap()).unwrap();
        assert!(validator.is_valid(&json!([])));
        assert!(!validator.is_valid(&json!([null])));
        assert!(!validator.is_valid(&Value::Null));
    }
    let validator = jsonschema::validator_for(&schema["properties"]["media"]).unwrap();
    assert!(validator.is_valid(&Value::Null));
    assert!(!validator.is_valid(&json!({})));
}

#[test]
fn rejects_rules_outside_the_ana_server_contract() {
    let rule = rule("distinct-sockets", &["/bind", "/callback"], json!({}));
    let settings = json!({"bind":"127.0.0.1:1234","callback":"127.0.0.1:1235"});
    assert!(validate_rule(&rule, &settings, Path::new("/tmp/contract-root")).is_err());
}
