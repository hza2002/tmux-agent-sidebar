use std::process::Command;

#[test]
fn setup_reports_the_selected_codex_home() {
    let setup = |args: &[&str], home: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_tmux-agent-sidebar"));
        command.arg("setup").args(args).env_remove("HOME");
        match home {
            Some(path) => command.env("CODEX_HOME", path),
            None => command.env_remove("CODEX_HOME"),
        };
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        output
    };

    let custom = "/tmp/separate Codex home";
    for (override_home, expected_home) in [
        (Some(custom), custom),
        (Some(""), "~/.codex"),
        (None, "~/.codex"),
    ] {
        let hooks = format!("{expected_home}/hooks.json");
        let metadata: serde_json::Value =
            serde_json::from_slice(&setup(&[], override_home).stdout).unwrap();
        assert_eq!(metadata["agents"]["codex"]["config_path"], hooks);

        let output = setup(&["codex"], override_home);
        let guidance = String::from_utf8(output.stderr).unwrap();
        assert!(guidance.contains(&format!("{expected_home}/config.toml")));
        assert!(guidance.contains(&hooks));
    }
}

#[cfg(test)]
mod property_codex_home {
    use std::process::Command;

    #[test]
    fn setup_resolves_codex_paths_literally_and_independently_of_home() {
        let dir = tempfile::tempdir().unwrap();
        for segment in ["default", "work space", "用戶", "$HOME", "dev's"] {
            let home = dir.path().join(segment);
            for suffix in ["", "/"] {
                let output = Command::new(env!("CARGO_BIN_EXE_tmux-agent-sidebar"))
                    .arg("setup")
                    .env_clear()
                    .env("HOME", dir.path())
                    .env("CODEX_HOME", format!("{}{suffix}", home.display()))
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{output:?}");
                let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(
                    metadata["agents"]["codex"]["config_path"],
                    home.join("hooks.json").to_str().unwrap()
                );
            }
        }
    }
}
