#[test]
fn server_foundation_is_built_from_the_local_source() {
    let lockfile = include_str!("../../../Cargo.lock");
    let packages: Vec<_> = lockfile
        .split("[[package]]")
        .filter(|entry| entry.lines().any(|line| line == "name = \"xcss\""))
        .collect();
    assert_eq!(packages.len(), 1);
    assert!(!packages[0].lines().any(|line| line.starts_with("source =")));
}
