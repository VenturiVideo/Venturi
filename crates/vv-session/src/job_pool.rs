//! Threads doing the same kind of work, shared with what is left over from a
//! replaced project: that cannot be interrupted midway.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, mpsc};

type Task = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    queue: VecDeque<Task>,
    threads: usize,
}

#[derive(Default)]
pub struct JobPool(Arc<Mutex<State>>);

impl JobPool {
    /// Runs `task` once fewer than `limit` are running; until then it waits
    /// in a queue, without a thread of its own.
    pub fn run(&self, limit: usize, task: impl FnOnce() + Send + 'static) {
        {
            let mut state = self.0.lock().unwrap();
            if state.threads >= limit {
                state.queue.push_back(Box::new(task));
                return;
            }
            state.threads += 1;
        }
        let state = self.0.clone();
        std::thread::spawn(move || {
            let mut next: Option<Task> = Some(Box::new(task));
            while let Some(task) = next {
                // A panic must not end the thread while it is still counted.
                let _ = catch_unwind(AssertUnwindSafe(task));
                next = next_task(&state);
            }
        });
    }

    /// Like `run`, waking the host when the result is there. The channel
    /// closes without one if the task panicked or was discarded.
    pub fn run_for_result<T: Send + 'static>(
        &self,
        limit: usize,
        waker: crate::Waker,
        task: impl FnOnce() -> T + Send + 'static,
    ) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        self.run(limit, move || {
            let _ = tx.send(task());
            waker.wake();
        });
        rx
    }

    /// Drops the tasks that have not started.
    pub fn discard_queued(&self) {
        let queued = std::mem::take(&mut self.0.lock().unwrap().queue);
        drop(queued);
    }
}

impl Drop for JobPool {
    fn drop(&mut self) {
        self.discard_queued();
    }
}

fn next_task(state: &Mutex<State>) -> Option<Task> {
    let mut state = state.lock().unwrap();
    let task = state.queue.pop_front();
    if task.is_none() {
        state.threads -= 1;
    }
    task
}

#[cfg(test)]
#[path = "tests/job_pool.rs"]
mod tests;
