use crate::contracts::{PathSpec, bound_contract, resolve};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

#[test]
fn material_json_cannot_repeat_fields_or_append_values() {
    for input in [
        br#"{"root":1,"root":2}"#.as_slice(),
        br#"{"nested":{"id":1,"id":2}}"#.as_slice(),
        br#"{"root":1} true"#.as_slice(),
    ] {
        assert!(crate::strict_json::decode::<Value>(input).is_err());
    }
}

#[test]
fn offline_material_is_rejected_before_any_unbound_sql_is_interpreted() {
    let bytes = br#"{"databases":[]}"#;
    let digest = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert!(
        bound_contract(bytes, None)
            .unwrap_err()
            .to_string()
            .contains("release build")
    );
    assert!(
        bound_contract(b"{}", Some(&digest))
            .unwrap_err()
            .to_string()
            .contains("does not match")
    );
    // Matching bytes still must decode to the exact first-party typed shape.
    assert!(bound_contract(bytes, Some(&digest)).is_err());
}

#[test]
fn layout_uses_only_resolved_paths_and_scopes_media_lock_to_a_sibling() {
    let root = Path::new("/opt/ana-test");
    let settings = json!({
        "data_dir": "/data/ana",
        "storage_dir": "/mnt/media-test/photos",
    });
    let media_lock = PathSpec {
        base: "config".into(),
        value: "/storage_dir".into(),
        fallback: None,
        suffix: ".ana-server.lock".into(),
        encoding: "sibling-lock".into(),
    };
    assert_eq!(
        resolve(&media_lock, &settings, root).unwrap(),
        PathBuf::from("/mnt/media-test/.photos.ana-server.lock")
    );
    assert!(resolve(&media_lock, &json!({"storage_dir":"/mnt/../unsafe"}), root).is_err());
    assert!(resolve(&media_lock, &json!({"storage_dir":false}), root).is_err());
    let escape = PathSpec {
        suffix: "/unscoped".into(),
        ..media_lock
    };
    assert!(resolve(&escape, &settings, root).is_err());
}

#[test]
fn unexpected_generated_contract_fields_are_rejected() {
    let asset = json!({"path":"share/contracts/current-schema.sql","sha256":"1".repeat(64)});
    let mut unexpected = asset.clone();
    unexpected["alternate_location"] = json!("unshipped.sql");
    assert!(serde_json::from_value::<crate::contracts::Asset>(asset).is_ok());
    assert!(serde_json::from_value::<crate::contracts::Asset>(unexpected).is_err());
}
