//! How long wtm's operations take: each one is stored with its phases, and summed up per kind.
use crate::engine::Engine;
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// One finished operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Metric {
    pub time: i64,
    /// create | remove | remove-stray | golden | fetch
    pub op: String,
    pub repo: String,
    /// The worktree, branch or folder it was about.
    pub subject: String,
    pub ms: u64,
    pub ok: bool,
    /// Steps in order, with their milliseconds.
    pub phases: Vec<(String, u64)>,
    /// What went wrong, or more about what was done.
    pub detail: String,
}

/// Times an operation as it goes. Dropped without `done`, it records nothing.
pub struct Timing {
    start: Instant,
    last: Instant,
    pub phases: Vec<(String, u64)>,
}

impl Default for Timing {
    fn default() -> Self {
        let now = Instant::now();
        Timing { start: now, last: now, phases: vec![] }
    }
}

impl Timing {
    /// The step that just ended.
    pub fn lap(&mut self, phase: &str) {
        let now = Instant::now();
        self.phases.push((phase.into(), (now - self.last).as_millis() as u64));
        self.last = now;
    }
    pub fn ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub op: String,
    pub count: usize,
    pub failed: usize,
    pub last_ms: u64,
    pub median_ms: u64,
    pub p95_ms: u64,
    pub max_ms: u64,
    /// Median of each phase, in the order the phases run.
    pub phases: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub since: i64,
    /// Timings of the operations that worked; `failed` counts the others.
    pub summary: Vec<Summary>,
    /// Newest first.
    pub recent: Vec<Metric>,
}

fn pick(sorted: &[u64], q: f64) -> u64 {
    if sorted.is_empty() { 0 } else { sorted[((sorted.len() - 1) as f64 * q).round() as usize] }
}

pub fn summarize(since: i64, all: Vec<Metric>, recent: usize) -> Report {
    let mut ops: Vec<String> = vec![];
    for m in &all {
        if !ops.contains(&m.op) {
            ops.push(m.op.clone());
        }
    }
    let summary = ops.iter().map(|op| {
        let of: Vec<&Metric> = all.iter().filter(|m| &m.op == op).collect();
        let good: Vec<&&Metric> = of.iter().filter(|m| m.ok).collect();
        let mut ms: Vec<u64> = good.iter().map(|m| m.ms).collect();
        ms.sort_unstable();
        let mut names: Vec<String> = vec![];
        for m in &good {
            for (p, _) in &m.phases {
                if !names.contains(p) {
                    names.push(p.clone());
                }
            }
        }
        let phases = names.into_iter().map(|p| {
            let mut v: Vec<u64> = good.iter().filter_map(|m| m.phases.iter().find(|x| x.0 == p).map(|x| x.1)).collect();
            v.sort_unstable();
            let med = pick(&v, 0.5);
            (p, med)
        }).collect();
        Summary {
            op: op.clone(), count: of.len(), failed: of.len() - good.len(), last_ms: good.first().map_or(0, |m| m.ms),
            median_ms: pick(&ms, 0.5), p95_ms: pick(&ms, 0.95), max_ms: ms.last().copied().unwrap_or(0), phases,
        }
    }).collect();
    Report { since, summary, recent: all.into_iter().take(recent).collect() }
}

impl Engine {
    /// Store how an operation went. Never fails the operation itself.
    pub fn record(&self, op: &str, repo: &str, subject: &str, t: &Timing, outcome: Result<&str, &anyhow::Error>) {
        let (ok, detail) = match outcome {
            Ok(d) => (true, d.to_string()),
            Err(e) => (false, format!("{e:#}")),
        };
        let m = Metric { time: self.now(), op: op.into(), repo: repo.into(), subject: subject.into(), ms: t.ms(), ok, phases: t.phases.clone(), detail };
        let _ = self.reg().add_metric(&m);
    }

    pub fn metrics(&self, days: f64, recent: usize) -> anyhow::Result<Report> {
        let since = self.now() - (days * 86400.0) as i64;
        Ok(summarize(since, self.reg().metrics(since)?, recent))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(op: &str, ms: u64, ok: bool) -> Metric {
        Metric { time: 0, op: op.into(), repo: "r".into(), subject: "s".into(), ms, ok, phases: vec![("clone".into(), ms / 2), ("checkout".into(), ms / 4)], detail: String::new() }
    }

    #[test]
    fn summary_leaves_failures_out_of_the_timings() {
        let all = vec![m("create", 400, true), m("create", 9000, false), m("create", 100, true), m("create", 200, true), m("fetch", 50, true)];
        let r = summarize(0, all, 2);
        let c = &r.summary[0];
        assert_eq!((c.op.as_str(), c.count, c.failed, c.last_ms, c.median_ms, c.max_ms), ("create", 4, 1, 400, 200, 400));
        assert_eq!(c.phases, vec![("clone".to_string(), 100), ("checkout".to_string(), 50)]);
        assert_eq!(r.summary[1].op, "fetch");
        assert_eq!(r.recent.len(), 2);
    }
}
