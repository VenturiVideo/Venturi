use std::ffi::{CStr, VaList, c_char, c_int, c_uint};

use crate::OfxError;
use crate::params::{Param, ParamSet, ParamValue, Shape, Stored};
use crate::sys::*;

pub(crate) static PARAMETER_SUITE: ParameterSuiteV1 = ParameterSuiteV1 {
    param_define,
    param_get_handle,
    param_set_get_property_set,
    param_get_property_set,
    param_get_value,
    param_get_value_at_time,
    param_get_derivative,
    param_get_integral,
    param_set_value,
    param_set_value_at_time,
    param_get_num_keys,
    param_get_key_time,
    param_get_key_index,
    param_delete_key,
    param_delete_all_keys,
    param_copy,
    param_edit_begin,
    param_edit_end,
};

fn done(result: Result<(), OfxError>) -> Status {
    match result {
        Ok(()) => status::OK,
        Err(_) => status::ERR_VALUE,
    }
}

unsafe fn param_ref<'a>(handle: ParamHandle) -> Option<&'a Param> {
    if handle.is_null() {
        return None;
    }
    // SAFETY: the handle came from Param::handle and outlives this borrow.
    Some(unsafe { &*(handle.cast::<Param>()) })
}

unsafe fn read(param: ParamHandle, args: &mut VaList<'_>) -> Status {
    // SAFETY: the handle came from Param::handle and outlives this borrow.
    let Some(param) = (unsafe { param_ref(param) }) else {
        return status::ERR_BAD_HANDLE;
    };
    if param.kind.shape().is_none() {
        return status::ERR_UNSUPPORTED;
    }
    let stored = param.value();
    match stored.as_ref() {
        None => status::ERR_BAD_HANDLE,
        Some(Stored::Ints(v)) => {
            for slot in v.iter() {
                // SAFETY: the caller passed one *mut c_int per component of this param.
                unsafe { *args.next_arg::<*mut c_int>() = *slot };
            }
            status::OK
        }
        // SAFETY: the caller passed one *mut f64 per component of this param.
        Some(Stored::Doubles(v)) => unsafe { fill(args, v.iter().copied()) },
        Some(Stored::Text(text)) => {
            // SAFETY: the caller passed one *mut *const c_char; the CString lives in the param.
            unsafe { *args.next_arg::<*mut *const c_char>() = text.as_ptr() };
            status::OK
        }
    }
}

unsafe fn write(param: ParamHandle, args: &mut VaList<'_>) -> Status {
    // SAFETY: the handle came from Param::handle and outlives this borrow.
    let Some(param) = (unsafe { param_ref(param) }) else {
        return status::ERR_BAD_HANDLE;
    };
    match param.kind.shape() {
        None => status::ERR_UNSUPPORTED,
        Some(Shape::Ints(n)) => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                // SAFETY: the caller passed one c_int per component of this param.
                v.push(unsafe { args.next_arg::<c_int>() });
            }
            done(param.set_by_plugin(ParamValue::Ints(v)))
        }
        Some(Shape::Doubles(n)) => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                // SAFETY: the caller passed one f64 per component of this param.
                v.push(unsafe { args.next_arg::<f64>() });
            }
            done(param.set_by_plugin(ParamValue::Doubles(v)))
        }
        Some(Shape::Text) => {
            // SAFETY: the caller passed one *const c_char holding the new text.
            let text = unsafe { args.next_arg::<*const c_char>() };
            if text.is_null() {
                return status::ERR_VALUE;
            }
            // SAFETY: a text the plugin passes is NUL-terminated.
            let text = unsafe { CStr::from_ptr(text) };
            done(param.set_by_plugin(ParamValue::Text(text.to_string_lossy().into_owned())))
        }
    }
}

unsafe fn fill(args: &mut VaList<'_>, values: impl Iterator<Item = f64>) -> Status {
    for value in values {
        // SAFETY: the caller passed one *mut f64 per component of this param.
        unsafe { *args.next_arg::<*mut f64>() = value };
    }
    status::OK
}

unsafe fn scaled(param: ParamHandle, args: &mut VaList<'_>, factor: f64) -> Status {
    // SAFETY: the handle came from Param::handle and outlives this borrow.
    let Some(param) = (unsafe { param_ref(param) }) else {
        return status::ERR_BAD_HANDLE;
    };
    let stored = param.value();
    let Some(Stored::Doubles(v)) = stored.as_ref() else {
        return status::ERR_BAD_HANDLE;
    };
    for value in v.iter().map(|&x| x * factor) {
        let out = unsafe { args.next_arg::<*mut f64>() };
        if out.is_null() {
            return status::ERR_VALUE;
        }
        // SAFETY: out is non-null and the caller passed one *mut f64 per component.
        unsafe { *out = value };
    }
    status::OK
}

unsafe extern "C" fn param_define(
    set: ParamSetHandle,
    kind: *const c_char,
    name: *const c_char,
    out: *mut PropertySetHandle,
) -> Status {
    if kind.is_null() || name.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the handle came from ParamSet::handle and outlives this call.
    let Some(set) = (unsafe { ParamSet::from_handle(set) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: both pointers are non-null and NUL-terminated by the caller.
    let kind = unsafe { CStr::from_ptr(kind) };
    let name = unsafe { CStr::from_ptr(name) };
    match set.define(kind, name) {
        Ok(param) => {
            if !out.is_null() {
                // SAFETY: out points to caller storage valid for this call.
                unsafe { *out = param.props.handle() };
            }
            status::OK
        }
        Err(code) => code,
    }
}

unsafe extern "C" fn param_get_handle(
    set: ParamSetHandle,
    name: *const c_char,
    out_handle: *mut ParamHandle,
    out_props: *mut PropertySetHandle,
) -> Status {
    if name.is_null() || out_handle.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the handle came from ParamSet::handle and outlives this call.
    let Some(set) = (unsafe { ParamSet::from_handle(set) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: the pointer is non-null and NUL-terminated by the caller.
    let name = unsafe { CStr::from_ptr(name) };
    let Some(param) = set.find(name) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: both out pointers are caller storage valid for this call.
    unsafe {
        *out_handle = param.handle();
        if !out_props.is_null() {
            *out_props = param.props.handle();
        }
    }
    status::OK
}

unsafe extern "C" fn param_set_get_property_set(
    set: ParamSetHandle,
    out: *mut PropertySetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the handle came from ParamSet::handle and outlives this call.
    let Some(set) = (unsafe { ParamSet::from_handle(set) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: out points to caller storage valid for this call.
    unsafe { *out = set.props().handle() };
    status::OK
}

unsafe extern "C" fn param_get_property_set(
    param: ParamHandle,
    out: *mut PropertySetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the handle came from Param::handle and outlives this call.
    let Some(param) = (unsafe { param_ref(param) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: out points to caller storage valid for this call.
    unsafe { *out = param.props.handle() };
    status::OK
}

unsafe extern "C" fn param_get_value(param: ParamHandle, mut args: ...) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { read(param, &mut args) }
}

unsafe extern "C" fn param_get_value_at_time(
    param: ParamHandle,
    _time: OfxTime,
    mut args: ...
) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { read(param, &mut args) }
}

unsafe extern "C" fn param_get_derivative(
    param: ParamHandle,
    _time: OfxTime,
    mut args: ...
) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { scaled(param, &mut args, 0.0) }
}

unsafe extern "C" fn param_get_integral(
    param: ParamHandle,
    t1: OfxTime,
    t2: OfxTime,
    mut args: ...
) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { scaled(param, &mut args, t2 - t1) }
}

unsafe extern "C" fn param_set_value(param: ParamHandle, mut args: ...) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { write(param, &mut args) }
}

unsafe extern "C" fn param_set_value_at_time(
    param: ParamHandle,
    _time: OfxTime,
    mut args: ...
) -> Status {
    // SAFETY: args is valid for the duration of this call.
    unsafe { write(param, &mut args) }
}

unsafe extern "C" fn param_get_num_keys(param: ParamHandle, out: *mut c_uint) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    if param.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: out points to caller storage valid for this call.
    unsafe { *out = 0 };
    status::OK
}

unsafe extern "C" fn param_get_key_time(
    param: ParamHandle,
    _index: c_uint,
    _out: *mut OfxTime,
) -> Status {
    if param.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::ERR_BAD_INDEX
}

unsafe extern "C" fn param_get_key_index(
    param: ParamHandle,
    _time: OfxTime,
    _before: c_int,
    _out: *mut c_int,
) -> Status {
    if param.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::FAILED
}

unsafe extern "C" fn param_delete_key(param: ParamHandle, _time: OfxTime) -> Status {
    if param.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::ERR_BAD_INDEX
}

unsafe extern "C" fn param_delete_all_keys(param: ParamHandle) -> Status {
    if param.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::OK
}

unsafe extern "C" fn param_copy(
    to: ParamHandle,
    from: ParamHandle,
    _time: OfxTime,
    _range: *const OfxRangeD,
) -> Status {
    // SAFETY: both handles came from Param::handle and outlive this call.
    let (Some(from), Some(to)) = (unsafe { param_ref(from) }, unsafe { param_ref(to) }) else {
        return status::ERR_BAD_HANDLE;
    };
    if from.kind != to.kind {
        return status::ERR_VALUE;
    }
    let value = {
        let stored = from.value();
        stored.as_ref().map(ParamValue::from)
    };
    let Some(value) = value else {
        return status::ERR_BAD_HANDLE;
    };
    done(to.set_by_plugin(value))
}

unsafe extern "C" fn param_edit_begin(set: ParamSetHandle, _name: *const c_char) -> Status {
    if set.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::OK
}

unsafe extern "C" fn param_edit_end(set: ParamSetHandle) -> Status {
    if set.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    status::OK
}
