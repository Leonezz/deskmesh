use crate::backend::{DesktopBackend, NodeReading};
use deskmesh_protocol::{LinkStats, NodeId, NodeInfo, NodeStatus};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};

const CONCURRENCY: usize = 4;
const HISTORY: usize = 60;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rate {
    pub elapsed_ms: u64,
    pub tx: f64,
    pub rx: f64,
}

impl Rate {
    fn between(previous: LinkStats, current: LinkStats) -> Option<Self> {
        let ms = current.elapsed_ms.checked_sub(previous.elapsed_ms)?;
        if current.session_id != previous.session_id || !(100..=30_000).contains(&ms) {
            return None;
        }
        let per_second = 1000. / ms as f64;
        Some(Self {
            elapsed_ms: current.elapsed_ms,
            tx: current.tx_bytes.checked_sub(previous.tx_bytes)? as f64 * per_second,
            rx: current.rx_bytes.checked_sub(previous.rx_bytes)? as f64 * per_second,
        })
    }
}

#[derive(Default)]
pub struct Measurements {
    pub latest: Option<NodeReading>,
    pub history: VecDeque<Rate>,
    pub checked_at: Option<time::OffsetDateTime>,
}

impl Measurements {
    fn record(&mut self, next: Option<NodeReading>) {
        let previous = self.latest.as_ref().and_then(|reading| reading.link);
        let current = next.as_ref().and_then(|reading| reading.link);
        let rate = previous.zip(current).and_then(|(a, b)| Rate::between(a, b));
        if let Some(rate) = rate {
            if self.history.len() == HISTORY {
                self.history.pop_front();
            }
            self.history.push_back(rate);
        } else {
            // Never interpolate through a timeout, counter reset, or new session.
            self.history.clear();
        }
        self.latest = next;
        self.checked_at = Some(time::OffsetDateTime::now_utc());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reachability {
    Unknown,
    NoAddress,
    Unreachable,
    Online,
    Paused,
}

#[derive(Default, PartialEq, Eq)]
pub struct Plan {
    targets: HashMap<NodeId, String>,
    interval: Option<Duration>,
}

impl Plan {
    pub fn new(nodes: &[NodeInfo], interval: Option<Duration>) -> Self {
        let targets = nodes
            .iter()
            .filter_map(|node| Some((node.id.clone(), node.address.clone()?)))
            .collect();
        Self { targets, interval }
    }
}

pub struct MonitorEvent {
    generation: u64,
    id: NodeId,
    reading: Option<NodeReading>,
}

#[derive(Default)]
pub struct Monitor {
    plan: Plan,
    generation: u64,
    tasks: JoinSet<()>,
    wake: Arc<Notify>,
    pending: HashSet<NodeId>,
    records: HashMap<NodeId, Measurements>,
    pub paused: bool,
}

impl Monitor {
    pub fn refreshing(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn get(&self, id: &NodeId) -> Option<&Measurements> {
        self.records.get(id)
    }

    pub fn status(&self, node: &NodeInfo) -> Reachability {
        if node.address.is_none() {
            return Reachability::NoAddress;
        }
        let Some(record) = self.get(&node.id) else {
            return Reachability::Unknown;
        };
        match record.latest.as_ref().map(|r| r.info.status) {
            Some(NodeStatus::Online) => Reachability::Online,
            Some(NodeStatus::Paused) => Reachability::Paused,
            _ => Reachability::Unreachable,
        }
    }

    pub fn apply(&mut self, event: MonitorEvent) -> bool {
        if event.generation != self.generation {
            return false;
        }
        self.pending.remove(&event.id);
        self.records
            .entry(event.id)
            .or_default()
            .record(event.reading);
        true
    }

    /// Keep a node's chart when a different device joins, leaves, or moves.
    /// Dropping the old JoinSet cancels its workers. Generation checks also
    /// discard replies already queued on the desktop event channel.
    fn replace_plan(&mut self, plan: Plan) {
        self.tasks = JoinSet::new();
        self.generation = self.generation.wrapping_add(1);
        self.records.retain(|id, _| {
            plan.targets
                .get(id)
                .is_some_and(|addr| self.plan.targets.get(id) == Some(addr))
        });
        self.pending.clear();
        self.plan = plan;
    }

    pub fn configure(
        &mut self,
        plan: Plan,
        manual: bool,
        runtime: &Runtime,
        backend: Arc<DesktopBackend>,
        emit: impl Fn(MonitorEvent) -> bool + Send + Sync + 'static,
    ) {
        if self.plan == plan {
            if !manual || self.refreshing() {
                return;
            }
            if plan.interval.is_some() {
                // A node already being queried will count toward this refresh.
                self.pending.extend(plan.targets.into_keys());
                self.wake.notify_waiters();
                return;
            }
        }
        self.replace_plan(plan);
        let interval = self.plan.interval;
        if !manual && interval.is_none() {
            return;
        }
        let generation = self.generation;
        let slots = Arc::new(Semaphore::new(CONCURRENCY));
        let retries = Arc::new(Semaphore::new(CONCURRENCY / 2));
        let emit = Arc::new(emit);
        self.pending.extend(self.plan.targets.keys().cloned());
        for id in &self.pending {
            let id = id.clone();
            let (slots, retries) = (slots.clone(), retries.clone());
            let (backend, emit, wake) = (backend.clone(), emit.clone(), self.wake.clone());
            self.tasks.spawn_on(
                async move {
                    let mut retry = false;
                    loop {
                        // Each node has its own clock. Unresponsive peers may use
                        // at most half the slots on subsequent connection attempts.
                        let (start, reading) = {
                            let _retry = if retry {
                                retries.acquire().await.ok()
                            } else {
                                None
                            };
                            let Ok(_slot) = slots.acquire().await else {
                                return;
                            };
                            let start = Instant::now();
                            (start, backend.query_node(&id, true).await.ok())
                        };
                        retry = reading.is_none();
                        if !emit(MonitorEvent {
                            generation,
                            id: id.clone(),
                            reading,
                        }) {
                            return;
                        }
                        let Some(period) = interval else { return };
                        let due = (start + period).max(Instant::now() + Duration::from_millis(300));
                        tokio::select! {
                            _ = sleep_until(due) => {}
                            _ = wake.notified() => {}
                        }
                    }
                },
                runtime.handle(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmesh_protocol::{Arch, OsKind, PermissionLevel};

    fn info() -> NodeInfo {
        NodeInfo {
            id: NodeId::new("test"),
            name: "Test".into(),
            os: OsKind::Linux,
            arch: Arch::X86_64,
            status: NodeStatus::Online,
            permission: PermissionLevel::ReadOnly,
            resolution: None,
            address: Some("127.0.0.1:48120".into()),
            elevated: None,
            gui_available: None,
            shell: None,
        }
    }

    fn counters(seconds: u64) -> LinkStats {
        LinkStats {
            session_id: 7,
            elapsed_ms: seconds * 1000,
            tx_bytes: seconds * 20,
            rx_bytes: seconds * 70,
            rtt_us: 420,
        }
    }

    #[test]
    fn rates_use_milliseconds_and_reject_discontinuities() {
        let first = counters(1);
        let now = counters(4);
        let rate = Rate::between(first, now).unwrap();
        assert_eq!(rate.tx, 20.);
        assert_eq!(rate.rx, 70.);
        for discontinuity in [
            first,
            counters(0),
            counters(32),
            LinkStats {
                session_id: 12,
                ..now
            },
            LinkStats { tx_bytes: 0, ..now },
            LinkStats { rx_bytes: 0, ..now },
        ] {
            assert!(Rate::between(first, discontinuity).is_none());
        }
    }

    #[test]
    fn history_is_bounded_and_does_not_bridge_outages() {
        let mut record = Measurements::default();
        let sample = |seconds| {
            Some(NodeReading {
                info: info(),
                load: None,
                link: Some(counters(seconds)),
            })
        };
        record.record(sample(1));
        assert!(record.history.is_empty());
        for tick in 2..100 {
            record.record(sample(tick));
        }
        assert_eq!(record.history.len(), HISTORY);
        record.record(None);
        assert!(record.latest.is_none());
        record.record(sample(101));
        assert!(record.history.is_empty());
    }

    #[test]
    fn roster_changes_only_reset_affected_hosts_and_leaving_clears_all() {
        let mut monitor = Monitor::default();
        let a = info();
        let mut b = NodeInfo {
            id: NodeId::new("second"),
            ..info()
        };
        monitor.replace_plan(Plan::new(&[a.clone(), b.clone()], None));
        monitor.pending.extend([a.id.clone(), b.id.clone()]);
        for id in [&a.id, &b.id] {
            assert!(monitor.refreshing());
            monitor.apply(MonitorEvent {
                generation: monitor.generation,
                id: id.clone(),
                reading: None,
            });
        }
        assert!(!monitor.refreshing());
        b.address = Some("127.0.0.1:48122".into());
        monitor.replace_plan(Plan::new(&[a.clone(), b.clone()], None));
        assert!(monitor.get(&a.id).is_some());
        assert!(monitor.get(&b.id).is_none());
        monitor.replace_plan(Plan::default());
        assert!(monitor.records.is_empty());
    }

    #[test]
    fn discovery_is_not_a_live_measurement_and_late_replies_are_ignored() {
        let node = info();
        let mut monitor = Monitor::default();
        assert_eq!(
            Plan::new(
                &[
                    node.clone(),
                    NodeInfo {
                        address: None,
                        ..info()
                    }
                ],
                None
            )
            .targets
            .len(),
            1
        );
        assert!(monitor.status(&node) == Reachability::Unknown);
        let reply = |generation| MonitorEvent {
            generation,
            id: node.id.clone(),
            reading: None,
        };
        assert!(!monitor.apply(reply(1)));
        assert!(monitor.get(&node.id).is_none());
        assert!(monitor.apply(reply(0)));
        assert!(monitor.status(&node) == Reachability::Unreachable);
    }
}
