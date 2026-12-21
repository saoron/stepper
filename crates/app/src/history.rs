//! Undo / redo of whole-state snapshots (used for part visibility).

/// Steps kept; older ones are dropped.
const MAX: usize = 200;

pub struct History<T> {
    undo: Vec<T>,
    redo: Vec<T>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        History {
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

impl<T: PartialEq> History<T> {
    /// A change from `before` to `after`; no-ops are not recorded.
    pub fn record(&mut self, before: T, after: &T) {
        if before == *after {
            return;
        }
        if self.undo.len() == MAX {
            self.undo.remove(0);
        }
        self.undo.push(before);
        self.redo.clear();
    }

    /// The state to go back to, given the current one.
    pub fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo.pop()?;
        self.redo.push(current);
        Some(prev)
    }

    /// The state to go forward to, given the current one.
    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn undo_redo_round_trip() {
        let mut h = History::default();
        let mut state = 0;
        for next in [1, 2, 3] {
            h.record(state, &next);
            state = next;
        }
        h.record(state, &state); // no-op: not recorded
        state = h.undo(state).unwrap();
        assert_eq!(state, 2);
        state = h.undo(state).unwrap();
        assert_eq!(state, 1);
        state = h.redo(state).unwrap();
        assert_eq!(state, 2);
        // A new change drops the redo branch.
        h.record(state, &7);
        state = 7;
        assert!(h.redo(state).is_none());
        assert_eq!(h.undo(state), Some(2));
        assert_eq!(h.undo(2), Some(1));
        assert_eq!(h.undo(1), Some(0));
        assert!(h.undo(0).is_none());
    }

    #[test]
    fn keeps_the_last_max_steps() {
        let mut h = History::default();
        for i in 0..super::MAX + 50 {
            h.record(i, &(i + 1));
        }
        let mut state = super::MAX + 50;
        let mut n = 0;
        while let Some(s) = h.undo(state) {
            state = s;
            n += 1;
        }
        assert_eq!(n, super::MAX);
        assert_eq!(state, 50);
    }
}
