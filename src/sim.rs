//! The deterministic simulator: one thread, one event queue, simulated time.
//!
//! Every source of nondeterminism a real cluster has (message delay, loss,
//! duplication, reordering, timer jitter, crashes, partitions, client
//! timing) is drawn from a seeded generator, and events at the same
//! instant are ordered by a sequence number. A run is therefore a pure
//! function of `(seed, plan, settings)`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use serde::Serialize;

use crate::faults::{Fault, Planned};
use crate::kv::{Command, Key, Reply, Value};
use crate::raft::{Action, ClientId, Config, Dest, Entry, Index, Msg, Node, NodeId, Persistent, Role, Term, Timer};
use crate::rng::{Rng, Stream};

/// Settings for one run.
#[derive(Debug, Clone, Serialize)]
pub struct Settings {
    /// Seed for every random choice.
    pub seed: u64,
    /// Raft settings.
    pub raft: Config,
    /// Number of clients.
    pub clients: usize,
    /// Number of distinct keys.
    pub keys: u8,
    /// Run length, microseconds of simulated time.
    pub duration: u64,
    /// Baseline message loss probability.
    pub loss: f64,
    /// Probability a message is delivered twice.
    pub duplicate: f64,
    /// Normal one-way delay range, microseconds.
    pub delay: (u64, u64),
    /// Probability a message is very slow (which also reorders it).
    pub slow: f64,
    /// Delay range for slow messages, microseconds.
    pub slow_delay: (u64, u64),
    /// How long a client waits before retrying elsewhere, microseconds.
    pub client_timeout: u64,
    /// Pause between a client's operations, microseconds.
    pub think: (u64, u64),
}

impl Settings {
    /// Defaults for `seed`.
    pub fn new(seed: u64) -> Settings {
        Settings {
            seed,
            raft: Config::default(),
            clients: 3,
            keys: 3,
            duration: 20_000_000,
            loss: 0.01,
            duplicate: 0.01,
            delay: (1_000, 10_000),
            slow: 0.02,
            slow_delay: (50_000, 400_000),
            client_timeout: 400_000,
            think: (5_000, 60_000),
        }
    }
}

/// One client operation as the client saw it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Operation {
    /// Client.
    pub client: ClientId,
    /// Key.
    pub key: Key,
    /// `Some(v)` for a write of v, `None` for a read.
    pub write: Option<Value>,
    /// When the client first sent it.
    pub call: u64,
    /// When the client got the answer; `None` if it never did.
    pub ret: Option<u64>,
    /// For a completed read, the value returned.
    pub read: Option<Option<Value>>,
}

/// A safety property that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "violation", rename_all = "kebab-case")]
pub enum Violation {
    /// Two nodes were leader in the same term (Election Safety).
    TwoLeaders {
        /// When the second one won.
        at: u64,
        /// Term.
        term: Term,
        /// The first leader.
        first: NodeId,
        /// The second leader.
        second: NodeId,
    },
    /// Two nodes applied different entries at the same index
    /// (State Machine Safety).
    Diverged {
        /// When the second one applied.
        at: u64,
        /// Index.
        index: Index,
        /// Node that applied first, and the term of its entry.
        first: (NodeId, Term),
        /// Node that applied second, and the term of its entry.
        second: (NodeId, Term),
    },
    /// The client-visible history has no legal sequential order.
    NotLinearizable {
        /// Key whose history fails.
        key: Key,
        /// The operations on that key.
        ops: Vec<Operation>,
    },
}

impl Violation {
    /// One-line description.
    pub fn describe(&self) -> String {
        match self {
            Violation::TwoLeaders {
                at,
                term,
                first,
                second,
            } => {
                format!("two leaders in term {term}: n{first} and n{second} (at {})", fmt_t(*at))
            }
            Violation::Diverged {
                at,
                index,
                first,
                second,
            } => format!(
                "log entry {index} committed twice with different contents: n{} has term {}, n{} has term {} (at {})",
                first.0,
                first.1,
                second.0,
                second.1,
                fmt_t(*at)
            ),
            Violation::NotLinearizable { key, ops } => format!(
                "no order of the {} operations on key {key} up to {} matches what clients saw",
                ops.len(),
                fmt_t(ops.iter().filter_map(|o| o.ret).max().unwrap_or(0))
            ),
        }
    }
}

/// Formats microseconds as seconds with three decimals.
pub fn fmt_t(us: u64) -> String {
    format!("{}.{:03}s", us / 1_000_000, us % 1_000_000 / 1_000)
}

/// Things that happened, for the timeline picture and the story.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Mark {
    /// A node changed role.
    Role {
        /// Time.
        t: u64,
        /// Node.
        node: NodeId,
        /// New role.
        role: Role,
        /// Term.
        term: Term,
    },
    /// A planned fault took effect.
    Fault {
        /// Time.
        t: u64,
        /// The fault.
        fault: Fault,
        /// Its narration.
        story: String,
    },
}

/// Counters for a run.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Stats {
    /// Messages sent between nodes.
    pub messages: u64,
    /// Messages lost to faults or loss.
    pub dropped: u64,
    /// Elections started.
    pub elections: u64,
    /// Highest committed index.
    pub committed: Index,
    /// Client operations that completed.
    pub completed: u64,
    /// Client operations still waiting when the run ended.
    pub pending: u64,
    /// Events processed.
    pub events: u64,
    /// Keys the linearizability checker gave up on. A run with any is not
    /// a pass, only an absence of evidence.
    pub undecided_keys: u64,
}

/// Everything a run produced.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    /// The settings used.
    pub settings: Settings,
    /// The fault plan used.
    pub plan: Vec<Planned>,
    /// Client history.
    pub history: Vec<Operation>,
    /// Timeline marks.
    pub marks: Vec<Mark>,
    /// First safety violation found, if any.
    pub violation: Option<Violation>,
    /// Counters.
    pub stats: Stats,
    /// Simulated time at which the run stopped.
    pub end: u64,
}

/// One message, as recorded by [`run_traced`].
#[derive(Debug, Clone, Serialize)]
pub struct Hop {
    /// When it was sent.
    pub sent: u64,
    /// When it arrived or would have arrived; `None` if the network lost it on the way out.
    pub arrives: Option<u64>,
    /// Sender.
    pub from: Dest,
    /// Receiver.
    pub to: Dest,
    /// What it was: `request-vote`, `vote`, `vote-refused`, `append`, `heartbeat`, `append-reply`,
    /// `request` or `response`.
    pub kind: &'static str,
    /// False if it was lost: to random loss, to a partition, or because its receiver was down.
    pub delivered: bool,
}

fn kind(msg: &Msg) -> &'static str {
    match msg {
        Msg::RequestVote { .. } => "request-vote",
        Msg::Vote { granted: true, .. } => "vote",
        Msg::Vote { .. } => "vote-refused",
        Msg::Append { entries, .. } if entries.is_empty() => "heartbeat",
        Msg::Append { .. } => "append",
        Msg::AppendReply { .. } => "append-reply",
        Msg::Request { .. } => "request",
        Msg::Response { .. } => "response",
    }
}

#[derive(Debug, Clone)]
enum Ev {
    Deliver {
        to: Dest,
        from: Dest,
        msg: Msg,
        /// Index into the trace, when there is one.
        hop: usize,
    },
    Timer {
        node: NodeId,
        incarnation: u64,
        timer: Timer,
        generation: u64,
    },
    Fault(usize),
    ClientNext(ClientId),
    ClientSend {
        client: ClientId,
        op: u64,
        attempt: u64,
    },
    ClientTimeout {
        client: ClientId,
        op: u64,
        attempt: u64,
    },
}

struct Client {
    rng: Rng,
    op: u64,
    cmd: Option<Command>,
    hist: usize,
    target: NodeId,
    attempt: u64,
}

struct Slot {
    node: Option<Node>,
    disk: Persistent,
    incarnation: u64,
}

struct Sim<'a> {
    s: &'a Settings,
    plan: &'a [Planned],
    now: u64,
    seq: u64,
    queue: BinaryHeap<Reverse<(u64, u64, usize)>>,
    events: Vec<Option<Ev>>,
    slots: Vec<Slot>,
    groups: Vec<u8>,
    loss: f64,
    /// One generator per directed link, so a change on one link does not
    /// reshuffle the randomness of every other.
    links: Vec<Rng>,
    clients: Vec<Client>,
    next_value: Value,
    out: Outcome,
    leaders: BTreeMap<Term, NodeId>,
    committed: Vec<(Entry, NodeId)>,
    /// Every message, when tracing. Recording draws no random numbers, so a traced run is the
    /// same run as an untraced one.
    trace: Option<Vec<Hop>>,
}

/// Runs one simulation with the given fault plan.
pub fn run(s: &Settings, plan: &[Planned]) -> Outcome {
    simulate(s, plan, false).0
}

/// Runs one simulation and also records every message sent, for drawing a run. The outcome is
/// identical to [`run`]'s.
pub fn run_traced(s: &Settings, plan: &[Planned]) -> (Outcome, Vec<Hop>) {
    let (out, trace) = simulate(s, plan, true);
    (out, trace.unwrap_or_default())
}

fn simulate(s: &Settings, plan: &[Planned], traced: bool) -> (Outcome, Option<Vec<Hop>>) {
    let mut sim = Sim {
        s,
        plan,
        now: 0,
        seq: 0,
        queue: BinaryHeap::new(),
        events: Vec::new(),
        slots: Vec::new(),
        groups: vec![0; s.raft.nodes],
        loss: s.loss,
        links: (0..(s.raft.nodes + s.clients).pow(2))
            .map(|i| Rng::stream(s.seed, Stream::Link(i)))
            .collect(),
        clients: Vec::new(),
        next_value: 1,
        out: Outcome {
            settings: s.clone(),
            plan: plan.to_vec(),
            history: Vec::new(),
            marks: Vec::new(),
            violation: None,
            stats: Stats::default(),
            end: 0,
        },
        leaders: BTreeMap::new(),
        committed: Vec::new(),
        trace: traced.then(Vec::new),
    };
    sim.go();
    (sim.out, sim.trace)
}

impl Sim<'_> {
    fn push(&mut self, at: u64, ev: Ev) {
        self.seq += 1;
        self.events.push(Some(ev));
        self.queue.push(Reverse((at, self.seq, self.events.len() - 1)));
    }

    fn go(&mut self) {
        for n in 0..self.s.raft.nodes {
            self.slots.push(Slot {
                node: None,
                disk: Persistent::default(),
                incarnation: 0,
            });
            self.boot(n);
        }
        for i in 0..self.plan.len() {
            self.push(self.plan[i].at, Ev::Fault(i));
        }
        for c in 0..self.s.clients {
            let mut rng = Rng::stream(self.s.seed, Stream::Client(c));
            let target = rng.index(self.s.raft.nodes);
            let start = rng.range(100_000, 400_000);
            self.clients.push(Client {
                rng,
                op: 0,
                cmd: None,
                hist: 0,
                target,
                attempt: 0,
            });
            self.push(start, Ev::ClientNext(c));
        }
        while let Some(Reverse((at, _, idx))) = self.queue.pop() {
            if at > self.s.duration || self.out.violation.is_some() {
                break;
            }
            self.now = at;
            self.out.stats.events += 1;
            if let Some(ev) = self.events[idx].take() {
                self.handle(ev);
            }
        }
        self.out.end = self.now;
        if self.out.violation.is_none() {
            let report = crate::check::check_history(&self.out.history);
            self.out.violation = report.violation;
            self.out.stats.undecided_keys = report.undecided.len() as u64;
        }
        self.out.stats.completed = self.out.history.iter().filter(|o| o.ret.is_some()).count() as u64;
        self.out.stats.pending = self.out.history.len() as u64 - self.out.stats.completed;
    }

    fn boot(&mut self, n: NodeId) {
        let slot = &mut self.slots[n];
        slot.incarnation += 1;
        let rng = Rng::stream(
            self.s.seed,
            Stream::Node {
                node: n,
                incarnation: slot.incarnation,
            },
        );
        let mut node = Node::new(n, self.s.raft.clone(), slot.disk.clone(), rng);
        let mut acts = Vec::new();
        node.start(&mut acts);
        slot.node = Some(node);
        self.perform(n, acts);
    }

    fn handle(&mut self, ev: Ev) {
        match ev {
            Ev::Deliver { to, from, msg, hop } => match to {
                Dest::Node(n) => {
                    if let Dest::Node(f) = from {
                        if self.groups[f] != self.groups[n] {
                            self.out.stats.dropped += 1;
                            self.lost(hop);
                            return;
                        }
                    }
                    let Some(node) = self.slots[n].node.as_mut() else {
                        self.out.stats.dropped += 1;
                        self.lost(hop);
                        return;
                    };
                    let mut acts = Vec::new();
                    node.on_message(from, msg, &mut acts);
                    self.perform(n, acts);
                }
                Dest::Client(c) => self.client_reply(c, msg),
            },
            Ev::Timer {
                node: n,
                incarnation,
                timer,
                generation,
            } => {
                if self.slots[n].incarnation != incarnation {
                    return;
                }
                if let Some(node) = self.slots[n].node.as_mut() {
                    let mut acts = Vec::new();
                    node.on_timer(timer, generation, &mut acts);
                    self.perform(n, acts);
                }
            }
            Ev::Fault(i) => self.fault(i),
            Ev::ClientNext(c) => self.client_next(c),
            Ev::ClientSend { client, op, attempt } => {
                let cl = &self.clients[client];
                if cl.op == op && cl.attempt == attempt && cl.cmd.is_some() {
                    self.client_send(client);
                }
            }
            Ev::ClientTimeout { client, op, attempt } => {
                let cl = &self.clients[client];
                if cl.op == op && cl.attempt == attempt && cl.cmd.is_some() {
                    let n = self.s.raft.nodes;
                    let cur = self.clients[client].target;
                    let next = (cur + 1 + self.clients[client].rng.index(n.max(2) - 1)) % n;
                    self.clients[client].target = next;
                    self.clients[client].attempt += 1;
                    self.client_send(client);
                }
            }
        }
    }

    fn fault(&mut self, i: usize) {
        let p = &self.plan[i];
        let story = crate::faults::narrate(p);
        let fault = p.fault.clone();
        match &fault {
            Fault::Partition { groups } => {
                if groups.len() == self.groups.len() {
                    self.groups = groups.clone();
                }
            }
            Fault::Heal => self.groups.iter_mut().for_each(|g| *g = 0),
            Fault::Crash { node } => {
                if let Some(n) = self.slots.get(*node).and_then(|s| s.node.as_ref()) {
                    self.slots[*node].disk = n.durable();
                    self.slots[*node].node = None;
                } else {
                    return;
                }
            }
            Fault::Restart { node } => {
                if self.slots.get(*node).is_some_and(|s| s.node.is_none()) {
                    self.boot(*node);
                } else {
                    return;
                }
            }
            Fault::Lossy { percent } => self.loss = f64::from(*percent) / 100.0,
            Fault::Calm => self.loss = self.s.loss,
        }
        self.out.marks.push(Mark::Fault {
            t: self.now,
            fault,
            story,
        });
    }

    fn perform(&mut self, n: NodeId, acts: Vec<Action>) {
        for a in acts {
            match a {
                Action::Send(to, msg) => self.send(Dest::Node(n), to, msg),
                Action::SetTimer(timer, after, generation) => {
                    let incarnation = self.slots[n].incarnation;
                    self.push(
                        self.now + after,
                        Ev::Timer {
                            node: n,
                            incarnation,
                            timer,
                            generation,
                        },
                    );
                }
                Action::Role(role, term) => {
                    self.out.marks.push(Mark::Role {
                        t: self.now,
                        node: n,
                        role,
                        term,
                    });
                    match role {
                        Role::Candidate => self.out.stats.elections += 1,
                        Role::Leader => {
                            if let Some(&first) = self.leaders.get(&term) {
                                if first != n && self.out.violation.is_none() {
                                    self.out.violation = Some(Violation::TwoLeaders {
                                        at: self.now,
                                        term,
                                        first,
                                        second: n,
                                    });
                                }
                            } else {
                                self.leaders.insert(term, n);
                            }
                        }
                        Role::Follower => {}
                    }
                }
                Action::Applied(index, entry) => {
                    let i = index as usize - 1;
                    if i < self.committed.len() {
                        let (prev, who) = &self.committed[i];
                        if *prev != entry && self.out.violation.is_none() {
                            self.out.violation = Some(Violation::Diverged {
                                at: self.now,
                                index,
                                first: (*who, prev.term),
                                second: (n, entry.term),
                            });
                        }
                    } else if i == self.committed.len() {
                        self.committed.push((entry, n));
                        self.out.stats.committed = index;
                    }
                }
            }
        }
    }

    fn endpoint(&self, d: Dest) -> usize {
        match d {
            Dest::Node(n) => n,
            Dest::Client(c) => self.s.raft.nodes + c,
        }
    }

    fn send(&mut self, from: Dest, to: Dest, msg: Msg) {
        let between_nodes = matches!((from, to), (Dest::Node(_), Dest::Node(_)));
        if between_nodes {
            self.out.stats.messages += 1;
        }
        if let (Dest::Node(a), Dest::Node(b)) = (from, to) {
            if self.groups[a] != self.groups[b] {
                self.out.stats.dropped += 1;
                self.record(from, to, &msg, None);
                return;
            }
        }
        let link = self.endpoint(from) * (self.s.raft.nodes + self.s.clients) + self.endpoint(to);
        let rng = &mut self.links[link];
        if rng.chance(self.loss) {
            if between_nodes {
                self.out.stats.dropped += 1;
            }
            self.record(from, to, &msg, None);
            return;
        }
        let copies = if rng.chance(self.s.duplicate) { 2 } else { 1 };
        for _ in 0..copies {
            let rng = &mut self.links[link];
            let d = if rng.chance(self.s.slow) {
                rng.range(self.s.slow_delay.0, self.s.slow_delay.1)
            } else {
                rng.range(self.s.delay.0, self.s.delay.1)
            };
            let hop = self.record(from, to, &msg, Some(self.now + d));
            self.push(
                self.now + d,
                Ev::Deliver {
                    to,
                    from,
                    msg: msg.clone(),
                    hop,
                },
            );
        }
    }

    /// Adds a message to the trace, if there is one, and returns its index.
    fn record(&mut self, from: Dest, to: Dest, msg: &Msg, arrives: Option<u64>) -> usize {
        let Some(trace) = self.trace.as_mut() else {
            return usize::MAX;
        };
        trace.push(Hop {
            sent: self.now,
            arrives,
            from,
            to,
            kind: kind(msg),
            delivered: arrives.is_some(),
        });
        trace.len() - 1
    }

    /// Marks a traced message as lost on arrival.
    fn lost(&mut self, hop: usize) {
        if let Some(h) = self.trace.as_mut().and_then(|t| t.get_mut(hop)) {
            h.delivered = false;
        }
    }

    fn client_next(&mut self, c: ClientId) {
        // Stop starting operations near the end so most can finish.
        if self.now + 2_000_000 > self.s.duration {
            return;
        }
        let keys = u64::from(self.s.keys);
        let rng = &mut self.clients[c].rng;
        let key = rng.range(0, keys) as Key;
        let (cmd, write) = if rng.chance(0.5) {
            let value = self.next_value;
            self.next_value += 1;
            (Command::Put { key, value }, Some(value))
        } else {
            (Command::Get { key }, None)
        };
        self.out.history.push(Operation {
            client: c,
            key,
            write,
            call: self.now,
            ret: None,
            read: None,
        });
        let cl = &mut self.clients[c];
        cl.op += 1;
        cl.cmd = Some(cmd);
        cl.hist = self.out.history.len() - 1;
        cl.attempt = 0;
        self.client_send(c);
    }

    fn client_send(&mut self, c: ClientId) {
        let cl = &self.clients[c];
        let Some(cmd) = cl.cmd.clone() else { return };
        let (op, attempt, target) = (cl.op, cl.attempt, cl.target);
        self.send(Dest::Client(c), Dest::Node(target), Msg::Request { client: c, op, cmd });
        self.push(
            self.now + self.s.client_timeout,
            Ev::ClientTimeout { client: c, op, attempt },
        );
    }

    fn client_reply(&mut self, c: ClientId, msg: Msg) {
        let Msg::Response { op, reply, .. } = msg else { return };
        if self.clients[c].op != op || self.clients[c].cmd.is_none() {
            return;
        }
        match reply {
            Reply::NotLeader(hint) => {
                let n = self.s.raft.nodes;
                let next = hint.unwrap_or_else(|| self.clients[c].rng.index(n));
                let cl = &mut self.clients[c];
                cl.target = next;
                cl.attempt += 1;
                let attempt = cl.attempt;
                let wait = if hint.is_some() { 1_000 } else { 50_000 };
                self.push(self.now + wait, Ev::ClientSend { client: c, op, attempt });
            }
            Reply::Ok | Reply::Value(_) => {
                let h = self.clients[c].hist;
                let o = &mut self.out.history[h];
                o.ret = Some(self.now);
                if let Reply::Value(v) = reply {
                    o.read = Some(v);
                }
                self.clients[c].cmd = None;
                let think = self.clients[c].rng.range(self.s.think.0, self.s.think.1);
                self.push(self.now + think, Ev::ClientNext(c));
            }
        }
    }
}
