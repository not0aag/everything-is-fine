//! Linearizability checking for the client history.
//!
//! A history is linearizable if every operation can be given a single
//! instant between its call and its return such that, taken in that
//! order, the operations make sense for one copy of the store. The
//! search here is the Wing–Gong algorithm with Lowe's memoisation, as
//! used by Porcupine: walk the history, tentatively linearize operations
//! whose call has been seen, and backtrack when an operation's return is
//! reached before it was linearized. Keys are independent, so each key's
//! history is checked on its own (P-compositionality).
//!
//! Operations that never returned may have taken effect at any time after
//! their call, or never: a pending write is placed at the end if nothing
//! needs it earlier, and a pending read is dropped.

use std::collections::HashSet;

use crate::kv::{Key, Value};
use crate::sim::{Operation, Violation};

/// Result of checking one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A legal order exists.
    Linearizable,
    /// No legal order exists.
    Violation,
    /// The search gave up after its step budget.
    Unknown,
}

/// Search steps allowed per key before giving up.
pub const BUDGET: u64 = 20_000_000;

/// What checking a whole history found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// The first key that failed, if any.
    pub violation: Option<Violation>,
    /// Keys whose search ran out of [`BUDGET`] and were not decided.
    pub undecided: Vec<Key>,
}

/// Checks every key and reports the first violation.
///
/// For a key that fails, the reported operations are the shortest prefix of
/// its history that already fails: everything called up to the first moment
/// the history stops being linearizable, with operations still running at
/// that moment marked as pending. A prefix of a linearizable history is
/// always linearizable, so that cut never invents a violation.
pub fn check_history(history: &[Operation]) -> Report {
    let mut keys: Vec<Key> = history.iter().map(|o| o.key).collect();
    keys.sort_unstable();
    keys.dedup();
    let mut report = Report::default();
    for key in keys {
        let ops: Vec<Operation> = history.iter().filter(|o| o.key == key).cloned().collect();
        match check_key(&ops) {
            Verdict::Linearizable => {}
            Verdict::Unknown => report.undecided.push(key),
            Verdict::Violation => {
                let ops = shortest_failing_prefix(&ops);
                report.violation = Some(Violation::NotLinearizable { key, ops });
                break;
            }
        }
    }
    report
}

/// The history as it stood at time `t`.
fn prefix(ops: &[Operation], t: u64) -> Vec<Operation> {
    ops.iter()
        .filter(|o| o.call <= t)
        .map(|o| {
            let mut o = o.clone();
            if o.ret.is_some_and(|r| r > t) {
                o.ret = None;
                o.read = None;
            }
            o
        })
        .collect()
}

fn shortest_failing_prefix(ops: &[Operation]) -> Vec<Operation> {
    // A violation can only appear when an operation returns, and failing is
    // monotone in t, so binary search over return times.
    let mut times: Vec<u64> = ops.iter().filter_map(|o| o.ret).collect();
    times.sort_unstable();
    times.dedup();
    let (mut lo, mut hi) = (0, times.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if check_key(&prefix(ops, times[mid])) == Verdict::Violation {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    match times.get(lo) {
        Some(&t) => prefix(ops, t),
        None => ops.to_vec(),
    }
}

const HEAD: usize = 0;

/// Checks the operations on one key.
pub fn check_key(ops: &[Operation]) -> Verdict {
    // Pending reads constrain nothing.
    let ops: Vec<&Operation> = ops.iter().filter(|o| o.ret.is_some() || o.write.is_some()).collect();
    let n = ops.len();
    if n == 0 {
        return Verdict::Linearizable;
    }
    // Entries 1..=2n are calls and returns; 0 is the head, 2n+1 the tail.
    let mut ev: Vec<(u64, u8, usize)> = Vec::with_capacity(2 * n);
    for (i, o) in ops.iter().enumerate() {
        ev.push((o.call, 0, i));
        ev.push((o.ret.unwrap_or(u64::MAX), 1, i));
    }
    // At equal times calls come first, so touching operations count as
    // concurrent (the permissive reading).
    ev.sort_unstable();
    let tail = 2 * n + 1;
    let mut next: Vec<usize> = (1..=tail + 1).collect();
    let mut prev: Vec<usize> = (0..=tail).map(|i| i.saturating_sub(1)).collect();
    let mut is_call = vec![false; tail + 1];
    let mut op_of = vec![0usize; tail + 1];
    let mut ret_of = vec![0usize; n];
    for (k, &(_, kind, i)) in ev.iter().enumerate() {
        let e = k + 1;
        is_call[e] = kind == 0;
        op_of[e] = i;
        if kind == 1 {
            ret_of[i] = e;
        }
    }
    let unlink = |next: &mut Vec<usize>, prev: &mut Vec<usize>, e: usize| {
        let (p, q) = (prev[e], next[e]);
        next[p] = q;
        prev[q] = p;
    };
    let relink = |next: &mut Vec<usize>, prev: &mut Vec<usize>, e: usize| {
        let (p, q) = (prev[e], next[e]);
        next[p] = e;
        prev[q] = e;
    };

    let words = n.div_ceil(64);
    let mut done = vec![0u64; words];
    let mut state: Option<Value> = None;
    let mut stack: Vec<(usize, Option<Value>)> = Vec::new();
    let mut seen: HashSet<(Vec<u64>, Option<Value>)> = HashSet::new();
    let mut e = next[HEAD];
    let mut steps = 0u64;
    while next[HEAD] != tail {
        steps += 1;
        if steps > BUDGET {
            return Verdict::Unknown;
        }
        if is_call[e] {
            let i = op_of[e];
            let o = ops[i];
            let after = match (o.write, o.read) {
                (Some(v), _) => Some(Some(v)),
                (None, Some(r)) if r == state => Some(state),
                _ => None,
            };
            if let Some(new_state) = after {
                done[i / 64] |= 1 << (i % 64);
                if seen.insert((done.clone(), new_state)) {
                    stack.push((e, state));
                    state = new_state;
                    unlink(&mut next, &mut prev, e);
                    unlink(&mut next, &mut prev, ret_of[i]);
                    e = next[HEAD];
                    continue;
                }
                done[i / 64] &= !(1 << (i % 64));
            }
            e = next[e];
        } else {
            // Reached the return of an operation not yet linearized.
            let Some((c, s)) = stack.pop() else {
                return Verdict::Violation;
            };
            let i = op_of[c];
            state = s;
            done[i / 64] &= !(1 << (i % 64));
            relink(&mut next, &mut prev, ret_of[i]);
            relink(&mut next, &mut prev, c);
            e = next[c];
        }
    }
    Verdict::Linearizable
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(call: u64, ret: Option<u64>, v: Value) -> Operation {
        Operation {
            client: 0,
            key: 0,
            write: Some(v),
            call,
            ret,
            read: None,
        }
    }

    fn r(call: u64, ret: u64, got: Option<Value>) -> Operation {
        Operation {
            client: 1,
            key: 0,
            write: None,
            call,
            ret: Some(ret),
            read: Some(got),
        }
    }

    #[test]
    fn sequential_history() {
        let h = [w(0, Some(1), 1), r(2, 3, Some(1)), w(4, Some(5), 2), r(6, 7, Some(2))];
        assert_eq!(check_key(&h), Verdict::Linearizable);
    }

    #[test]
    fn stale_read_after_a_completed_write_is_caught() {
        let h = [w(0, Some(1), 1), w(2, Some(3), 2), r(4, 5, Some(1))];
        assert_eq!(check_key(&h), Verdict::Violation);
    }

    #[test]
    fn concurrent_operations_may_go_either_way() {
        // The read overlaps the second write, so it may see either value.
        let h = [w(0, Some(1), 1), w(2, Some(6), 2), r(3, 5, Some(1))];
        assert_eq!(check_key(&h), Verdict::Linearizable);
        let h = [w(0, Some(1), 1), w(2, Some(6), 2), r(3, 5, Some(2))];
        assert_eq!(check_key(&h), Verdict::Linearizable);
    }

    #[test]
    fn reading_a_value_never_written_is_caught() {
        assert_eq!(check_key(&[r(0, 1, Some(9))]), Verdict::Violation);
        assert_eq!(check_key(&[r(0, 1, None)]), Verdict::Linearizable);
    }

    #[test]
    fn values_cannot_flip_back() {
        // Two reads, one after the other, see 2 then 1: impossible once 2
        // was written after 1.
        let h = [
            w(0, Some(10), 1),
            w(1, Some(10), 2),
            r(11, 12, Some(2)),
            r(13, 14, Some(1)),
        ];
        assert_eq!(check_key(&h), Verdict::Violation);
    }

    #[test]
    fn pending_writes_may_or_may_not_have_happened() {
        let h = [w(0, None, 1), r(5, 6, Some(1))];
        assert_eq!(check_key(&h), Verdict::Linearizable);
        let h = [w(0, None, 1), r(5, 6, None)];
        assert_eq!(check_key(&h), Verdict::Linearizable);
        // But not before it was called.
        let h = [r(0, 1, Some(1)), w(5, None, 1)];
        assert_eq!(check_key(&h), Verdict::Violation);
    }

    /// Builds a linearizable history: three clients, each operation takes
    /// effect at a random instant inside its own interval, and reads return
    /// what a single register held at that instant.
    fn random_history(seed: u64, per_client: usize) -> Vec<Operation> {
        let mut rng = crate::rng::Rng::new(seed);
        let mut ops = Vec::new();
        let mut points = Vec::new();
        for client in 0..3 {
            let mut t = rng.range(0, 50);
            for _ in 0..per_client {
                let call = t;
                let point = call + rng.range(1, 40);
                let ret = point + rng.range(1, 40);
                let write = rng.chance(0.5).then(|| rng.range(1, 1_000_000));
                points.push((point, ops.len()));
                ops.push(Operation {
                    client,
                    key: 0,
                    write,
                    call,
                    ret: Some(ret),
                    read: None,
                });
                t = ret + rng.range(1, 30);
            }
        }
        points.sort_unstable();
        let mut value = None;
        for (_, i) in points {
            match ops[i].write {
                Some(v) => value = Some(v),
                None => ops[i].read = Some(value),
            }
        }
        ops
    }

    #[test]
    fn the_reported_prefix_ends_at_the_bad_read() {
        let mut h = vec![w(0, Some(1), 1), w(2, Some(3), 2), r(4, 5, Some(1))];
        h.extend((0..20).map(|i| w(10 + 2 * i, Some(11 + 2 * i), 100 + i)));
        let Some(Violation::NotLinearizable { ops, .. }) = check_history(&h).violation else {
            panic!("expected a violation");
        };
        assert_eq!(ops.len(), 3);
        assert_eq!(check_key(&ops), Verdict::Violation);
    }

    #[test]
    fn long_random_linearizable_histories_pass() {
        for seed in 0..50 {
            let h = random_history(seed, 200);
            assert_eq!(check_key(&h), Verdict::Linearizable, "seed {seed}");
        }
    }

    #[test]
    fn corrupting_one_read_is_caught() {
        for seed in 0..50 {
            let mut h = random_history(seed, 200);
            let i = h.iter().rposition(|o| o.write.is_none()).expect("a read");
            h[i].read = Some(Some(0)); // 0 is never written
            assert_eq!(check_key(&h), Verdict::Violation, "seed {seed}");
        }
    }
}
