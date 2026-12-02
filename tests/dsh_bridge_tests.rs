#[test]
fn native_dsh_observer_contracts() {
    let output = std::process::Command::new("node")
        .args(["--test", "tests/dsh_bridge.test.mjs"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("Node is required for the dsh observer tests");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
