//! The programs wtm starts (git, gh, az) wait their turn, so dozens of worktrees don't mean dozens
//! of git processes at once. Work someone waits for (a request to the daemon) goes before the
//! background loop's checks, and what the background starts runs at below-normal priority.
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};

/// Windows' BELOW_NORMAL_PRIORITY_CLASS. Programs it starts inherit it.
pub const BELOW_NORMAL: u32 = 0x0000_4000;

static LIMIT: AtomicUsize = AtomicUsize::new(0);

struct State {
    running: usize,
    /// Foreground callers waiting: background ones let them go first.
    waiting: usize,
}

static STATE: Mutex<State> = Mutex::new(State { running: 0, waiting: 0 });
static FREED: Condvar = Condvar::new();

thread_local! {
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
}

/// 0: one per four processors, at least 2 and at most 8.
pub fn set_limit(n: usize) {
    LIMIT.store(n, Ordering::Relaxed);
    FREED.notify_all();
}

pub fn limit() -> usize {
    match LIMIT.load(Ordering::Relaxed) {
        0 => (std::thread::available_parallelism().map_or(4, |n| n.get()) / 4).clamp(2, 8),
        n => n,
    }
}

/// Marks this thread's work as background, for good: its programs wait behind everyone else's
/// and run at below-normal priority.
pub fn background() {
    BACKGROUND.with(|b| b.set(true));
}

pub fn is_background() -> bool {
    BACKGROUND.with(|b| b.get())
}

/// Creation flags for a program started from this thread.
pub fn priority_flags() -> u32 {
    if is_background() { BELOW_NORMAL } else { 0 }
}

/// A turn to run one program. Hold it only while that program runs, and start no other meanwhile.
pub struct Slot(());

impl Drop for Slot {
    fn drop(&mut self) {
        STATE.lock().unwrap_or_else(|e| e.into_inner()).running -= 1;
        FREED.notify_all();
    }
}

/// Waits for a turn.
pub fn slot() -> Slot {
    let bg = is_background();
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if !bg {
        s.waiting += 1;
    }
    loop {
        let full = s.running >= limit();
        if !full && (!bg || s.waiting == 0) {
            break;
        }
        s = FREED.wait(s).unwrap_or_else(|e| e.into_inner());
    }
    if !bg {
        s.waiting -= 1;
    }
    s.running += 1;
    Slot(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn at_most_the_limit_run_and_foreground_goes_first() {
        set_limit(2);
        let now = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(vec![]));
        // Fill both slots, then queue background work before foreground work.
        let a = slot();
        let b = slot();
        let mut hs = vec![];
        for (i, bg) in [(0, true), (1, true), (2, false), (3, false)] {
            let (now, most, order) = (now.clone(), most.clone(), order.clone());
            hs.push(std::thread::spawn(move || {
                if bg {
                    background();
                }
                let _s = slot();
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(n, Ordering::SeqCst);
                order.lock().unwrap().push(i);
                std::thread::sleep(Duration::from_millis(30));
                now.fetch_sub(1, Ordering::SeqCst);
            }));
            std::thread::sleep(Duration::from_millis(30));
        }
        drop((a, b));
        for h in hs {
            h.join().unwrap();
        }
        assert!(most.load(Ordering::SeqCst) <= 2);
        let o = order.lock().unwrap().clone();
        assert_eq!(&o[..2].iter().copied().collect::<std::collections::HashSet<_>>(), &[2, 3].into_iter().collect());
        set_limit(0);
    }
}
