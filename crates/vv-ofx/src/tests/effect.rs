use super::*;

#[test]
fn a_failed_memory_call_clears_its_output() {
    let mut handle = std::ptr::dangling_mut();
    // SAFETY: the outputs are writable, and neither call returns memory.
    unsafe {
        let status = image_memory_alloc(std::ptr::null_mut(), usize::MAX, &mut handle);
        assert_eq!((status, handle), (status::ERR_MEMORY, std::ptr::null_mut()));
        let mut data = std::ptr::dangling_mut();
        let status = image_memory_lock(std::ptr::null_mut(), &mut data);
        assert_eq!(
            (status, data),
            (status::ERR_BAD_HANDLE, std::ptr::null_mut())
        );
    }
}
