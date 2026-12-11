//! End-to-end checks: a correct cluster survives, each planted bug is caught,
//! runs replay exactly, and shrinking keeps the failure.

use fine::faults::{Intensity, generate};
use fine::raft::Bug;
use fine::raft::Dest;
use fine::shrink::shrink;
use fine::sim::{Outcome, Settings, Violation, run, run_traced};

fn settings(seed: u64, nodes: usize, bugs: &[Bug]) -> Settings {
    let mut s = Settings::new(seed);
    s.raft.nodes = nodes;
    s.raft.bugs = bugs.to_vec();
    s
}

fn go(s: &Settings, intensity: Intensity) -> Outcome {
    let plan = generate(s.seed, s.raft.nodes, s.duration, intensity);
    run(s, &plan)
}

fn kind(v: &Violation) -> &'static str {
    match v {
        Violation::TwoLeaders { .. } => "two leaders",
        Violation::Diverged { .. } => "diverged",
        Violation::NotLinearizable { .. } => "not linearizable",
    }
}

#[test]
fn a_correct_cluster_survives_every_chaos_level() {
    for (intensity, seeds) in [
        (Intensity::LOW, 0..40),
        (Intensity::default(), 40..80),
        (Intensity::HIGH, 80..120),
    ] {
        for seed in seeds {
            for nodes in [3, 5] {
                let o = go(&settings(seed, nodes, &[]), intensity);
                assert!(o.violation.is_none(), "seed {seed}, {nodes} nodes: {:?}", o.violation);
                assert!(o.stats.completed > 0, "seed {seed}, {nodes} nodes made no progress");
            }
        }
    }
}

#[test]
fn stale_reads_are_caught() {
    let o = go(&settings(36, 5, &[Bug::StaleRead]), Intensity::default());
    assert!(
        matches!(o.violation, Some(Violation::NotLinearizable { .. })),
        "{:?}",
        o.violation
    );
}

#[test]
fn skipping_the_log_check_is_caught() {
    let o = go(&settings(0, 5, &[Bug::SkipLogCheck]), Intensity::default());
    assert!(o.violation.is_some());
}

#[test]
fn forgetting_the_vote_is_caught() {
    let o = go(&settings(54159, 5, &[Bug::ForgetVote]), Intensity::HIGH);
    assert!(
        matches!(o.violation, Some(Violation::TwoLeaders { .. })),
        "{:?}",
        o.violation
    );
}

#[test]
fn committing_an_old_term_is_caught_without_the_noop() {
    let mut s = settings(6, 3, &[Bug::CommitOldTerm]);
    s.raft.noop_on_election = false;
    let o = go(&s, Intensity::HIGH);
    assert!(o.violation.is_some());
}

#[test]
fn the_same_seed_replays_exactly() {
    for seed in [3, 17, 54159] {
        let s = settings(seed, 5, &[Bug::ForgetVote]);
        let a = serde_json::to_string(&go(&s, Intensity::HIGH)).unwrap_or_default();
        let b = serde_json::to_string(&go(&s, Intensity::HIGH)).unwrap_or_default();
        assert!(!a.is_empty());
        assert_eq!(a, b, "seed {seed} did not replay");
    }
}

#[test]
fn shrinking_keeps_the_failure_and_drops_faults() {
    for (seed, nodes, bug, intensity) in [
        (36, 5, Bug::StaleRead, Intensity::default()),
        (0, 5, Bug::SkipLogCheck, Intensity::default()),
        (54159, 5, Bug::ForgetVote, Intensity::HIGH),
    ] {
        let s = settings(seed, nodes, &[bug]);
        let plan = generate(seed, nodes, s.duration, intensity);
        let before = run(&s, &plan);
        let Some(original) = &before.violation else {
            panic!("seed {seed} should fail")
        };
        let Some(small) = shrink(&s, &plan) else {
            panic!("seed {seed} did not shrink")
        };
        assert!(
            small.plan.len() < plan.len(),
            "{bug:?}: {} faults left of {}",
            small.plan.len(),
            plan.len()
        );
        let Some(after) = &small.outcome.violation else {
            panic!("shrunk plan passes")
        };
        assert_eq!(kind(after), kind(original));
        // Replaying the shrunk plan gives the same result again.
        assert_eq!(run(&s, &small.plan).violation, small.outcome.violation);
    }
}

#[test]
fn tracing_a_run_does_not_change_it() {
    for seed in [3, 54159] {
        let s = settings(seed, 5, &[Bug::ForgetVote]);
        let plan = generate(seed, 5, s.duration, Intensity::HIGH);
        let plain = serde_json::to_string(&run(&s, &plan)).unwrap_or_default();
        let (traced, hops) = run_traced(&s, &plan);
        assert_eq!(plain, serde_json::to_string(&traced).unwrap_or_default());
        // Duplicates make extra hops, so there are at least as many hops as counted messages, and
        // every lost hop was counted as dropped.
        let between = |h: &&fine::sim::Hop| matches!((h.from, h.to), (Dest::Node(_), Dest::Node(_)));
        let sent = hops.iter().filter(between).count() as u64;
        let lost = hops.iter().filter(between).filter(|h| !h.delivered).count() as u64;
        assert!(
            sent >= traced.stats.messages,
            "{sent} hops, {} messages",
            traced.stats.messages
        );
        assert!(
            lost > 0 && lost <= traced.stats.dropped,
            "{lost} lost, {} dropped",
            traced.stats.dropped
        );
        assert!(hops.windows(2).all(|w| w[0].sent <= w[1].sent));
    }
}

/// FNV-1a, to fingerprint a run without depending on a hashing crate.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn a_seed_gives_the_same_run_on_every_platform() {
    // CI runs this on Linux, macOS and Windows. If any of them computes a
    // different delay, timeout or fault time, the fingerprint changes.
    let s = settings(2026, 5, &[]);
    let json = serde_json::to_string(&go(&s, Intensity::HIGH)).unwrap_or_default();
    assert_eq!(fnv1a(json.as_bytes()), 8_652_757_769_618_872_379);
}
