#[test]
fn executable_dispatches_to_the_bundled_help_viewer() {
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_gvwin"))
        .arg("--winhelp")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("usage: gvwin --winhelp FILE.HLP"));
}
