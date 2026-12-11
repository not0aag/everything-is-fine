//! Runs 10,000 seeds of a three-node cluster at high chaos for each planted bug and prints the
//! failing seeds as CSV, for the seed map in the README.
//!
//! ```text
//! cargo run --release --example seedmap > seeds.csv
//! ```

use rayon::prelude::*;

use fine::faults::{Intensity, generate};
use fine::raft::Bug;
use fine::sim::{Settings, Violation, run};

const SEEDS: u64 = 10_000;

fn main() {
    let cases: [(&str, Option<Bug>, bool); 5] = [
        ("no bug", None, true),
        ("skip-log-check", Some(Bug::SkipLogCheck), true),
        ("stale-read", Some(Bug::StaleRead), true),
        ("commit-old-term --no-noop", Some(Bug::CommitOldTerm), false),
        ("forget-vote", Some(Bug::ForgetVote), true),
    ];
    println!("case,seed,violation");
    for (name, bug, noop) in cases {
        let mut failed: Vec<(u64, &str)> = (0..SEEDS)
            .into_par_iter()
            .filter_map(|seed| {
                let mut s = Settings::new(seed);
                s.raft.nodes = 3;
                s.raft.bugs.extend(bug);
                s.raft.noop_on_election = noop;
                let plan = generate(seed, s.raft.nodes, s.duration, Intensity::HIGH);
                run(&s, &plan).violation.map(|v| {
                    let kind = match v {
                        Violation::TwoLeaders { .. } => "two leaders",
                        Violation::Diverged { .. } => "logs diverged",
                        Violation::NotLinearizable { .. } => "not linearizable",
                    };
                    (seed, kind)
                })
            })
            .collect();
        failed.sort_unstable();
        eprintln!("{name}: {} of {SEEDS} failed", failed.len());
        for (seed, kind) in failed {
            println!("{name},{seed},{kind}");
        }
    }
}
