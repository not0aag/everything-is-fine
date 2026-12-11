//! `fine`: run, explore and shrink simulated Raft clusters.

/// `println!` that exits quietly when stdout is closed, as it is under
/// `fine explore | head`.
macro_rules! out {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        if writeln!(std::io::stdout(), $($arg)*).is_err() {
            std::process::exit(0);
        }
    }};
}

/// Operations printed for a linearizability failure.
const SHOWN_OPS: usize = 12;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand, ValueEnum};
use rayon::prelude::*;

use fine::faults::{Intensity, Planned, generate, narrate};
use fine::raft::Bug;
use fine::shrink::shrink;
use fine::sim::{Outcome, Settings, Violation, fmt_t, run};

#[derive(Parser)]
#[command(version, about = "Deterministic simulation testing for a Raft key-value store")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run one seed and tell its story.
    Run {
        /// Seed for every random choice in the run.
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[command(flatten)]
        cluster: Cluster,
        /// Write a timeline picture.
        #[arg(long)]
        svg: Option<PathBuf>,
        /// Print the whole outcome as JSON instead of the story.
        #[arg(long)]
        json: bool,
    },
    /// Run many seeds in parallel and report the ones that fail.
    Explore {
        /// How many seeds to try.
        #[arg(long, default_value_t = 10_000)]
        seeds: u64,
        /// First seed.
        #[arg(long, default_value_t = 0)]
        from: u64,
        #[command(flatten)]
        cluster: Cluster,
    },
    /// Cut a failing seed's faults down to the ones that matter.
    Shrink {
        /// The failing seed.
        #[arg(long)]
        seed: u64,
        #[command(flatten)]
        cluster: Cluster,
        /// Write a timeline picture of the shrunk run.
        #[arg(long)]
        svg: Option<PathBuf>,
        /// Print the shrunk run as JSON instead of the story.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args, Clone)]
struct Cluster {
    /// Cluster size.
    #[arg(long, default_value_t = 5)]
    nodes: usize,
    /// Switch on a deliberate bug (repeatable).
    #[arg(long = "bug", value_enum)]
    bugs: Vec<Bug>,
    /// Don't append a no-op entry when a leader is elected.
    #[arg(long)]
    no_noop: bool,
    /// How often faults happen.
    #[arg(long, value_enum, default_value_t = Chaos::Medium)]
    chaos: Chaos,
    /// Simulated seconds per run.
    #[arg(long, default_value_t = 20)]
    seconds: u64,
}

#[derive(Clone, Copy, ValueEnum)]
enum Chaos {
    Low,
    Medium,
    High,
}

impl Cluster {
    fn settings(&self, seed: u64) -> Settings {
        let mut s = Settings::new(seed);
        s.raft.nodes = self.nodes;
        s.raft.bugs = self.bugs.clone();
        s.raft.noop_on_election = !self.no_noop;
        s.duration = self.seconds * 1_000_000;
        s
    }

    fn plan(&self, s: &Settings) -> Vec<Planned> {
        let intensity = match self.chaos {
            Chaos::Low => Intensity::LOW,
            Chaos::Medium => Intensity::default(),
            Chaos::High => Intensity::HIGH,
        };
        generate(s.seed, s.raft.nodes, s.duration, intensity)
    }

    fn check(&self) -> Result<(), String> {
        if !(1..=9).contains(&self.nodes) {
            return Err("--nodes must be between 1 and 9".into());
        }
        if self.seconds == 0 || self.seconds > 3600 {
            return Err("--seconds must be between 1 and 3600".into());
        }
        Ok(())
    }
}

fn story(plan: &[Planned]) {
    for (i, p) in plan.iter().enumerate() {
        out!("{:>4}  {:>8}  {}", i + 1, fmt_t(p.at), narrate(p));
    }
}

fn verdict(o: &Outcome) {
    let st = &o.stats;
    out!(
        "\n{} entries committed, {} of {} client operations answered, {} elections, {} of {} messages lost.",
        st.committed,
        st.completed,
        st.completed + st.pending,
        st.elections,
        st.dropped,
        st.messages
    );
    if st.undecided_keys > 0 {
        out!(
            "The checker ran out of steps on {} key(s); the history of those keys was not checked.",
            st.undecided_keys
        );
    }
    match &o.violation {
        None if st.undecided_keys > 0 => out!("Everything is probably fine."),
        None => out!("Everything is fine."),
        Some(v) => {
            out!("Everything is not fine: {}.", v.describe());
            if let Violation::NotLinearizable { ops, .. } = v {
                let skip = ops.len().saturating_sub(SHOWN_OPS);
                if skip > 0 {
                    out!("\n  ({skip} earlier operations not shown; --json has them all)");
                }
                out!(
                    "{}  {:<6}  {:<12}  {:>8}  {:>8}",
                    if skip > 0 { "" } else { "\n" },
                    "client",
                    "operation",
                    "called",
                    "answered"
                );
                for op in &ops[skip..] {
                    let what = match (op.write, op.read) {
                        (Some(v), _) => format!("write {v}"),
                        (None, Some(Some(v))) => format!("read {v}"),
                        (None, Some(None)) => "read (none)".to_string(),
                        (None, None) => "read".to_string(),
                    };
                    let ret = op.ret.map_or("pending".to_string(), fmt_t);
                    out!("  c{:<5}  {:<12}  {:>8}  {:>8}", op.client, what, fmt_t(op.call), ret);
                }
            }
        }
    }
}

fn write_svg(path: &PathBuf, o: &Outcome) -> Result<(), String> {
    let (from, until) = fine::svg::window(o);
    std::fs::write(path, fine::svg::timeline(o, from, until)).map_err(|e| format!("{}: {e}", path.display()))?;
    eprintln!("wrote {}", path.display());
    Ok(())
}

fn main() -> ExitCode {
    match real_main() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("fine: {e}");
            ExitCode::from(2)
        }
    }
}

/// Returns whether everything was fine.
fn real_main() -> Result<bool, String> {
    match Cli::parse().cmd {
        Cmd::Run {
            seed,
            cluster,
            svg,
            json,
        } => {
            cluster.check()?;
            let s = cluster.settings(seed);
            let plan = cluster.plan(&s);
            let o = run(&s, &plan);
            if json {
                out!("{}", serde_json::to_string_pretty(&o).map_err(|e| e.to_string())?);
            } else {
                out!("seed {seed}, {} nodes, {} faults planned\n", s.raft.nodes, plan.len());
                story(&plan);
                verdict(&o);
            }
            if let Some(p) = svg {
                write_svg(&p, &o)?;
            }
            Ok(o.violation.is_none())
        }
        Cmd::Explore { seeds, from, cluster } => {
            cluster.check()?;
            let t0 = Instant::now();
            let results: Vec<(u64, Option<String>, bool)> = (from..from.saturating_add(seeds))
                .into_par_iter()
                .map(|seed| {
                    let s = cluster.settings(seed);
                    let o = run(&s, &cluster.plan(&s));
                    (seed, o.violation.map(|v| v.describe()), o.stats.undecided_keys > 0)
                })
                .collect();
            let undecided = results.iter().filter(|r| r.1.is_none() && r.2).count();
            let mut failed: Vec<(u64, String)> = results
                .into_iter()
                .filter_map(|(seed, v, _)| v.map(|v| (seed, v)))
                .collect();
            failed.sort_unstable();
            out!(
                "{} of {seeds} seeds failed ({:.2?}, {} threads).",
                failed.len(),
                t0.elapsed(),
                rayon::current_num_threads()
            );
            for (seed, why) in failed.iter().take(10) {
                out!("  seed {seed}: {why}");
            }
            if failed.len() > 10 {
                out!("  ... and {} more", failed.len() - 10);
            }
            if undecided > 0 {
                out!("{undecided} passing seeds had a key the checker gave up on.");
            }
            Ok(failed.is_empty())
        }
        Cmd::Shrink {
            seed,
            cluster,
            svg,
            json,
        } => {
            cluster.check()?;
            let s = cluster.settings(seed);
            let plan = cluster.plan(&s);
            let Some(r) = shrink(&s, &plan) else {
                out!("Seed {seed} does not fail with these settings, so there is nothing to shrink.");
                return Ok(true);
            };
            if json {
                out!(
                    "{}",
                    serde_json::to_string_pretty(&r.outcome).map_err(|e| e.to_string())?
                );
            } else {
                out!(
                    "seed {seed}: {} faults cut to {} in {} runs\n",
                    plan.len(),
                    r.plan.len(),
                    r.runs
                );
                story(&r.plan);
                verdict(&r.outcome);
            }
            if let Some(p) = svg {
                write_svg(&p, &r.outcome)?;
            }
            Ok(false)
        }
    }
}
