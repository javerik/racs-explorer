//! A one-slot mailbox where the newest value wins: the producer replaces what the consumer has
//! not taken yet, so a slow consumer always works on the latest value and never on a backlog.
//! Used between the GUI thread and the image render thread (jobs one way, results the other).

use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Slot<T> {
    value: Option<T>,
    closed: bool,
}

/// One-slot, newest-wins mailbox. Cheap to share through an `Arc`.
#[derive(Debug)]
pub struct Latest<T> {
    slot: Mutex<Slot<T>>,
    ready: Condvar,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(Slot {
                value: None,
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }
}

impl<T> Latest<T> {
    fn lock(&self) -> MutexGuard<'_, Slot<T>> {
        // A panic while holding the lock leaves a valid slot behind.
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stores `value`, dropping the one not taken yet. Returns true if one was dropped.
    pub fn put(&self, value: T) -> bool {
        let replaced = self.lock().value.replace(value).is_some();
        self.ready.notify_one();
        replaced
    }

    /// Takes the value if there is one, without waiting.
    pub fn take(&self) -> Option<T> {
        self.lock().value.take()
    }

    /// Waits for a value; `None` once the mailbox is closed and empty.
    pub fn wait(&self) -> Option<T> {
        let mut slot = self.lock();
        loop {
            if let Some(v) = slot.value.take() {
                return Some(v);
            }
            if slot.closed {
                return None;
            }
            slot = self.ready.wait(slot).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Like [`Latest::wait`], but gives up after `timeout` (`None`).
    pub fn wait_timeout(&self, timeout: Duration) -> Option<T> {
        let deadline = Instant::now() + timeout;
        let mut slot = self.lock();
        loop {
            if let Some(v) = slot.value.take() {
                return Some(v);
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            if slot.closed || left.is_zero() {
                return None;
            }
            slot = self
                .ready
                .wait_timeout(slot, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Wakes the waiting consumer for good: [`Latest::wait`] returns `None` once empty.
    pub fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn newest_wins() {
        let m = Latest::default();
        assert_eq!(m.take(), None::<u32>);
        assert!(!m.put(1));
        assert!(m.put(2));
        assert_eq!(m.take(), Some(2));
        assert_eq!(m.take(), None);
    }

    #[test]
    fn wait_gets_values_and_ends_on_close() {
        let m = Arc::new(Latest::default());
        let consumer = {
            let m = m.clone();
            std::thread::spawn(move || {
                let mut got = Vec::new();
                while let Some(v) = m.wait() {
                    got.push(v);
                }
                got
            })
        };
        m.put(7u32);
        // Whatever the consumer missed, the last value before close is still delivered.
        m.put(8);
        m.close();
        let got = consumer.join().unwrap();
        assert_eq!(got.last(), Some(&8));
        assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?}");
    }

    #[test]
    fn wait_timeout_gives_up_or_gets_the_value() {
        let m = Arc::new(Latest::default());
        assert_eq!(m.wait_timeout(Duration::from_millis(5)), None::<u8>);
        let producer = {
            let m = m.clone();
            std::thread::spawn(move || m.put(3u8))
        };
        assert_eq!(m.wait_timeout(Duration::from_secs(10)), Some(3));
        producer.join().unwrap();
    }

    #[test]
    fn closed_and_empty_returns_none() {
        let m = Latest::<u8>::default();
        m.close();
        assert_eq!(m.wait(), None);
    }
}
