//! 待處理的 appid 佇列。

use std::collections::VecDeque;

/// 待處理的 appid 佇列（去重）與目前這批的進度。
#[derive(Default)]
pub struct JobQueue {
    pending: VecDeque<u32>,
    done: usize,
    total: usize,
    /// 連續幾個 appid 被延後且沒有任何進展。
    stalled: usize,
}

impl JobQueue {
    /// 把尚未排隊的 appid 依序加到隊尾；新加入的計入本批總數。
    pub fn merge(&mut self, ids: &[u32]) {
        self.stalled = 0;
        for &id in ids {
            if !self.pending.contains(&id) {
                self.pending.push_back(id);
                self.total += 1;
            }
        }
    }

    /// 排到最前面；原本已在佇列中就移過來，不重複計數。
    pub fn force_front(&mut self, appid: u32) {
        self.stalled = 0;
        if let Some(i) = self.pending.iter().position(|&x| x == appid) {
            self.pending.remove(i);
        } else {
            self.total += 1;
        }
        self.pending.push_front(appid);
    }

    /// 有來源因主機暫停而延後的 appid 放回隊尾，不影響進度；
    /// progressed 表示這次仍有抓到或寫入東西。
    pub fn defer(&mut self, appid: u32, progressed: bool) {
        if !self.pending.contains(&appid) {
            self.pending.push_back(appid);
        }
        self.stalled = if progressed { 0 } else { self.stalled + 1 };
    }

    /// 佇列中每個 appid 都已延後過一輪且毫無進展：剩下的工作都卡在暫停中的主機。
    pub fn all_deferred(&self) -> bool {
        !self.pending.is_empty() && self.stalled >= self.pending.len()
    }

    /// 閒置等待後重新嘗試一輪。
    pub fn reset_stall(&mut self) {
        self.stalled = 0;
    }

    pub fn pop(&mut self) -> Option<u32> {
        self.pending.pop_front()
    }

    /// 一個 appid 處理完：回傳 (done, total)；佇列清空時本批結束、計數歸零。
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

    /// 依序列出還在佇列中的 appid（不取出）。
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.pending.iter().copied()
    }

    /// 目前這批的進度 (done, total)。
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
        assert!(!q.all_deferred(), "還有 2 沒試過");
        let b = q.pop().unwrap();
        q.defer(b, true);
        assert!(!q.all_deferred(), "有進展就重新計算");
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
        assert!(!q.all_deferred(), "新工作進來要重新嘗試");
    }

    #[test]
    fn queue_progress_counts_batch_and_resets_when_drained() {
        let mut q = JobQueue::default();
        q.merge(&[1, 2]);
        q.pop();
        assert_eq!(q.finish(), (1, 2));
        // 處理中途合併進新的 appid：總數增加，重複的不算。
        q.merge(&[2, 3]);
        let id = q.pop().unwrap();
        q.defer(id, false);
        q.pop();
        assert_eq!(q.finish(), (2, 3));
        q.pop();
        assert_eq!(q.finish(), (3, 3));
        assert!(q.is_empty());
        // 佇列清空後，下一批重新計數。
        q.merge(&[7]);
        q.pop();
        assert_eq!(q.finish(), (1, 1));
    }

    #[test]
    fn progress_is_known_right_after_merge() {
        let mut q = JobQueue::default();
        assert_eq!(q.progress(), (0, 0));
        q.merge(&[1, 2, 3]);
        assert_eq!(q.progress(), (0, 3), "排入就有總數，不必等第一款做完");
        q.pop();
        q.finish();
        assert_eq!(q.progress(), (1, 3));
    }
}
