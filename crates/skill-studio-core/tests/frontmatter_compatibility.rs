#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[test]
fn yaml_dependency_graph_excludes_unsafe_libyaml_instead_of_using_an_advisory_exception() {
    let lock = include_str!("../../../Cargo.lock");
    assert!(
        !lock.contains("name = \"unsafe-libyaml\""),
        "unsafe-libyaml remains in Cargo.lock"
    );
}
