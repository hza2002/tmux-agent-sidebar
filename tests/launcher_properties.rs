//! Exercise the shell entry points against temporary directories and inert executables.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn executable(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn run_hook(root: &Path, binaries: &[&str]) -> String {
    let path = root.join("path");
    fs::create_dir_all(&path).unwrap();
    std::os::unix::fs::symlink("/usr/bin/dirname", path.join("dirname")).unwrap();
    fs::copy("hook.sh", root.join("hook.sh")).unwrap();
    for location in binaries {
        executable(
            &root.join(location).join("tmux-agent-sidebar"),
            &format!("printf '%s' '{location}'"),
        );
    }
    let output = Command::new("/bin/bash")
        .current_dir(root)
        .env_clear()
        .env("HOME", root)
        .env("PATH", path)
        .args(["hook.sh", "claude", "stop"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn property_local_release_wins_over_path() {
    let temp = tempfile::tempdir().unwrap();
    for location in ["plain", "has spaces", "dev's $build", "目錄"] {
        for root in ["", ".tmux/plugins/tmux-agent-sidebar/"] {
            let release = format!("{root}target/release");
            let dir =
                temp.path()
                    .join(location)
                    .join(if root.is_empty() { "local" } else { "tpm" });
            assert_eq!(run_hook(&dir, &["path", &release]), release);
        }
    }
}

#[test]
fn property_unbuilt_checkout_ignores_unrelated_binaries() {
    let temp = tempfile::tempdir().unwrap();
    let unrelated = ["path", "bin", ".tmux/plugins/tmux-agent-sidebar/bin"];
    for mask in 0..8 {
        let paths: Vec<_> = unrelated
            .iter()
            .enumerate()
            .filter_map(|(i, &path)| (mask & (1 << i) != 0).then_some(path))
            .collect();
        assert_eq!(
            run_hook(&temp.path().join(mask.to_string()), &paths),
            "",
            "{paths:?}"
        );
    }
}

#[test]
fn property_plugin_source_is_a_separate_slim_copy() {
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(".claude-plugin/marketplace.json").unwrap())
            .unwrap();
    let command = manifest["plugins"][0]["source"]["command"]
        .as_str()
        .unwrap();
    for location in ["checkout", "dev's checkout", "$HOME", "目錄"] {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let source = home.join(location);
        for name in [
            ".claude-plugin/plugin.json",
            "hooks/hooks.json",
            "hook.sh",
            "target/extra",
        ] {
            let file = source.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, name).unwrap();
        }
        // There is no previous stage to remove. The command must only write
        // into the empty fixture cache.
        executable(&home.join("tools/rm"), "exit 0");
        let output = Command::new("/bin/sh")
            .env_clear()
            .current_dir(home)
            .env("HOME", home)
            .env("PATH", format!("{}/tools:/usr/bin:/bin", home.display()))
            .env("TMUX_AGENT_SIDEBAR_SOURCE", &source)
            .args(["-c", command])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let stage = home.join(".cache/tmux-agent-sidebar/plugin");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            stage.to_str().unwrap(),
            "{location}"
        );
        assert!(!stage.join("target").exists());
        for name in [".claude-plugin/plugin.json", "hooks/hooks.json", "hook.sh"] {
            assert_eq!(fs::read_to_string(stage.join(name)).unwrap(), name);
        }
    }
}

#[test]
fn property_reload_removes_only_the_sidebar_hook() {
    let config = fs::read_to_string("agent-sidebar.conf").unwrap();
    // Exercise the cleanup pipeline with real awk and xargs. Only the
    // recorder can be found as tmux, including inside xargs.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for tool in ["awk", "xargs"] {
        std::os::unix::fs::symlink(format!("/usr/bin/{tool}"), root.join(tool)).unwrap();
    }
    executable(
        &root.join("tmux"),
        r#"case "$1" in
  show-hooks)
    for i in 0 1 2 3; do
      if [ "$i" = "$OWN" ]; then command='@agent_sidebar_bin toggle --create-only'
      else command='user-hook'; fi
      printf 'after-new-window[%s] %s\n' "$i" "$command"
    done ;;
  set-hook) printf '%s\n' "$3" >> removed ;;
  *) exit 1 ;;
esac"#,
    );
    let removed = root.join("removed");
    for own in 0..4 {
        fs::write(&removed, "").unwrap();
        for line in config
            .lines()
            .map(str::trim)
            .filter(|line| line.contains("set-hook -gu") && line.contains("after-new-window"))
        {
            let script = match line.strip_prefix("run-shell '") {
                Some(shell) => shell.strip_suffix('\'').unwrap().to_owned(),
                None => format!("tmux {line}"),
            };
            let output = Command::new("/bin/sh")
                .current_dir(root)
                .env_clear()
                .env("PATH", root)
                .env("OWN", own.to_string())
                .args(["-c", &script])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
        }
        assert_eq!(
            fs::read_to_string(&removed).unwrap(),
            format!("after-new-window[{own}]\n")
        );
    }
}
