#!/usr/bin/env python3
"""Replay individual Rust properties in private archives of a fix and its parent."""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
# Fix -> property name (without property_ prefix). Only these reviewed revisions run.
CASES = {
    "3b126b3": "repo_order_is_independent_of_encounter_order_for_tied_priorities",
    "48249c2": "default_worktree_is_inside_its_repository",
    "9ccaf4e": "backtab_inverts_tab_without_changing_the_bottom_tab",
    "9072d6f": "pet_counts_active_panes_across_repositories",
    "dd5ffe7": "log_round_trips_labels_except_line_breaks",
    "71f71bc": "unknown_tool_labels_prefer_descriptive_input_over_unrelated_fields",
    "2e3c373": "fold_headers_replace_exactly_the_hidden_keyboard_targets",
    "0e7722b": "activity_cache_observes_each_append_with_a_fixed_timestamp",
    "95d3b52": "empty_pid",
    "aba2fb7": "slot_ownership",
    "cc7a31e": "slot_reuse",
    "b15e256": "gpt_6_2_prices",
    "7ccc4e6": "codex_session",
    "df2f308": "claude_prompts",
    "2de3e3c": "claude_worktree",
    "6d0d696": "codex_continuation",
    "4f267aa": "claude_live_children",
    "3a843d9": "claude_stale_children",
    "c5dc814": "hook_path",
    "4d00172": "notification_branch",
    "d318f02": "codex_shell",
    "6c43e41": "prompt_brackets",
    "6b1266e": "grouped_panes",
    "28dcfa9": "shell_teardown",
    "e74bdf7": "live_shell_agent",
    "2e3c373.width": "unzoom_before_repair_matches_an_unzoomed_resize",
    "bb7be92": "oversized_evidence",
    "d3aa6c7": "pending_responses",
    "25d0910": "quota_rows",
    "cd98164": "retry_after",
    "cd98164.network": "network_retry",
    "cd98164.cycle": "quota_cycle",
    "6d40fd5": "quota_reset",
    "6bdd260": "quota_units",
    "6bdd260.header": "kimi_authorization",
    "68d9037": "quota_labels",
    "402d120": "codex_home",
    "374d91a": "ghostty_visibility",
    "7533e59": "codex_destination",
    "abf829c": "replayed_cursor_cannot_undo_local_navigation",
    "6d2d510": "git_addition_color_cannot_affect_reply_styles",
    "782bbae": "status_polling_leaves_the_index_unchanged",
    "e60d462": "diff_counts_do_not_alias_across_directories",
    "2848bb2": "unstaged_status_keeps_the_empty_index_column",
    "94ddfed": "truncated_branch_uses_all_but_the_label_gutter",
    "a696238": "duplicate_warning_never_displaces_a_cache_column",
    "2eff156": "pr_overlay_targets_the_printed_number",
    "5b86b7c": "local_release_wins_over_path",
    "cedb13f": "unbuilt_checkout_ignores_unrelated_binaries",
    "1aafdfa": "plugin_source_is_a_separate_slim_copy",
    "2733e2e": "stopping_one_child_is_equivalent_to_never_starting_it",
    "2c2b932": "full_height",
    "5ddb98a": "branch_fit",
    "fd91621": "narrow_pr",
    "4ec6efe": "reload_removes_only_the_sidebar_hook",
    "7f8de33": "cross_session",
    "3310303": "notice_focus",
    "6919535": "plugin_drift",
    "1d7aca0": "inert_notifications",
    "68d9037.seconds": "reset_precision",
    "4dedd1a": "archived_claude_copies_count_once_per_distinct_message",
    "4dedd1a.quota": "quota_requires_fresh_context_after_a_turn_change",
    "4dedd1a.compaction": "compaction_pair_survives_only_matching_turn_checkpoints",
    "4dedd1a.spawn": "spawned_usage_is_scoped_to_the_exact_root_and_turn",
}

# Older pins unavailable offline. Use the same locked baseline for both sides.
BASELINE_DEPS = {
    "3b126b3", "48249c2", "cc7a31e", "7ccc4e6", "df2f308", "2de3e3c", "3a843d9",
    "c5dc814", "4d00172", "d318f02", "6c43e41", "6b1266e", "e74bdf7", "abf829c",
    "6d2d510", "782bbae", "e60d462", "5b86b7c", "cedb13f", "2733e2e", "7f8de33",
    "3310303", "6919535", "1d7aca0", "2c2b932", "5ddb98a", "fd91621", "4ec6efe",
}


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def properties():
    # Only standalone test modules and functions directly inside mod tests.
    pattern = re.compile(
        r"^(?P<indent> *)(?:#\[test\]|#\[cfg\(test\)\])\n"
        r"(?P=indent)(?:fn|mod) property_(\w+).*?\n(?P=indent)\}$", re.M | re.S
    )
    found = {}
    for path in [*(ROOT / "src").rglob("*.rs"), *(ROOT / "tests").glob("*.rs")]:
        for match in pattern.finditer(path.read_text()):
            name = match[2]
            if name in found:
                raise ValueError(f"duplicate property {name}")
            found[name] = (path.relative_to(ROOT), match[0])
    return found


def adapt(rev, path, test):
    # Map tests to historical interfaces. Some parents could not receive
    # all the evidence that later APIs expose. Preserve the assertions.
    if path == Path("src/git.rs"):
        source = (ROOT / path).read_text()
        start = source.index("    fn fixture_git(")
        end = source.index("\n    #[test]", start)
        test = source[start:end] + "\n" + test
    if rev == "4dedd1a^" and path.name == "spawn_tests.rs":
        # The parent has the store fixtures but no spawn test module. Nest
        # the rollout helpers under tests so they can use its private checkpoint.
        fixtures = (ROOT / path).read_text().split("#[test]", 1)[0]
        fixtures = fixtures.replace("use super::tests::checkpoint;", "use super::checkpoint;")
        test = "    mod spawn_tests {\n" + fixtures + test + "\n}"
        path = Path("src/usage/history/store.rs")
    if rev == "48249c2^":
        test = test.replace("worktree_path_for(&root, slug, None)", "worktree_path_for(&root, slug)")
    if rev == "9ccaf4e^":
        test = test.replace("key(code), &mut state", "key(code), &mut state, &AtomicBool::new(false)")
    if rev.startswith("9ccaf4e"):
        test = test.replace("bottom_tab = tab;", "bottom_tab = tab.clone();")
    if rev.startswith(("d318f02", "6c43e41")):
        path = Path("src/tmux.rs")
    if rev.startswith("c5dc814"):
        path = Path("src/cli/doctor.rs")
    if rev == "4d00172^":
        test = test.replace("format_title(Some(repo), Some(branch), agent)", "format_title(Some(repo), agent)")
    if rev.startswith("6b1266e"):
        test = test.replace(r'decode_rows(&rows.join("\n"))', r'&rows.join("\n")')
        test = test.replace("let sessions = build_session_hierarchy", "let (sessions, _) = build_session_hierarchy")
    if rev == "e74bdf7^":
        test = test.replace("parse_pane_fields_with_processes(fields, Some(&ProcessSnapshot::from_ps_output(ps)))", "parse_pane_fields(fields)")
    if rev.startswith("cd98164"):
        test = test.replace("codex_started_at: 1000,", "").replace('codex_account: Some("fixture".into()),', "")
        test = test.replace("state.usage.cycle.lock().unwrap().end", "state.usage.cycle_end.load(Ordering::Relaxed)")
    if rev.startswith("6d40fd5"):
        test = test.replace("FetchOutcome", "Result<QuotaFetch, String>")
        test = test.replace("SubscriptionCadence::new(KIMI_ACTIVE_INTERVAL, Jitter::seeded(seconds))", "SubscriptionCadence::default()")
        args = "result.is_err(), start" if rev.endswith("^") else "&result, start, epoch"
        test = test.replace("cadence.settle(&result, start, epoch, false)", f"cadence.settle({args})")
    if rev.startswith("abf829c"):
        test = test.replace("state.global.selected_pane_row", "state.selected_agent_row")
        test = test.replace("state.global.apply_all", "state.apply_global_options")
    if rev.startswith("6d2d510"):
        path = Path("src/ui/agents.rs")
        test = re.sub(r"render_pane_lines_with_ports\(.*?\);",
                      "render_pane_lines(&pane, &PaneGitInfo::default(), None, false, false, "
                      "theme.border_active, width, &theme, 0, 0);", test, flags=re.S)
    if rev.startswith("2733e2e"):
        path = Path("src/cli/hook.rs")
        if rev.endswith("^"):
            test = test.replace("append_subagent(&list, kind(i), &i.to_string())", "append_subagent(&list, kind(i))")
            test = test.replace("remove_subagent(&all, &stopped.to_string())", "remove_last_subagent(&all, kind(stopped))")
    if rev.startswith(("3310303", "6919535")):
        test = test.replace('state.notices.hook_check_agents = vec!["claude".into()];', "")
    if rev.startswith("3310303"):
        path = Path("src/state.rs")
        test = test.replace("state.notices.claude_plugin_status.installed = true;",
                            "state.claude_plugin_installed_version = Some(crate::VERSION.into());")
        test = test.replace("state.notices.", "state.").replace("state.focus_state.", "state.")
    if rev == "6919535^":
        test = re.sub(r"state.notices.claude_plugin_status =\s+installed_plugin_status_from\([^;]+;",
                      "state.notices.claude_plugin_installed_version = installed_plugin_version_from(&registry);",
                      test)
        test = test.replace("EMBEDDED_PLUGIN_FILES.iter()",
                            '[("hook.sh", include_str!("../../hook.sh")), '
                            '("hooks/hooks.json", include_str!("../../hooks/hooks.json"))].iter()')
    return path, test


def run(tmp, fix, parent, prop):
    rev = fix.split(".")[0] + ("^" if parent else "")
    name = "property_" + CASES[fix]
    path, test = adapt(rev, *prop)
    with tempfile.TemporaryDirectory(dir=tmp) as folder:
        work = Path(folder)
        archive = git("archive", rev, "--", ".", ":!website", ":!docs", ":!fixtures")
        subprocess.run(["tar", "-xf", "-"], input=archive, cwd=work, check=True)
        if fix in BASELINE_DEPS:
            for file in ("Cargo.toml", "Cargo.lock"):
                (work / file).write_bytes(git("show", f"a8f07b0:{file}"))
        target = ["--lib"]
        if path.name == "launcher_properties.rs":
            # The shell tests share fixtures and need no historical Rust code.
            test = "mod launcher_properties {\n" + (ROOT / path).read_text() + "}\n"
            path = Path("src/lib.rs")
        if path.parts[0] == "tests":
            target = ["--test", "replay"]
            path = Path("tests/replay.rs")
            (work / path).touch()
            # Archive timestamps can predate the shared dependency cache.
            # Force Cargo to build this revision's executable for CLI tests.
            os.utime(work / "src/main.rs")
            os.utime(work / "src/lib.rs")
        else:
            # Compile only the requested test. Retain all production code and
            # test fixtures. No changes to snapshots or the working tree.
            for module in (work / "src").rglob("*.rs"):
                text = module.read_text()
                if "#[test]" in text:
                    module.write_text(re.sub(r"(?m)^( *)#\[test\]$", r"\1#[cfg(any())]", text))
        # Early activity writers used a hard-coded /tmp even during tests.
        activity = work / "src/activity.rs"
        if activity.exists():
            old = 'PathBuf::from(format!("/tmp/tmux-agent-activity{encoded}.log"))'
            new = 'std::env::temp_dir().join(format!("tmux-agent-activity{encoded}.log"))'
            activity.write_text(activity.read_text().replace(old, new))
        file = work / path
        source = file.read_text()
        if test.startswith("    "):
            start = source.index("mod tests {")
            pos = source.index("\n}", start)
            source = source[:pos] + "\n" + test + source[pos:]
        else:
            source += "\n" + test + "\n"
        file.write_text(source)
        env = os.environ.copy()
        for key in ("TMUX", "TMUX_PANE", "GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE",
                    "GIT_OPTIONAL_LOCKS", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY",
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_CONFIG_COUNT"):
            env.pop(key, None)
        env.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
        env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
        env["CARGO_TARGET_DIR"] = str(tmp / "target")
        env.update(CARGO_PROFILE_TEST_DEBUG="0", CARGO_INCREMENTAL="0",
                   INSTA_UPDATE="no", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        for key in ("HOME", "TMPDIR", "TMUX_TMPDIR", "TMUX_AGENT_ACTIVITY_DIR", "CODEX_HOME",
                    "DSH_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CONFIG_HOME"):
            directory = work / key
            directory.mkdir()
            env[key] = str(directory)
        # Some old shims could invoke real tools, including gh for a local Git query.
        for tool in ("tmux", "gh", "osascript", "notify-send", "terminal-notifier"):
            stub = work / "HOME" / tool
            stub.write_text("#!/bin/sh\nexit 1\n")
            stub.chmod(0o700)
        env["PATH"] = env["HOME"] + os.pathsep + env["PATH"]
        result = subprocess.run(
            ["cargo", "test", "--offline", "--locked", *target, name, "--", "--test-threads=1"],
            cwd=work, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        out = result.stdout
        expected = "FAILED" if parent else "ok"
        failed = re.search(
            r"^(assertion `left == right` failed|(?:retry|reset) assertion failed)", out, re.M
        )
        # The original narrow-pane defect was a debug-build arithmetic panic.
        if fix == "fd91621":
            failed = re.search(
                r"panicked at src/ui/bottom/git\.rs:\d+:\d+:\nattempt to subtract with overflow",
                out,
            )
        valid = (
            result.returncode == (101 if parent else 0)
            and "running 1 test\n" in out
            and re.search(rf"^test (?:.*::)?{name}(?:::.*)? \.\.\. {expected}$", out, re.M)
            and (not parent or failed)
        )
        sha = git("rev-parse", "--short", rev).decode().strip()
        print(f"{fix} {sha} {name} {expected if valid else 'INCONCLUSIVE'}", flush=True)
        if not valid:
            errors = re.findall(r"^error.*?(?=^\S|\Z)", out, re.M | re.S)
            print("".join(errors)[:3000] if "running 1 test" not in out else out[-1600:], flush=True)
        elif parent:
            print(out.split("panicked at ")[-1].split("note:")[0][:500].strip(), flush=True)
        return bool(valid)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--parents-only", action="store_true", help="check only the pre-fix assertion failures")
    group.add_argument("--fixes-only", action="store_true", help="check only the historical positive controls")
    parser.add_argument("cases", nargs="*", help="case keys from CASES (default all)")
    args = parser.parse_args()
    fixes = args.cases or list(CASES)
    props = properties()
    if set(fixes) - CASES.keys() or len(set(fixes)) != len(fixes):
        parser.error("unknown or repeated case")
    if "374d91a" in fixes and sys.platform != "darwin":
        parser.error("374d91a requires macOS. Select individual cases on other platforms.")
    if len(CASES) != len(props) or set(CASES.values()) != props.keys():
        parser.error("property names and CASES disagree")
    passed = 0
    with tempfile.TemporaryDirectory(prefix="replay-") as tmp:
        for fix in fixes:
            prop = props[CASES[fix]]
            red = args.fixes_only or run(Path(tmp), fix, True, prop)
            green = args.parents_only or run(Path(tmp), fix, False, prop)
            passed += red and green
    print(f"{passed}/{len(fixes)} cases matched the requested historical outcomes")
    return int(passed != len(fixes))


if __name__ == "__main__":
    sys.exit(main())
