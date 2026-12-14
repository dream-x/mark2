#[test]
fn exports_related_spans_with_the_actual_verification_outcome() {
    let test = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/otlp_smoke.py");
    let status = std::process::Command::new("python3")
        .args([test, env!("CARGO_BIN_EXE_mark2")])
        .status()
        .expect("start the local HTTP test fixture");
    assert!(status.success());
}
