//! Limit on threads doing the same kind of work, shared with the ones left
//! over from a replaced project: those cannot be interrupted midway.

use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone, Default)]
pub struct Slots(Arc<(Mutex<usize>, Condvar)>);

/// Holds a slot until dropped.
pub struct Slot(Slots);

impl Slots {
    /// Waits until fewer than `limit` slots are taken.
    pub fn acquire(&self, limit: usize) -> Slot {
        let (taken, freed) = &*self.0;
        let mut taken = freed
            .wait_while(taken.lock().unwrap(), |taken| *taken >= limit)
            .unwrap();
        *taken += 1;
        Slot(self.clone())
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let (taken, freed) = &*self.0.0;
        *taken.lock().unwrap() -= 1;
        freed.notify_one();
    }
}
