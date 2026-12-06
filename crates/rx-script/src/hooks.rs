//! Host-side bookkeeping for script hooks, without a clock of its own: [`Latest`] thins out frequent
//! events, [`VetoQueue`] holds actions until the scripts that may cancel them answered.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use crate::host::{HookEvent, ScriptId};

/// Unanswered vetoes in a row after which a script is reported.
const MAX_MISSES: u32 = 3;

/// Keeps only the newest event of a kind for one script and limits its rate.
#[derive(Debug, Default)]
pub struct Latest {
    waiting: Option<HookEvent>,
    sent: Option<Instant>,
}

impl Latest {
    /// Replaces the event that waits, if any.
    pub fn push(&mut self, event: HookEvent) {
        self.waiting = Some(event);
    }

    /// The event to deliver now: at most one per `every`, and none while the script is `busy` with
    /// earlier ones.
    pub fn take(&mut self, now: Instant, every: Duration, busy: bool) -> Option<HookEvent> {
        if busy || self.sent.is_some_and(|sent| now < sent + every) {
            return None;
        }
        let event = self.waiting.take()?;
        self.sent = Some(now);
        Some(event)
    }

    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }
}

/// What happens to an action that waited in a [`VetoQueue`].
#[derive(Debug, PartialEq)]
pub enum Decision<T> {
    Run {
        item: T,
        /// Scripts that now missed the timeout three times in a row.
        unresponsive: Vec<ScriptId>,
    },
    Vetoed {
        item: T,
        script: ScriptId,
        reason: String,
    },
}

#[derive(Debug)]
struct Parked<T> {
    item: T,
    /// Open questions: (request id, script).
    asked: Vec<(i64, ScriptId)>,
    deadline: Instant,
    veto: Option<(ScriptId, String)>,
}

/// Actions waiting for the scripts that may cancel them. They leave in the order they came.
#[derive(Debug)]
pub struct VetoQueue<T> {
    parked: VecDeque<Parked<T>>,
    misses: HashMap<ScriptId, u32>,
    last_id: i64,
}

impl<T> Default for VetoQueue<T> {
    fn default() -> Self {
        Self {
            parked: VecDeque::new(),
            misses: HashMap::new(),
            last_id: 0,
        }
    }
}

impl<T> VetoQueue<T> {
    /// Adds an action. Returns one request id per entry of `scripts`, for [`answer`](Self::answer).
    pub fn park(&mut self, item: T, scripts: &[ScriptId], deadline: Instant) -> Vec<i64> {
        let first = self.last_id + 1;
        let asked: Vec<_> = (first..).zip(scripts.iter().copied()).collect();
        self.last_id += scripts.len() as i64;
        let ids = asked.iter().map(|(id, _)| *id).collect();
        self.parked.push_back(Parked {
            item,
            asked,
            deadline,
            veto: None,
        });
        ids
    }

    /// A script's answer; `veto` is the reason to cancel. Ignored if it comes too late.
    pub fn answer(&mut self, id: i64, script: ScriptId, veto: Option<String>) {
        for parked in &mut self.parked {
            let Some(i) = parked.asked.iter().position(|a| *a == (id, script)) else {
                continue;
            };
            parked.asked.remove(i);
            self.misses.remove(&script);
            if let (Some(reason), None) = (veto, &parked.veto) {
                parked.veto = Some((script, reason));
            }
            return;
        }
    }

    /// Stops waiting for a script that ended.
    pub fn forget(&mut self, script: ScriptId) {
        self.misses.remove(&script);
        for parked in &mut self.parked {
            parked.asked.retain(|(_, asked)| *asked != script);
        }
    }

    /// The next action that is decided.
    pub fn next(&mut self, now: Instant) -> Option<Decision<T>> {
        let first = self.parked.front()?;
        if first.veto.is_none() && !first.asked.is_empty() && now < first.deadline {
            return None;
        }
        let Parked {
            item, asked, veto, ..
        } = self.parked.pop_front()?;
        if let Some((script, reason)) = veto {
            return Some(Decision::Vetoed {
                item,
                script,
                reason,
            });
        }
        let mut late: Vec<ScriptId> = asked.into_iter().map(|(_, script)| script).collect();
        // A script can be asked twice about one action.
        late.sort_unstable();
        late.dedup();
        late.retain(|script| {
            let misses = self.misses.entry(*script).or_default();
            *misses += 1;
            *misses == MAX_MISSES
        });
        Some(Decision::Run {
            item,
            unresponsive: late,
        })
    }

    /// When [`next`](Self::next) has something to return at the latest.
    pub fn deadline(&self) -> Option<Instant> {
        self.parked.front().map(|parked| parked.deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: ScriptId = ScriptId(1);
    const B: ScriptId = ScriptId(2);
    const MS: Duration = Duration::from_millis(1);

    fn frame(n: i64) -> HookEvent {
        HookEvent {
            name: "frame_shown".into(),
            payload: n.into(),
        }
    }

    fn run(item: &str) -> Option<Decision<&str>> {
        Some(Decision::Run {
            item,
            unresponsive: vec![],
        })
    }

    #[test]
    fn latest_wins_at_a_limited_rate() {
        let (mut latest, t) = (Latest::default(), Instant::now());
        latest.push(frame(1));
        assert_eq!(latest.take(t, 30 * MS, false), Some(frame(1)));
        latest.push(frame(2));
        latest.push(frame(3));
        assert_eq!(latest.take(t + 29 * MS, 30 * MS, false), None);
        assert!(latest.is_waiting());
        // A busy script gets nothing, however long it takes.
        assert_eq!(latest.take(t + 500 * MS, 30 * MS, true), None);
        latest.push(frame(4));
        assert_eq!(latest.take(t + 501 * MS, 30 * MS, false), Some(frame(4)));
        assert_eq!(latest.take(t + 900 * MS, 30 * MS, false), None);
        assert!(!latest.is_waiting());
    }

    #[test]
    fn runs_when_all_allow() {
        let (mut queue, t) = (VetoQueue::default(), Instant::now());
        let ids = queue.park("write", &[A, B], t + 200 * MS);
        queue.answer(ids[0], A, None);
        queue.answer(ids[1], A, None); // not asked under this id
        assert_eq!(queue.next(t), None);
        queue.answer(ids[1], B, None);
        assert_eq!(queue.next(t), run("write"));
        assert_eq!(queue.next(t), None);
    }

    #[test]
    fn one_veto_is_enough() {
        let (mut queue, t) = (VetoQueue::default(), Instant::now());
        let ids = queue.park("write", &[A, B], t + 200 * MS);
        queue.answer(ids[1], B, Some("no".into()));
        let vetoed = Decision::Vetoed {
            item: "write",
            script: B,
            reason: "no".into(),
        };
        assert_eq!(queue.next(t), Some(vetoed));
    }

    #[test]
    fn timeout_runs_and_reports_the_third_miss() {
        let (mut queue, t) = (VetoQueue::default(), Instant::now());
        let mut miss = |answered_before: bool| {
            if answered_before {
                let ids = queue.park("ok", &[A], t + MS);
                queue.answer(ids[0], A, None);
                assert_eq!(queue.next(t), run("ok"));
            }
            let ids = queue.park("write", &[A, A], t + 200 * MS);
            assert_eq!(queue.next(t + 199 * MS), None);
            let decision = queue.next(t + 200 * MS);
            queue.answer(ids[0], A, Some("too late".into()));
            match decision {
                Some(Decision::Run { unresponsive, .. }) => unresponsive,
                other => panic!("{other:?}"),
            }
        };
        assert!(miss(false).is_empty() && miss(false).is_empty());
        assert!(miss(true).is_empty() && miss(false).is_empty());
        assert_eq!(miss(false), [A]);
        assert!(miss(false).is_empty(), "reported once");
    }

    #[test]
    fn order_is_kept_and_ended_scripts_do_not_count() {
        let (mut queue, t) = (VetoQueue::default(), Instant::now());
        queue.park("first", &[A], t + 200 * MS);
        let ids = queue.park("second", &[B], t + 200 * MS);
        queue.answer(ids[0], B, None);
        assert_eq!(queue.next(t), None);
        assert_eq!(queue.deadline(), Some(t + 200 * MS));
        queue.forget(A);
        assert_eq!(queue.next(t), run("first"));
        assert_eq!(queue.next(t), run("second"));
    }
}
