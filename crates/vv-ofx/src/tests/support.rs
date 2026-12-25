use super::*;
use std::sync::atomic::AtomicBool;

fn threads(func: ThreadFunctionV1, count: c_uint, arg: *mut c_void) -> Status {
    // SAFETY: `arg` is what `func` expects and outlives the call, which joins its threads.
    unsafe { (MULTI_THREAD_SUITE.multi_thread)(func, count, arg) }
}

#[test]
fn every_index_runs_once_on_no_more_threads_than_cpus() {
    unsafe extern "C" fn count(index: c_uint, max: c_uint, arg: *mut c_void) {
        assert_eq!(max, cpus());
        // SAFETY: the test passes more than `max` counters.
        let runs = unsafe { std::slice::from_raw_parts(arg.cast::<AtomicU32>(), max as usize) };
        let mut current = c_uint::MAX;
        // SAFETY: `current` is writable.
        unsafe { (MULTI_THREAD_SUITE.multi_thread_index)(&mut current) };
        assert_eq!(current, index);
        runs[index as usize].fetch_add(1, Ordering::Relaxed);
    }
    let runs: Vec<AtomicU32> = (0..cpus() * 3).map(|_| AtomicU32::new(0)).collect();
    let arg = runs.as_ptr().cast_mut().cast();
    assert_eq!(threads(count, runs.len() as c_uint, arg), status::OK);
    let runs: Vec<u32> = runs.into_iter().map(AtomicU32::into_inner).collect();
    let (called, spare) = runs.split_at(cpus() as usize);
    assert!(called.iter().all(|n| *n == 1));
    assert!(spare.iter().all(|n| *n == 0));
}

#[test]
fn threads_cannot_start_threads() {
    unsafe extern "C" fn nested(_: c_uint, _: c_uint, arg: *mut c_void) {
        unsafe extern "C" fn nothing(_: c_uint, _: c_uint, _: *mut c_void) {}
        let refused = threads(nothing, 2, std::ptr::null_mut()) == status::ERR_EXISTS;
        // SAFETY: the test passes an AtomicBool.
        unsafe { &*arg.cast::<AtomicBool>() }.store(refused, Ordering::Relaxed);
    }
    let refused = AtomicBool::new(false);
    let arg = std::ptr::from_ref(&refused).cast_mut().cast();
    assert_eq!(threads(nested, 1, arg), status::OK);
    assert!(refused.into_inner());
}

#[test]
fn a_mutex_is_recursive_and_excludes_other_threads() {
    let mut handle = std::ptr::null_mut();
    // SAFETY: `handle` is writable.
    assert_eq!(unsafe { mutex_create(&mut handle, 1) }, status::OK);
    // SAFETY: the mutex lives until the end of the test.
    let mutex = unsafe { mutex(handle) }.unwrap();
    let try_elsewhere = || {
        thread::scope(|s| {
            let taken = s.spawn(|| {
                let taken = mutex.acquire(false);
                if taken == status::OK {
                    mutex.release();
                }
                taken
            });
            taken.join().unwrap()
        })
    };
    assert_eq!(mutex.acquire(true), status::OK);
    assert_eq!(mutex.release(), status::OK);
    assert_eq!(try_elsewhere(), status::FAILED);
    assert_eq!(mutex.release(), status::OK);
    assert_eq!(try_elsewhere(), status::OK);
    // SAFETY: nothing uses the mutex after this.
    assert_eq!(unsafe { mutex_destroy(handle) }, status::OK);
}

#[test]
fn memory_can_be_written_and_freed() {
    let mut memory = std::ptr::null_mut();
    // SAFETY: `memory` is writable, and used only between the two calls.
    unsafe {
        assert_eq!(
            memory_alloc(std::ptr::null_mut(), 64, &mut memory),
            status::OK
        );
        memory.cast::<u8>().write_bytes(7, 64);
        assert_eq!(memory_free(memory), status::OK);
        assert_eq!(memory_free(std::ptr::null_mut()), status::ERR_BAD_HANDLE);
    }
}
