//! At most one background worker per provider.
//!
//! A driver can stop responding inside a blocking call. The caller never waits
//! beyond its budget, a stalled worker is left to finish on its own, and no new
//! worker starts until it has. A result that arrives after its caller gave up is
//! dropped: an earlier scan is never presented as a fresh reading.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub struct SingleFlight<T: Send + 'static> {
    pending: Mutex<Option<Arc<AtomicBool>>>,
    _marker: std::marker::PhantomData<fn() -> T>,
}

pub enum Outcome<T> {
    Done(T),
    /// The previous worker has not finished yet; nothing was started.
    Busy,
    /// The worker started by this call did not finish in time.
    TimedOut,
}

impl<T: Send + 'static> Default for SingleFlight<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T: Send + 'static> SingleFlight<T> {
    pub const fn new() -> Self {
        SingleFlight { pending: Mutex::new(None), _marker: std::marker::PhantomData }
    }

    /// Starts `work` unless a worker is still running, and returns a receiver for its result.
    pub fn begin<F>(&self, work: F) -> Option<Receiver<T>>
    where
        F: FnOnce() -> T + Send + 'static,
    {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending.as_ref().is_some_and(|done| !done.load(Ordering::Acquire)) {
            return None;
        }
        let (sender, receiver) = mpsc::sync_channel(1);
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        thread::Builder::new()
            .name("battery-worker".into())
            .spawn(move || {
                let result = catch(work);
                // Mark completion before publishing, so a caller that has the result
                // can always start the next worker.
                flag.store(true, Ordering::Release);
                if let Ok(result) = result {
                    let _ = sender.send(result);
                }
            })
            .ok()?;
        *pending = Some(done);
        Some(receiver)
    }

    pub fn run<F>(&self, timeout: Duration, work: F) -> Outcome<T>
    where
        F: FnOnce() -> T + Send + 'static,
    {
        match self.begin(work) {
            None => Outcome::Busy,
            Some(receiver) => wait(&receiver, timeout),
        }
    }
}

pub fn wait<T>(receiver: &Receiver<T>, timeout: Duration) -> Outcome<T> {
    match receiver.recv_timeout(timeout) {
        Ok(value) => Outcome::Done(value),
        Err(RecvTimeoutError::Timeout) => Outcome::TimedOut,
        // The worker panicked; treat it like a timeout so no stale data is shown.
        Err(RecvTimeoutError::Disconnected) => Outcome::TimedOut,
    }
}

/// Runs `f`, converting a panic into an error message (the C# code caught exceptions).
pub fn catch<T>(f: impl FnOnce() -> T) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).map_err(|payload| {
        if let Some(s) = payload.downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "panic".to_string()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn stalled_worker_blocks_new_ones_and_late_results_are_dropped() {
        let flight: SingleFlight<i32> = SingleFlight::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let (release, gate) = mpsc::channel::<()>();
        let c = calls.clone();
        let first = flight.run(Duration::from_millis(50), move || {
            c.fetch_add(1, Ordering::SeqCst);
            let _ = gate.recv();
            1
        });
        assert!(matches!(first, Outcome::TimedOut));
        let c = calls.clone();
        let second = flight.run(Duration::from_millis(50), move || {
            c.fetch_add(1, Ordering::SeqCst);
            2
        });
        assert!(matches!(second, Outcome::Busy));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        for _ in 0..100 {
            if let Outcome::Done(v) = flight.run(Duration::from_millis(500), || 3) {
                assert_eq!(v, 3, "the late first result must never be returned");
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("worker never finished");
    }
}
