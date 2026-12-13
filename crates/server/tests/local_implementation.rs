#[test]
fn lifecycle_and_runtime_build_from_one_workspace() {
    let lock = include_str!("../../../Cargo.lock");
    assert!(
        lock.lines()
            .any(|line| line == "name = \"ana-server-installer\"")
    );
    assert!(
        !lock
            .lines()
            .any(|line| matches!(line, "name = \"xcss\"" | "name = \"xcsc\""))
    );
}
