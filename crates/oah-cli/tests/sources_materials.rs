use std::path::Path;
use std::process::Command;

#[test]
#[ignore = "requires Python and the pinned v1.7.14 Git object"]
fn public_materials_match_the_pinned_cli_on_stored_fixtures() {
    let oracle =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../oah-core/tests/design_materials_oracle.py");
    let default_python = if cfg!(windows) {
        "python"
    } else {
        "python3.14"
    };
    let python = std::env::var_os("OAH_DESIGN_PYTHON").unwrap_or_else(|| default_python.into());
    let output = Command::new(python)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-X", "utf8", "-I", "-S", "-B"])
        .arg(oracle)
        .args(["--cli", env!("CARGO_BIN_EXE_oah")])
        .output()
        .expect("run pinned materials CLI oracle");
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
