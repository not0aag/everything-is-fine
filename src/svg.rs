//! A timeline picture of one run, as standalone SVG.
//!
//! One row per node shows its role over time (follower, candidate, leader,
//! or down), shaded where the node was cut off from the majority side of a
//! partition. Faults are numbered along the top, matching the story the CLI
//! prints. When the history is not linearizable, a second panel shows the
//! last operations on the offending key before the checker gave up on it,
//! one row per operation.

use std::fmt::Write;

use crate::faults::Fault;
use crate::raft::Role;
use crate::sim::{Mark, Outcome, Violation, fmt_t};

const W: f64 = 960.0;
const LEFT: f64 = 64.0;
const RIGHT: f64 = 24.0;
const ROW: f64 = 26.0;
const FONT: &str = "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace";

#[derive(Clone, Copy, PartialEq)]
enum State {
    Down,
    Up(Role),
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Operations shown in the client panel.
const SHOWN_OPS: usize = 8;

/// When the violation was detected.
fn detected(v: &Violation) -> u64 {
    match v {
        Violation::TwoLeaders { at, .. } | Violation::Diverged { at, .. } => *at,
        Violation::NotLinearizable { ops, .. } => ops.iter().filter_map(|o| o.ret).max().unwrap_or(0),
    }
}

/// The window worth drawing: the run, or the few seconds around a failure.
pub fn window(o: &Outcome) -> (u64, u64) {
    match &o.violation {
        None => (0, o.end),
        Some(Violation::NotLinearizable { ops, .. }) => {
            let first = ops.len().saturating_sub(SHOWN_OPS);
            let start = ops[first..].iter().map(|o| o.call).min().unwrap_or(0);
            let end = detected(o.violation.as_ref().unwrap_or_else(|| unreachable!()));
            (start.saturating_sub(150_000), end + 150_000)
        }
        Some(v) => {
            let at = detected(v);
            (at.saturating_sub(3_000_000), at + 300_000)
        }
    }
}

/// Draws the run between `from` and `until` (see [`window`]).
pub fn timeline(o: &Outcome, from: u64, until: u64) -> String {
    let nodes = o.settings.raft.nodes;
    let until = until.max(from + 1);
    let x = |t: u64| LEFT + (W - LEFT - RIGHT) * ((t.clamp(from, until) - from) as f64 / (until - from) as f64);

    // Role intervals per node, and isolation intervals.
    let mut spans: Vec<Vec<(u64, u64, State)>> = vec![Vec::new(); nodes];
    let mut current: Vec<(u64, State)> = vec![(0, State::Up(Role::Follower)); nodes];
    let mut cut: Vec<Vec<(u64, u64)>> = vec![Vec::new(); nodes];
    let mut cut_since: Vec<Option<u64>> = vec![None; nodes];
    let mut faults = Vec::new();
    let mut close = |n: usize, t: u64, next: State, spans: &mut Vec<Vec<(u64, u64, State)>>| {
        let (since, st) = current[n];
        if t > since {
            spans[n].push((since, t, st));
        }
        current[n] = (t, next);
    };
    for m in &o.marks {
        match m {
            Mark::Role { t, node, role, .. } => close(*node, *t, State::Up(*role), &mut spans),
            Mark::Fault { t, fault, story } => {
                faults.push((*t, story.clone()));
                match fault {
                    Fault::Crash { node } => close(*node, *t, State::Down, &mut spans),
                    Fault::Partition { groups } => {
                        let ones = groups.iter().filter(|g| **g == 1).count();
                        let minority = u8::from(ones * 2 < groups.len());
                        for (n, g) in groups.iter().enumerate() {
                            if *g == minority && cut_since[n].is_none() {
                                cut_since[n] = Some(*t);
                            } else if *g != minority {
                                if let Some(s) = cut_since[n].take() {
                                    cut[n].push((s, *t));
                                }
                            }
                        }
                    }
                    Fault::Heal => {
                        for n in 0..nodes {
                            if let Some(s) = cut_since[n].take() {
                                cut[n].push((s, *t));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    for n in 0..nodes {
        close(n, until, State::Down, &mut spans);
        if let Some(s) = cut_since[n] {
            cut[n].push((s, until));
        }
    }

    let ops = match &o.violation {
        Some(Violation::NotLinearizable { key, ops }) => Some((*key, &ops[ops.len().saturating_sub(SHOWN_OPS)..])),
        _ => None,
    };
    let rows = ops.map_or(0, |(_, ops)| ops.len());
    let top = 64.0;
    let nodes_h = nodes as f64 * ROW;
    let ops_top = top + nodes_h + 56.0;
    let height = match ops {
        Some(_) => ops_top + rows as f64 * ROW + 56.0,
        None => top + nodes_h + 68.0,
    };

    let mut s = String::new();
    let _ = writeln!(
        s,
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {height}" font-family="{FONT}" font-size="11">"##
    );
    let _ = writeln!(s, r##"<rect width="{W}" height="{height}" fill="#fbfaf7"/>"##);
    let title = match &o.violation {
        Some(v) => esc(&v.describe()),
        None => "no violation".to_string(),
    };
    let _ = writeln!(
        s,
        r##"<text x="{LEFT}" y="22" font-size="13" fill="#1d1d1b">seed {} · {}</text>"##,
        o.settings.seed, title
    );

    // Time axis.
    let step = [100_000u64, 250_000, 500_000, 1_000_000, 2_000_000, 5_000_000]
        .into_iter()
        .find(|s| (until - from) / s <= 10)
        .unwrap_or(10_000_000);
    let axis_y = top + nodes_h + 18.0;
    let mut t = from.div_ceil(step) * step;
    while t <= until {
        let xx = x(t);
        let _ = writeln!(
            s,
            r##"<line x1="{xx:.1}" y1="{}" x2="{xx:.1}" y2="{}" stroke="#e4e1da"/>"##,
            top - 6.0,
            top + nodes_h
        );
        let _ = writeln!(
            s,
            r##"<text x="{xx:.1}" y="{axis_y}" text-anchor="middle" fill="#77736a">{}</text>"##,
            axis_label(t)
        );
        t += step;
    }

    // Fault markers.
    // Faults that land within a few pixels of each other share one label.
    let shown: Vec<(usize, u64, &String)> = faults
        .iter()
        .enumerate()
        .filter(|(_, (t, _))| (from..=until).contains(t))
        .map(|(i, (t, story))| (i + 1, *t, story))
        .collect();
    let mut groups: Vec<Vec<(usize, u64, &String)>> = Vec::new();
    for f in shown {
        match groups.last_mut() {
            Some(g) if x(f.1) - x(g[0].1) < 24.0 => g.push(f),
            _ => groups.push(vec![f]),
        }
    }
    for g in &groups {
        for &(i, t, story) in g {
            let xx = x(t);
            let _ = writeln!(
                s,
                r##"<g><title>{i}. {}: {}</title><line x1="{xx:.1}" y1="{}" x2="{xx:.1}" y2="{}" stroke="#b8b2a5" stroke-dasharray="2 3"/></g>"##,
                fmt_t(t),
                esc(story),
                top - 10.0,
                top + nodes_h,
            );
        }
        let (first, last) = (g[0], g[g.len() - 1]);
        let label = if g.len() == 1 {
            first.0.to_string()
        } else {
            format!("{}-{}", first.0, last.0)
        };
        let _ = writeln!(
            s,
            r##"<text x="{:.1}" y="{}" text-anchor="middle" fill="#6b665c">{label}</text>"##,
            (x(first.1) + x(last.1)) / 2.0,
            top - 14.0,
        );
    }

    // Node rows.
    for n in 0..nodes {
        let y = top + n as f64 * ROW;
        let mid = y + ROW / 2.0;
        let _ = writeln!(
            s,
            r##"<text x="{}" y="{}" text-anchor="end" fill="#1d1d1b">n{n}</text>"##,
            LEFT - 12.0,
            mid + 4.0
        );
        for &(a, b) in cut[n].iter().filter(|&&(a, b)| b > from && a < until) {
            let _ = writeln!(
                s,
                r##"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="#ece6f5"/>"##,
                x(a),
                y + 2.0,
                (x(b) - x(a)).max(0.5),
                ROW - 4.0
            );
        }
        for &(a, b, st) in spans[n].iter().filter(|&&(a, b, _)| b > from && a < until) {
            let (x0, x1) = (x(a), x(b));
            let w = (x1 - x0).max(0.8);
            match st {
                State::Down => {
                    let _ = writeln!(
                        s,
                        r##"<line x1="{x0:.1}" y1="{mid:.1}" x2="{x1:.1}" y2="{mid:.1}" stroke="#c9483b" stroke-width="1" stroke-dasharray="1 3"/>"##
                    );
                }
                State::Up(Role::Follower) => {
                    let _ = writeln!(
                        s,
                        r##"<rect x="{x0:.1}" y="{:.1}" width="{w:.1}" height="4" fill="#cfcabf"/>"##,
                        mid - 2.0
                    );
                }
                State::Up(Role::Candidate) => {
                    let _ = writeln!(
                        s,
                        r##"<rect x="{x0:.1}" y="{:.1}" width="{w:.1}" height="10" fill="#e0a63a"/>"##,
                        mid - 5.0
                    );
                }
                State::Up(Role::Leader) => {
                    let _ = writeln!(
                        s,
                        r##"<rect x="{x0:.1}" y="{:.1}" width="{w:.1}" height="14" fill="#2f5d8a"/>"##,
                        mid - 7.0
                    );
                }
            }
        }
    }

    // Violation marker.
    if let Some(v) = &o.violation {
        let xx = x(detected(v));
        let bottom = if ops.is_some() {
            ops_top + rows as f64 * ROW
        } else {
            top + nodes_h
        };
        let _ = writeln!(
            s,
            r##"<line x1="{xx:.1}" y1="{}" x2="{xx:.1}" y2="{bottom}" stroke="#c9483b" stroke-width="1.5"/>"##,
            top - 6.0
        );
    }

    // Client operations on the failing key, one row each.
    if let Some((key, ops)) = ops {
        let _ = writeln!(
            s,
            r##"<text x="{LEFT}" y="{}" fill="#1d1d1b">last {} operations on key {key} before the history stops making sense</text>"##,
            ops_top - 12.0,
            ops.len()
        );
        for (i, op) in ops.iter().enumerate() {
            let y = ops_top + i as f64 * ROW;
            let x0 = x(op.call);
            let x1 = x(op.ret.unwrap_or(until));
            let (fill, what) = match (op.write, op.read) {
                (Some(v), _) => ("#2f5d8a", format!("write {v}")),
                (None, Some(Some(v))) => ("#3f8a5a", format!("read {v}")),
                (None, Some(None)) => ("#3f8a5a", "read (none)".to_string()),
                (None, None) => ("#3f8a5a", "read".to_string()),
            };
            let opacity = if op.ret.is_some() { 0.9 } else { 0.3 };
            let what = if op.ret.is_some() {
                what
            } else {
                format!("{what}, pending")
            };
            // Keep the label on the canvas: if it would run off the right edge,
            // put it to the left of the bar instead.
            let room = W - RIGHT - x1;
            let (lx, anchor) = if room > 7.5 * what.len() as f64 + 8.0 {
                (x1 + 6.0, "start")
            } else {
                (x0 - 6.0, "end")
            };
            let _ = writeln!(
                s,
                r##"<text x="{}" y="{}" text-anchor="end" fill="#1d1d1b">c{}</text><rect x="{x0:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="2" fill="{fill}" fill-opacity="{opacity}"/><text x="{lx:.1}" y="{:.1}" text-anchor="{anchor}" fill="#1d1d1b">{what}</text>"##,
                LEFT - 12.0,
                y + ROW / 2.0 + 4.0,
                op.client,
                y + 6.0,
                (x1 - x0).max(2.0),
                ROW - 12.0,
                y + ROW / 2.0 + 4.0
            );
        }
    }

    // Legend.
    let ly = height - 18.0;
    let _ = writeln!(
        s,
        r##"<g fill="#6b665c"><rect x="{LEFT}" y="{}" width="18" height="4" fill="#cfcabf"/><text x="{}" y="{ly}">follower</text><rect x="{}" y="{}" width="18" height="10" fill="#e0a63a"/><text x="{}" y="{ly}">candidate</text><rect x="{}" y="{}" width="18" height="14" fill="#2f5d8a"/><text x="{}" y="{ly}">leader</text><line x1="{}" y1="{}" x2="{}" y2="{}" stroke="#c9483b" stroke-dasharray="1 3"/><text x="{}" y="{ly}">down</text><rect x="{}" y="{}" width="18" height="12" fill="#ece6f5"/><text x="{}" y="{ly}">cut off from the majority</text><line x1="{}" y1="{}" x2="{}" y2="{}" stroke="#c9483b" stroke-width="1.5"/><text x="{}" y="{ly}">violation</text></g>"##,
        ly - 6.0,
        LEFT + 24.0,
        LEFT + 96.0,
        ly - 9.0,
        LEFT + 120.0,
        LEFT + 200.0,
        ly - 11.0,
        LEFT + 224.0,
        LEFT + 280.0,
        ly - 4.0,
        LEFT + 298.0,
        ly - 4.0,
        LEFT + 304.0,
        LEFT + 350.0,
        ly - 10.0,
        LEFT + 374.0,
        LEFT + 548.0,
        ly - 8.0,
        LEFT + 548.0,
        ly + 2.0,
        LEFT + 556.0
    );
    s.push_str("</svg>\n");
    s
}

/// "1.25 s" rather than "1.250s" for the time axis.
fn axis_label(us: u64) -> String {
    let ms = us / 1_000;
    let mut t = format!("{}.{:03}", ms / 1_000, ms % 1_000);
    while t.ends_with('0') {
        t.pop();
    }
    if t.ends_with('.') {
        t.pop();
    }
    format!("{t} s")
}
