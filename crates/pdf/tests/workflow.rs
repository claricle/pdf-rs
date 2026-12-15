#[test]
fn hostile_input_workflow_keeps_address_sanitizer_without_miri() {
    let workflow = include_str!("../../../.github/workflows/fuzz.yml");

    assert!(
        !workflow.contains("miri"),
        "the parser regression workflow must not run Miri"
    );
    assert!(workflow.contains("  address-sanitizer:"));
    assert!(workflow.contains("RUSTFLAGS: -Zsanitizer=address"));
    assert!(
        workflow.contains("run: cargo test --target x86_64-unknown-linux-gnu --test hostile_input")
    );
}
