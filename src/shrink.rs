//! Shrinking a failing fault plan.
//!
//! A failing seed usually comes with dozens of faults, most of them
//! irrelevant. Faults are grouped into episodes (a crash with its restart, a
//! partition with its heal), and episodes are deleted with Zeller's ddmin:
//! first in large chunks, then in smaller ones, keeping any deletion after
//! which the run still fails with the same kind of violation, until no single
//! episode can go. The result is a local minimum, not the smallest possible
//! plan.
//!
//! Deleting a fault changes what happens after it: messages are delivered at
//! different times and timers fire in a different order. Each link and each
//! client has its own random stream to keep that ripple small, but a shrunk
//! plan is still a different run that fails for the same kind of reason, not
//! a cut-down copy of the original.

use crate::faults::{Fault, Planned};
use crate::sim::{Outcome, Settings, Violation, run};

/// The result of shrinking.
#[derive(Debug, Clone)]
pub struct Shrunk {
    /// The smallest failing plan found.
    pub plan: Vec<Planned>,
    /// Its outcome.
    pub outcome: Outcome,
    /// Runs performed while shrinking.
    pub runs: usize,
}

/// The kind of a violation, which a shrunk run must keep.
fn kind(v: &Violation) -> u8 {
    match v {
        Violation::TwoLeaders { .. } => 0,
        Violation::Diverged { .. } => 1,
        Violation::NotLinearizable { .. } => 2,
    }
}

/// Whether `g` undoes `f`.
fn undoes(f: &Fault, g: &Fault) -> bool {
    match (f, g) {
        (Fault::Crash { node }, Fault::Restart { node: m }) => node == m,
        (Fault::Partition { .. }, Fault::Heal) | (Fault::Lossy { .. }, Fault::Calm) => true,
        _ => false,
    }
}

/// Groups each fault with the later event that undoes it.
fn episodes(plan: &[Planned]) -> Vec<Vec<usize>> {
    let mut used = vec![false; plan.len()];
    let mut out = Vec::new();
    for i in 0..plan.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut ep = vec![i];
        if let Some(j) = (i + 1..plan.len()).find(|&j| !used[j] && undoes(&plan[i].fault, &plan[j].fault)) {
            used[j] = true;
            ep.push(j);
        }
        out.push(ep);
    }
    out
}

/// When the violation was detected. For a linearizability failure this is the
/// last answer in the shortest failing prefix: nothing after it can matter.
fn detected_at(v: &Violation) -> u64 {
    match v {
        Violation::TwoLeaders { at, .. } | Violation::Diverged { at, .. } => *at,
        Violation::NotLinearizable { ops, .. } => ops.iter().filter_map(|o| o.ret).max().unwrap_or(u64::MAX),
    }
}

/// Shrinks `plan`, which must fail under `settings`.
///
/// Returns `None` if the plan does not fail to begin with.
pub fn shrink(settings: &Settings, plan: &[Planned]) -> Option<Shrunk> {
    let mut outcome = run(settings, plan);
    let violation = outcome.violation.clone()?;
    let target = kind(&violation);
    let mut runs = 1;
    let mut eps: Vec<Vec<Planned>> = episodes(plan)
        .into_iter()
        .map(|ep| ep.into_iter().map(|i| plan[i].clone()).collect())
        .collect();
    let flatten = |eps: &[Vec<Planned>]| {
        let mut p: Vec<Planned> = eps.iter().flatten().cloned().collect();
        p.sort_by_key(|x| x.at);
        p
    };
    let mut attempt = |eps: &[Vec<Planned>], outcome: &mut Outcome| {
        let o = run(settings, &flatten(eps));
        runs += 1;
        let ok = o.violation.as_ref().map(kind) == Some(target);
        if ok {
            *outcome = o;
        }
        ok
    };

    // Episodes that start after the failure cannot have caused it.
    let at = detected_at(&violation);
    let before: Vec<Vec<Planned>> = eps.iter().filter(|ep| ep[0].at <= at).cloned().collect();
    if before.len() < eps.len() && attempt(&before, &mut outcome) {
        eps = before;
    }

    let mut n = 2;
    while !eps.is_empty() {
        let chunk = eps.len().div_ceil(n);
        let mut reduced = false;
        let starts: Vec<usize> = (0..eps.len()).step_by(chunk).collect();
        for &start in starts.iter().rev() {
            let end = (start + chunk).min(eps.len());
            let candidate: Vec<Vec<Planned>> = eps[..start].iter().chain(&eps[end..]).cloned().collect();
            if attempt(&candidate, &mut outcome) {
                eps = candidate;
                n = (n - 1).max(2);
                reduced = true;
                break;
            }
        }
        if !reduced {
            if n >= eps.len() {
                break;
            }
            n = (n * 2).min(eps.len());
        }
    }

    // Finally try single events, latest first. This drops the restart or the
    // heal that comes after the failure, and sometimes a fault whose undo
    // still matters on its own.
    let mut plan = flatten(&eps);
    let mut i = plan.len();
    while i > 0 {
        i -= 1;
        let mut candidate = plan.clone();
        candidate.remove(i);
        let o = run(settings, &candidate);
        runs += 1;
        if o.violation.as_ref().map(kind) == Some(target) {
            plan = candidate;
            outcome = o;
        }
    }
    Some(Shrunk { plan, outcome, runs })
}
