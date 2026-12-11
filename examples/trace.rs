//! Shrinks a failing run and writes it, with every message, as JSON for drawing.
//!
//! ```text
//! cargo run --release --example trace -- 54159 forget-vote > run.json
//! ```
//!
//! The arguments are a seed and a planted bug (`forget-vote`, `stale-read`, `skip-log-check` or
//! `commit-old-term`). The cluster has five nodes and high chaos, as in the README.

use std::process::ExitCode;

use fine::faults::{Intensity, generate};
use fine::raft::Bug;
use fine::shrink::shrink;
use fine::sim::{Settings, run_traced};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(seed), Some(bug)) = (args.first().and_then(|a| a.parse::<u64>().ok()), args.get(1)) else {
        eprintln!("usage: trace <seed> <bug>");
        return ExitCode::FAILURE;
    };
    let bug = match bug.as_str() {
        "forget-vote" => Bug::ForgetVote,
        "stale-read" => Bug::StaleRead,
        "skip-log-check" => Bug::SkipLogCheck,
        "commit-old-term" => Bug::CommitOldTerm,
        other => {
            eprintln!("unknown bug {other}");
            return ExitCode::FAILURE;
        }
    };
    let mut s = Settings::new(seed);
    s.raft.bugs.push(bug);
    let plan = generate(seed, s.raft.nodes, s.duration, Intensity::HIGH);
    let Some(small) = shrink(&s, &plan) else {
        eprintln!("seed {seed} does not fail with that bug");
        return ExitCode::FAILURE;
    };
    let (outcome, hops) = run_traced(&s, &small.plan);
    eprintln!(
        "{} faults shrunk to {} in {} runs; {} messages traced",
        plan.len(),
        small.plan.len(),
        small.runs,
        hops.len()
    );
    let doc = serde_json::json!({ "plan_before": plan, "outcome": outcome, "hops": hops });
    match serde_json::to_string(&doc) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cannot write JSON: {e}");
            ExitCode::FAILURE
        }
    }
}
