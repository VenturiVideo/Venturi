use std::cell::Cell;
use std::ffi::{CStr, VaList, c_char, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread::{self, ThreadId};

use crate::lock;
use crate::sys::*;

#[cfg_attr(
    all(windows, target_env = "msvc"),
    link(name = "legacy_stdio_definitions")
)]
unsafe extern "C" {
    fn vsnprintf(buf: *mut c_char, size: usize, format: *const c_char, args: VaList<'_>) -> c_int;
}

const QUESTION: &str = "OfxMessageQuestion";

unsafe fn log(kind: *const c_char, format: *const c_char, args: VaList<'_>) -> Status {
    if format.is_null() {
        return status::OK;
    }
    let mut buf = [0 as c_char; 1024];
    // SAFETY: `buf` is 1024 bytes, `format` is a valid C string, and `args` matches it.
    let n = unsafe { vsnprintf(buf.as_mut_ptr(), buf.len(), format, args) };
    let text = if n < 0 {
        String::new()
    } else {
        // SAFETY: vsnprintf NUL-terminates the buffer whenever size > 0.
        unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    let kind = if kind.is_null() {
        String::new()
    } else {
        // SAFETY: the plugin keeps messageType alive for the duration of the call.
        unsafe { CStr::from_ptr(kind) }
            .to_string_lossy()
            .into_owned()
    };
    eprintln!("vv-ofx: {kind}: {text}");
    if kind == QUESTION {
        status::REPLY_DEFAULT
    } else {
        status::OK
    }
}

unsafe extern "C" fn message(
    _handle: *mut c_void,
    message_type: *const c_char,
    _message_id: *const c_char,
    format: *const c_char,
    args: ...
) -> Status {
    // SAFETY: `args` is the VaList of the trailing C arguments; all pointers are plugin-owned.
    unsafe { log(message_type, format, args) }
}

unsafe extern "C" fn clear_persistent_message(_handle: *mut c_void) -> Status {
    status::OK
}

unsafe extern "C" fn memory_alloc(
    _host: *mut c_void,
    size: usize,
    ptr: *mut *mut c_void,
) -> Status {
    if ptr.is_null() {
        return status::ERR_VALUE;
    }
    // malloc(0) may return null, so never ask for less than one byte.
    let p = unsafe { libc::malloc(size.max(1)) };
    if p.is_null() {
        return status::ERR_MEMORY;
    }
    // SAFETY: `ptr` is a valid out-pointer owned by the caller for this call.
    unsafe {
        *ptr = p;
    }
    status::OK
}

unsafe extern "C" fn memory_free(ptr: *mut c_void) -> Status {
    if ptr.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: the pointer came from memory_alloc and is not freed yet.
    unsafe { libc::free(ptr) };
    status::OK
}

thread_local! {
    static INDEX: Cell<Option<c_uint>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct Job {
    func: ThreadFunctionV1,
    max: c_uint,
    arg: *mut c_void,
}

// SAFETY: the plugin guarantees func and arg stay valid for the whole multiThread call.
unsafe impl Send for Job {}
// SAFETY: the plugin guarantees func and arg stay valid for the whole multiThread call.
unsafe impl Sync for Job {}

impl Job {
    fn run(self, next: &AtomicU32) {
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= self.max {
                break;
            }
            INDEX.with(|c| c.set(Some(i)));
            // SAFETY: func/arg are valid for this call and `i` is below max.
            unsafe { (self.func)(i, self.max, self.arg) };
        }
        INDEX.with(|c| c.set(None));
    }
}

fn cpus() -> c_uint {
    thread::available_parallelism()
        .map(|n| n.get() as c_uint)
        .unwrap_or(1)
}

unsafe extern "C" fn multi_thread(
    func: ThreadFunctionV1,
    n_threads: c_uint,
    arg: *mut c_void,
) -> Status {
    if INDEX.with(|c| c.get()).is_some() {
        return status::ERR_EXISTS;
    }
    let max = if n_threads == 0 {
        cpus()
    } else {
        n_threads.min(cpus())
    };
    let job = Job { func, max, arg };
    let next = AtomicU32::new(0);
    thread::scope(|s| {
        for _ in 1..max {
            // A failed spawn leaves the remaining calls to the calling thread below.
            if thread::Builder::new()
                .spawn_scoped(s, || job.run(&next))
                .is_err()
            {
                break;
            }
        }
        job.run(&next);
    });
    status::OK
}

unsafe extern "C" fn multi_thread_num_cpus(cpus_out: *mut c_uint) -> Status {
    if cpus_out.is_null() {
        return status::ERR_VALUE;
    }
    let n = if INDEX.with(|c| c.get()).is_some() {
        1
    } else {
        cpus()
    };
    // SAFETY: `cpus_out` is a valid out-pointer owned by the caller for this call.
    unsafe {
        *cpus_out = n;
    }
    status::OK
}

unsafe extern "C" fn multi_thread_index(index_out: *mut c_uint) -> Status {
    if index_out.is_null() {
        return status::ERR_VALUE;
    }
    let n = INDEX.with(|c| c.get().unwrap_or(0));
    // SAFETY: `index_out` is a valid out-pointer owned by the caller for this call.
    unsafe {
        *index_out = n;
    }
    status::OK
}

unsafe extern "C" fn multi_thread_is_spawned_thread() -> c_int {
    i32::from(INDEX.with(|c| c.get()).is_some())
}

struct OfxMutex {
    state: Mutex<(Option<ThreadId>, c_int)>,
    freed: Condvar,
}

impl OfxMutex {
    fn acquire(&self, wait: bool) -> Status {
        let mut guard = lock(&self.state);
        loop {
            let (owner, count) = *guard;
            if owner == Some(thread::current().id()) {
                *guard = (owner, count + 1);
                return status::OK;
            }
            if owner.is_none() {
                *guard = (Some(thread::current().id()), 1);
                return status::OK;
            }
            if !wait {
                return status::FAILED;
            }
            guard = self.freed.wait(guard).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn release(&self) -> Status {
        let mut guard = lock(&self.state);
        let (owner, count) = *guard;
        if owner != Some(thread::current().id()) {
            return status::FAILED;
        }
        if count <= 1 {
            *guard = (None, 0);
            self.freed.notify_one();
        } else {
            *guard = (owner, count - 1);
        }
        status::OK
    }
}

unsafe fn mutex<'a>(handle: MutexHandle) -> Option<&'a OfxMutex> {
    if handle.is_null() {
        return None;
    }
    // SAFETY: the handle came from mutex_create and is alive for this call.
    unsafe { handle.cast::<OfxMutex>().as_ref() }
}

unsafe extern "C" fn mutex_create(handle_out: *mut MutexHandle, lock_count: c_int) -> Status {
    if handle_out.is_null() {
        return status::ERR_VALUE;
    }
    let held = lock_count.max(0);
    let owner = if held > 0 {
        Some(thread::current().id())
    } else {
        None
    };
    let m = Box::new(OfxMutex {
        state: Mutex::new((owner, held)),
        freed: Condvar::new(),
    });
    // SAFETY: `handle_out` is a valid out-pointer; the box is handed to the plugin and freed by mutex_destroy.
    unsafe {
        *handle_out = Box::into_raw(m) as MutexHandle;
    }
    status::OK
}

unsafe extern "C" fn mutex_destroy(handle: MutexHandle) -> Status {
    if handle.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: the handle came from mutex_create and is not destroyed yet.
    unsafe { drop(Box::from_raw(handle as *mut OfxMutex)) };
    status::OK
}

unsafe extern "C" fn mutex_lock(handle: MutexHandle) -> Status {
    let Some(m) = (unsafe { mutex(handle) }) else {
        return status::ERR_BAD_HANDLE;
    };
    m.acquire(true)
}

unsafe extern "C" fn mutex_try_lock(handle: MutexHandle) -> Status {
    let Some(m) = (unsafe { mutex(handle) }) else {
        return status::ERR_BAD_HANDLE;
    };
    m.acquire(false)
}

unsafe extern "C" fn mutex_un_lock(handle: MutexHandle) -> Status {
    let Some(m) = (unsafe { mutex(handle) }) else {
        return status::ERR_BAD_HANDLE;
    };
    m.release()
}

pub(crate) static MEMORY_SUITE: MemorySuiteV1 = MemorySuiteV1 {
    memory_alloc,
    memory_free,
};

pub(crate) static MULTI_THREAD_SUITE: MultiThreadSuiteV1 = MultiThreadSuiteV1 {
    multi_thread,
    multi_thread_num_cpus,
    multi_thread_index,
    multi_thread_is_spawned_thread,
    mutex_create,
    mutex_destroy,
    mutex_lock,
    mutex_un_lock,
    mutex_try_lock,
};

pub(crate) static MESSAGE_SUITE_V1: MessageSuiteV1 = MessageSuiteV1 { message };

pub(crate) static MESSAGE_SUITE_V2: MessageSuiteV2 = MessageSuiteV2 {
    message,
    set_persistent_message: message,
    clear_persistent_message,
};

#[cfg(test)]
#[path = "tests/support.rs"]
mod tests;
