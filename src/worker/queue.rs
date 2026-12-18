//! Queue of appids to process.

use std::collections::VecDeque;

/// Queue of appids to process (without duplicates) and the progress of the current batch.
#[derive(Default)]
pub struct JobQueue {
    pending: VecDeque<u32>,
    done: usize,
    total: usize,
    /// How many appids in a row were deferred with no progress at all.
    stalled: usize,
}

impl JobQueue {
    /// Adds appids not yet queued to the back, in order; new ones count toward the batch total.
    pub fn merge(&mut self, ids: &[u32]) {
        self.stalled = 0;
        for &id in ids {
            if !self.pending.contains(&id) {
                self.pending.push_back(id);
                self.total += 1;
            }
        }
    }

    /// Moves to the front; one already in the queue is moved there and not counted twice.
    pub fn force_front(&mut self, appid: u32) {
        self.stalled = 0;
        if let Some(i) = self.pending.iter().position(|&x| x == appid) {
            self.pending.remove(i);
        } else {
            self.total += 1;
        }
        self.pending.push_front(appid);
    }

    /// An appid deferred because a source's host is paused goes back to the end, without affecting progress;
    /// progressed means something was still fetched or written this time.
    pub fn defer(&mut self, appid: u32, progressed: bool) {
        if !self.pending.contains(&appid) {
            self.pending.push_back(appid);
        }
        self.stalled = if progressed { 0 } else { self.stalled + 1 };
    }

    /// Every appid in the queue has been deferred for a whole round with no progress: all remaining work waits on paused hosts.
    pub fn all_deferred(&self) -> bool {
        !self.pending.is_empty() && self.stalled >= self.pending.len()
    }

    /// Tries another round after an idle wait.
    pub fn reset_stall(&mut self) {
        self.stalled = 0;
    }

    pub fn pop(&mut self) -> Option<u32> {
        self.pending.pop_front()
    }

    /// One appid is done: returns (done, total); when the queue is empty the batch ends and the counts reset.
    pub fn finish(&mut self) -> (usize, usize) {
        self.done += 1;
        self.stalled = 0;
        let progress = (self.done, self.total.max(self.done));
        if self.pending.is_empty() {
            self.done = 0;
            self.total = 0;
        }
        progress
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Lists the appids still in the queue, in order (without taking them out).
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.pending.iter().copied()
    }

    /// Progress of the current batch (done, total).
    pub fn progress(&self) -> (usize, usize) {
        (self.done, self.total.max(self.done))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(q: &mut JobQueue) -> Vec<u32> {
        std::iter::from_fn(|| q.pop()).collect()
    }

    #[test]
    fn queue_merge_dedups_and_keeps_order() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2, 2, 3]);
        q.merge(&[3, 4, 1]);
        assert_eq!(drain(&mut q), [1, 2, 3, 4]);
    }

    #[test]
    fn queue_force_front_moves_existing_ahead() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2, 3]);
        q.force_front(3);
        q.force_front(9);
        assert_eq!(drain(&mut q), [9, 3, 1, 2]);
    }

    #[test]
    fn queue_defer_goes_to_back() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2]);
        let first = q.pop().unwrap();
        q.defer(first, false);
        assert_eq!(drain(&mut q), [2, 1]);
    }

    #[test]
    fn queue_all_deferred_after_full_cycle_without_progress() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2]);
        assert!(!q.all_deferred());
        let a = q.pop().unwrap();
        q.defer(a, false);
        assert!(!q.all_deferred(), "2 has not been tried yet");
        let b = q.pop().unwrap();
        q.defer(b, true);
        assert!(!q.all_deferred(), "progress restarts the count");
        let a = q.pop().unwrap();
        q.defer(a, false);
        let b = q.pop().unwrap();
        q.defer(b, false);
        assert!(q.all_deferred());
        q.reset_stall();
        assert!(!q.all_deferred());
        let a = q.pop().unwrap();
        q.defer(a, false);
        let b = q.pop().unwrap();
        q.defer(b, false);
        assert!(q.all_deferred());
        q.merge(&[3]);
        assert!(!q.all_deferred(), "new work coming in means trying again");
    }

    #[test]
    fn queue_progress_counts_batch_and_resets_when_drained() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2]);
        q.pop();
        assert_eq!(q.finish(), (1, 2));
        // New appids merged in mid-batch: the total grows, duplicates do not count.
        q.merge(&[2, 3]);
        let id = q.pop().unwrap();
        q.defer(id, false);
        q.pop();
        assert_eq!(q.finish(), (2, 3));
        q.pop();
        assert_eq!(q.finish(), (3, 3));
        assert!(q.is_empty());
        // After the queue empties, the next batch counts from zero.
        q.merge(&[7]);
        q.pop();
        assert_eq!(q.finish(), (1, 1));
    }

    #[test]
    fn progress_is_known_right_after_merge() {
        let mut q = JobQueue::default();
        assert_eq!(q.progress(), (0, 0));
        q.merge(&[1, 2, 3]);
        assert_eq!(
            q.progress(),
            (0, 3),
            "the total is there once queued, without waiting for the first game to finish"
        );
        q.pop();
        q.finish();
        assert_eq!(q.progress(), (1, 3));
    }
}
