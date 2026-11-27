#[test]
fn embedded_xcss_revision_describes_the_local_import() {
    let imported = include_str!("../../server-foundation/IMPORT_REVISION").trim();
    assert_eq!(env!("XCSS_REVISION"), imported);
    assert_eq!(imported.len(), 40);
    let lockfile = include_str!("../../../Cargo.lock");
    let packages: Vec<_> = lockfile
        .split("[[package]]")
        .filter(|entry| entry.lines().any(|line| line == "name = \"xcss\""))
        .collect();
    assert_eq!(packages.len(), 1);
    assert!(!packages[0].lines().any(|line| line.starts_with("source =")));
}
