//! The Ana package envelope and the stored SQLite stamp evolve independently.
//! A release number is not the database's schema format name.
use anyhow::ensure;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseIdentity {
    pub product: String,
    pub version: String,
    pub source_revision: String,
    pub target: String,
    pub state_contract_sha256: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SchemaIdentity {
    pub application: String,
    pub application_version: String,
    pub schema_revision: u64,
    pub schema_sha256: String,
}

fn canonical_hex(text: &str, width: usize) -> bool {
    text.len() == width
        && text
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl ReleaseIdentity {
    pub fn validate(&self) -> anyhow::Result<()> {
        let version = regex::Regex::new(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$")?;
        ensure!(
            self.product == "ana-server"
                && self.target == "x86_64-unknown-linux-gnu"
                && self.version.len() <= 128
                && version.is_match(&self.version)
                && canonical_hex(&self.source_revision, 40)
                && canonical_hex(&self.state_contract_sha256, 64),
            "invalid Ana release, target or source fingerprint"
        );
        Ok(())
    }
}

impl SchemaIdentity {
    pub fn validate(&self) -> anyhow::Result<()> {
        ensure!(
            self.application == "ana-server"
                && regex::Regex::new(r"^[A-Za-z0-9_.:-]{1,128}$")?
                    .is_match(&self.application_version)
                && (1..=(1_u64 << 53) - 1).contains(&self.schema_revision)
                && canonical_hex(&self.schema_sha256, 64),
            "invalid Ana schema stamp"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_other_products_and_noncanonical_manifests() {
        let release = ReleaseIdentity {
            product: "ana-server".into(),
            version: "2.3.0".into(),
            source_revision: "a".repeat(40),
            target: "x86_64-unknown-linux-gnu".into(),
            state_contract_sha256: "f".repeat(64),
        };
        release.validate().unwrap();
        for (key, wrong) in [
            ("product", "another"),
            ("target", "other"),
            ("version", "2.03.0"),
            ("version", "2.0"),
            ("source_revision", &"A".repeat(40)),
            ("state_contract_sha256", "abc"),
            ("extra", "unknown"),
        ] {
            let mut raw = serde_json::to_value(&release).unwrap();
            raw[key] = wrong.into();
            assert!(
                !serde_json::from_value::<ReleaseIdentity>(raw).is_ok_and(|r| r.validate().is_ok())
            );
        }
    }
}
