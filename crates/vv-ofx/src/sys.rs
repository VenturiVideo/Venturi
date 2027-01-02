use std::ffi::{c_char, c_int, c_uint, c_void};

pub(crate) type Status = c_int;

pub(crate) type PropertySetHandle = *mut c_void;
pub(crate) type ParamSetHandle = *mut c_void;
pub(crate) type ParamHandle = *mut c_void;
pub(crate) type ImageEffectHandle = *mut c_void;
pub(crate) type ImageClipHandle = *mut c_void;
pub(crate) type ImageMemoryHandle = *mut c_void;
pub(crate) type MutexHandle = *mut c_void;

pub(crate) type OfxTime = f64;

pub(crate) type ThreadFunctionV1 = unsafe extern "C" fn(c_uint, c_uint, *mut c_void);

#[repr(C)]
pub(crate) struct OfxHost {
    pub(crate) host: PropertySetHandle,
    pub(crate) fetch_suite:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int) -> *const c_void,
}

#[repr(C)]
pub(crate) struct OfxPlugin {
    pub(crate) plugin_api: *const c_char,
    pub(crate) api_version: c_int,
    pub(crate) plugin_identifier: *const c_char,
    pub(crate) plugin_version_major: c_uint,
    pub(crate) plugin_version_minor: c_uint,
    pub(crate) set_host: unsafe extern "C" fn(*mut OfxHost),
    pub(crate) main_entry: unsafe extern "C" fn(
        *const c_char,
        *const c_void,
        PropertySetHandle,
        PropertySetHandle,
    ) -> Status,
}

#[repr(C)]
pub(crate) struct OfxRectD {
    pub(crate) x1: f64,
    pub(crate) y1: f64,
    pub(crate) x2: f64,
    pub(crate) y2: f64,
}

#[repr(C)]
pub(crate) struct OfxRangeD {
    pub(crate) min: f64,
    pub(crate) max: f64,
}

#[repr(C)]
pub(crate) struct PropertySuiteV1 {
    pub(crate) prop_set_pointer:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut c_void) -> Status,
    pub(crate) prop_set_string:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *const c_char) -> Status,
    pub(crate) prop_set_double:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, f64) -> Status,
    pub(crate) prop_set_int:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, c_int) -> Status,
    pub(crate) prop_set_pointer_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *const *mut c_void) -> Status,
    pub(crate) prop_set_string_n: unsafe extern "C" fn(
        PropertySetHandle,
        *const c_char,
        c_int,
        *const *const c_char,
    ) -> Status,
    pub(crate) prop_set_double_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *const f64) -> Status,
    pub(crate) prop_set_int_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *const c_int) -> Status,
    pub(crate) prop_get_pointer:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut *mut c_void) -> Status,
    pub(crate) prop_get_string:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut *const c_char) -> Status,
    pub(crate) prop_get_double:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut f64) -> Status,
    pub(crate) prop_get_int:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut c_int) -> Status,
    pub(crate) prop_get_pointer_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut *mut c_void) -> Status,
    pub(crate) prop_get_string_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut *const c_char) -> Status,
    pub(crate) prop_get_double_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut f64) -> Status,
    pub(crate) prop_get_int_n:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, c_int, *mut c_int) -> Status,
    pub(crate) prop_reset: unsafe extern "C" fn(PropertySetHandle, *const c_char) -> Status,
    pub(crate) prop_get_dimension:
        unsafe extern "C" fn(PropertySetHandle, *const c_char, *mut c_int) -> Status,
}

#[repr(C)]
pub(crate) struct MemorySuiteV1 {
    pub(crate) memory_alloc: unsafe extern "C" fn(*mut c_void, usize, *mut *mut c_void) -> Status,
    pub(crate) memory_free: unsafe extern "C" fn(*mut c_void) -> Status,
}

#[repr(C)]
pub(crate) struct MultiThreadSuiteV1 {
    pub(crate) multi_thread: unsafe extern "C" fn(ThreadFunctionV1, c_uint, *mut c_void) -> Status,
    pub(crate) multi_thread_num_cpus: unsafe extern "C" fn(*mut c_uint) -> Status,
    pub(crate) multi_thread_index: unsafe extern "C" fn(*mut c_uint) -> Status,
    pub(crate) multi_thread_is_spawned_thread: unsafe extern "C" fn() -> c_int,
    pub(crate) mutex_create: unsafe extern "C" fn(*mut MutexHandle, c_int) -> Status,
    pub(crate) mutex_destroy: unsafe extern "C" fn(MutexHandle) -> Status,
    pub(crate) mutex_lock: unsafe extern "C" fn(MutexHandle) -> Status,
    pub(crate) mutex_un_lock: unsafe extern "C" fn(MutexHandle) -> Status,
    pub(crate) mutex_try_lock: unsafe extern "C" fn(MutexHandle) -> Status,
}

#[repr(C)]
pub(crate) struct MessageSuiteV1 {
    pub(crate) message: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        ...
    ) -> Status,
}

#[repr(C)]
pub(crate) struct MessageSuiteV2 {
    pub(crate) message: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        ...
    ) -> Status,
    pub(crate) set_persistent_message: unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_char,
        ...
    ) -> Status,
    pub(crate) clear_persistent_message: unsafe extern "C" fn(*mut c_void) -> Status,
}

#[repr(C)]
pub(crate) struct ParameterSuiteV1 {
    pub(crate) param_define: unsafe extern "C" fn(
        ParamSetHandle,
        *const c_char,
        *const c_char,
        *mut PropertySetHandle,
    ) -> Status,
    pub(crate) param_get_handle: unsafe extern "C" fn(
        ParamSetHandle,
        *const c_char,
        *mut ParamHandle,
        *mut PropertySetHandle,
    ) -> Status,
    pub(crate) param_set_get_property_set:
        unsafe extern "C" fn(ParamSetHandle, *mut PropertySetHandle) -> Status,
    pub(crate) param_get_property_set:
        unsafe extern "C" fn(ParamHandle, *mut PropertySetHandle) -> Status,
    pub(crate) param_get_value: unsafe extern "C" fn(ParamHandle, ...) -> Status,
    pub(crate) param_get_value_at_time: unsafe extern "C" fn(ParamHandle, OfxTime, ...) -> Status,
    pub(crate) param_get_derivative: unsafe extern "C" fn(ParamHandle, OfxTime, ...) -> Status,
    pub(crate) param_get_integral:
        unsafe extern "C" fn(ParamHandle, OfxTime, OfxTime, ...) -> Status,
    pub(crate) param_set_value: unsafe extern "C" fn(ParamHandle, ...) -> Status,
    pub(crate) param_set_value_at_time: unsafe extern "C" fn(ParamHandle, OfxTime, ...) -> Status,
    pub(crate) param_get_num_keys: unsafe extern "C" fn(ParamHandle, *mut c_uint) -> Status,
    pub(crate) param_get_key_time:
        unsafe extern "C" fn(ParamHandle, c_uint, *mut OfxTime) -> Status,
    pub(crate) param_get_key_index:
        unsafe extern "C" fn(ParamHandle, OfxTime, c_int, *mut c_int) -> Status,
    pub(crate) param_delete_key: unsafe extern "C" fn(ParamHandle, OfxTime) -> Status,
    pub(crate) param_delete_all_keys: unsafe extern "C" fn(ParamHandle) -> Status,
    pub(crate) param_copy:
        unsafe extern "C" fn(ParamHandle, ParamHandle, OfxTime, *const OfxRangeD) -> Status,
    pub(crate) param_edit_begin: unsafe extern "C" fn(ParamSetHandle, *const c_char) -> Status,
    pub(crate) param_edit_end: unsafe extern "C" fn(ParamSetHandle) -> Status,
}

#[repr(C)]
pub(crate) struct ImageEffectSuiteV1 {
    pub(crate) get_property_set:
        unsafe extern "C" fn(ImageEffectHandle, *mut PropertySetHandle) -> Status,
    pub(crate) get_param_set:
        unsafe extern "C" fn(ImageEffectHandle, *mut ParamSetHandle) -> Status,
    pub(crate) clip_define:
        unsafe extern "C" fn(ImageEffectHandle, *const c_char, *mut PropertySetHandle) -> Status,
    pub(crate) clip_get_handle: unsafe extern "C" fn(
        ImageEffectHandle,
        *const c_char,
        *mut ImageClipHandle,
        *mut PropertySetHandle,
    ) -> Status,
    pub(crate) clip_get_property_set:
        unsafe extern "C" fn(ImageClipHandle, *mut PropertySetHandle) -> Status,
    pub(crate) clip_get_image: unsafe extern "C" fn(
        ImageClipHandle,
        OfxTime,
        *const OfxRectD,
        *mut PropertySetHandle,
    ) -> Status,
    pub(crate) clip_release_image: unsafe extern "C" fn(PropertySetHandle) -> Status,
    pub(crate) clip_get_region_of_definition:
        unsafe extern "C" fn(ImageClipHandle, OfxTime, *mut OfxRectD) -> Status,
    pub(crate) abort: unsafe extern "C" fn(ImageEffectHandle) -> c_int,
    pub(crate) image_memory_alloc:
        unsafe extern "C" fn(ImageEffectHandle, usize, *mut ImageMemoryHandle) -> Status,
    pub(crate) image_memory_free: unsafe extern "C" fn(ImageMemoryHandle) -> Status,
    pub(crate) image_memory_lock:
        unsafe extern "C" fn(ImageMemoryHandle, *mut *mut c_void) -> Status,
    pub(crate) image_memory_unlock: unsafe extern "C" fn(ImageMemoryHandle) -> Status,
}

pub(crate) mod status {
    use super::Status;

    pub(crate) const OK: Status = 0;
    pub(crate) const FAILED: Status = 1;
    pub(crate) const ERR_UNKNOWN: Status = 3;
    pub(crate) const ERR_UNSUPPORTED: Status = 5;
    pub(crate) const ERR_EXISTS: Status = 6;
    pub(crate) const ERR_MEMORY: Status = 8;
    pub(crate) const ERR_BAD_HANDLE: Status = 9;
    pub(crate) const ERR_BAD_INDEX: Status = 10;
    pub(crate) const ERR_VALUE: Status = 11;
    pub(crate) const REPLY_DEFAULT: Status = 14;
}
