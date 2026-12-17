use std::process::Command;

#[test]
fn command_line_queries_exit_before_server_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_om-server"))
            .args(args)
            .env_clear()
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("OM_DATA_DIR", dir.path().join("data"))
            // Even an invalid server configuration must allow help and version queries.
            .env("OM_BIND", "invalid")
            .output()
            .unwrap()
    };
    for flag in ["--help", "-h"] {
        let output = run(&[flag]);
        assert!(output.status.success());
        let help = std::str::from_utf8(&output.stdout).unwrap();
        assert!(help.contains("Usage: om-server") && help.contains("OM_BIND"));
    }
    for flag in ["--version", "-V"] {
        let output = run(&[flag]);
        assert!(output.status.success());
        assert_eq!(
            std::str::from_utf8(&output.stdout).unwrap().trim(),
            format!("om-server {}", om_server::server_version())
        );
    }
    let assert_rejected = |args: &[&str]| {
        let output = run(args);
        assert!(!output.status.success());
        let stderr = std::str::from_utf8(&output.stderr).unwrap();
        assert!(stderr.contains("--help"));
    };
    assert_rejected(&["--unknown"]);
    assert_rejected(&["--help", "--bogus"]);
    assert_rejected(&["--version", "extra"]);
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}
