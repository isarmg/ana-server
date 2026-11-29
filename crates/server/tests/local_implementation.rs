#[test]
fn platform_modules_are_part_of_the_server_and_installer() {
    for lockfile in [
        include_str!("../../../Cargo.lock"),
        include_str!("../../../tools/install/Cargo.lock"),
    ] {
        assert!(
            !lockfile
                .lines()
                .any(|line| matches!(line, "name = \"xcss\"" | "name = \"xcsc\""))
        );
    }
}
