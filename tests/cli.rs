//! The command-line tool's exit codes and output.

use std::process::Command;

fn fine(args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fine"))
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.code().unwrap_or(-1), text)
}

#[test]
fn a_clean_run_exits_zero() {
    let (code, text) = fine(&["run", "--seed", "7", "--seconds", "5"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("Everything is fine."), "{text}");
}

#[test]
fn a_violation_exits_one() {
    let (code, text) = fine(&["run", "--seed", "36", "--bug", "stale-read"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("Everything is not fine"), "{text}");
}

#[test]
fn bad_arguments_exit_two() {
    let (code, _) = fine(&["run", "--nodes", "0"]);
    assert_eq!(code, 2);
}

#[test]
fn shrink_writes_a_timeline() {
    let dir = std::env::temp_dir().join(format!("fine-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let svg = dir.join("t.svg");
    let path = svg.to_string_lossy().into_owned();
    let (code, text) = fine(&["shrink", "--seed", "36", "--bug", "stale-read", "--svg", &path]);
    assert_eq!(code, 1, "{text}");
    let body = std::fs::read_to_string(&svg).unwrap_or_default();
    assert!(body.starts_with("<svg") && body.trim_end().ends_with("</svg>"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explore_reports_failing_seeds() {
    let (code, text) = fine(&["explore", "--seeds", "200", "--bug", "skip-log-check"]);
    assert_eq!(code, 1, "{text}");
}
