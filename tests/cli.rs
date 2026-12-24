//! bnh.exe itself: what it prints and its exit code reach the shell. The commands are tested in
//! src/cli/tests.rs.

/// Only the options that need no data are run, with the app's folder in a folder that does not
/// exist.
#[test]
fn the_executable_passes_on_the_exit_code() {
    let root = std::env::temp_dir().join(format!("bnh-exe-{}", std::process::id()));
    let local = root.join("local");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_bnh"))
            .args(args)
            .env("LOCALAPPDATA", &local)
            .env("XDG_DATA_HOME", &local)
            .output()
            .unwrap()
    };
    let version = run(&["--version", "--lang", "en"]);
    assert_eq!(version.status.code(), Some(0));
    let expected = format!("bnh {}\n", env!("CARGO_PKG_VERSION"));
    assert_eq!(String::from_utf8_lossy(&version.stdout), expected);
    let wrong = run(&["lst", "--lang", "en"]);
    assert_eq!(wrong.status.code(), Some(2));
    assert!(wrong.stdout.is_empty());
    assert!(String::from_utf8_lossy(&wrong.stderr).contains("lst"));
    assert!(!local.exists(), "nothing is created");
}
