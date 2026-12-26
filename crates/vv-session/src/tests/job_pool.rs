use super::*;

#[test]
fn queued_tasks_take_no_thread_and_can_be_discarded() {
    let pool = JobPool::default();
    let (release, held) = mpsc::channel::<()>();
    pool.run(1, move || {
        let _ = held.recv();
    });
    let captured = Arc::new(());
    for _ in 0..100 {
        let captured = captured.clone();
        pool.run(1, move || drop(captured));
    }
    assert_eq!(pool.0.lock().unwrap().threads, 1);

    pool.discard_queued();
    assert_eq!(Arc::strong_count(&captured), 1);

    let after = pool.run_for_result(1, crate::Waker::default(), || 7);
    drop(release);
    assert_eq!(after.recv(), Ok(7));
}

#[test]
fn a_panic_does_not_block_the_next_task() {
    let pool = JobPool::default();
    let failed = pool.run_for_result(1, crate::Waker::default(), || panic!("expected"));
    let next = pool.run_for_result(1, crate::Waker::default(), || 7);
    assert_eq!(failed.recv(), Err::<(), _>(mpsc::RecvError));
    assert_eq!(next.recv(), Ok(7));
}
