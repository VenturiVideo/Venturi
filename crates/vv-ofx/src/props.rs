use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::Mutex;

use crate::lock;
use crate::sys::{PropertySetHandle, PropertySuiteV1, Status, status};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Values {
    Int(Vec<c_int>),
    Double(Vec<f64>),
    String(Vec<CString>),
    Pointer(Vec<*mut c_void>),
}

// SAFETY: the pointers are opaque to the host, which never dereferences them.
unsafe impl Send for Values {}

impl Values {
    fn len(&self) -> usize {
        match self {
            Values::Int(v) => v.len(),
            Values::Double(v) => v.len(),
            Values::String(v) => v.len(),
            Values::Pointer(v) => v.len(),
        }
    }
}

trait Element: Clone {
    type Raw: Copy;
    fn list(values: &Values) -> Option<&Vec<Self>>;
    fn list_mut(values: &mut Values) -> Option<&mut Vec<Self>>;
    fn wrap(list: Vec<Self>) -> Values;
    /// `None` for a null string.
    unsafe fn read(raw: Self::Raw) -> Option<Self>;
    fn raw(&self) -> Self::Raw;
}

macro_rules! plain_element {
    ($t:ty, $variant:ident) => {
        impl Element for $t {
            type Raw = Self;

            fn list(values: &Values) -> Option<&Vec<Self>> {
                match values {
                    Values::$variant(list) => Some(list),
                    _ => None,
                }
            }

            fn list_mut(values: &mut Values) -> Option<&mut Vec<Self>> {
                match values {
                    Values::$variant(list) => Some(list),
                    _ => None,
                }
            }

            fn wrap(list: Vec<Self>) -> Values {
                Values::$variant(list)
            }

            unsafe fn read(raw: Self) -> Option<Self> {
                Some(raw)
            }

            fn raw(&self) -> Self {
                *self
            }
        }
    };
}

plain_element!(c_int, Int);
plain_element!(f64, Double);
plain_element!(*mut c_void, Pointer);

impl Element for CString {
    type Raw = *const c_char;

    fn list(values: &Values) -> Option<&Vec<Self>> {
        match values {
            Values::String(list) => Some(list),
            _ => None,
        }
    }

    fn list_mut(values: &mut Values) -> Option<&mut Vec<Self>> {
        match values {
            Values::String(list) => Some(list),
            _ => None,
        }
    }

    fn wrap(list: Vec<Self>) -> Values {
        Values::String(list)
    }

    /// # Safety
    /// `raw` is null or a NUL-terminated C string valid for the call.
    unsafe fn read(raw: Self::Raw) -> Option<Self> {
        if raw.is_null() {
            return None;
        }
        Some(unsafe { CStr::from_ptr(raw) }.to_owned())
    }

    fn raw(&self) -> Self::Raw {
        self.as_ptr()
    }
}

#[derive(Clone)]
struct Entry {
    value: Values,
    /// `None`: created by the plugin.
    default: Option<Values>,
}

pub(crate) struct PropertySet {
    entries: Mutex<HashMap<CString, Entry>>,
}

impl Clone for PropertySet {
    fn clone(&self) -> Self {
        PropertySet {
            entries: Mutex::new(lock(&self.entries).clone()),
        }
    }
}

impl PropertySet {
    pub(crate) fn new() -> Self {
        PropertySet {
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn define(&self, name: &CStr, values: Values) {
        let mut entries = lock(&self.entries);
        entries.insert(
            name.to_owned(),
            Entry {
                default: Some(values.clone()),
                value: values,
            },
        );
    }

    pub(crate) fn define_int(&self, name: &CStr, values: &[c_int]) {
        self.define(name, Values::Int(values.to_vec()));
    }

    pub(crate) fn define_double(&self, name: &CStr, values: &[f64]) {
        self.define(name, Values::Double(values.to_vec()));
    }

    pub(crate) fn define_str(&self, name: &CStr, values: &[&CStr]) {
        self.define(
            name,
            Values::String(values.iter().map(|&s| s.to_owned()).collect()),
        );
    }

    pub(crate) fn define_ptr(&self, name: &CStr, value: *mut c_void) {
        self.define(name, Values::Pointer(vec![value]));
    }

    pub(crate) fn ints(&self, name: &CStr) -> Vec<c_int> {
        self.list::<c_int>(name).unwrap_or_default()
    }

    pub(crate) fn doubles(&self, name: &CStr) -> Vec<f64> {
        self.list::<f64>(name).unwrap_or_default()
    }

    pub(crate) fn strings(&self, name: &CStr) -> Vec<String> {
        self.list::<CString>(name)
            .unwrap_or_default()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect()
    }

    pub(crate) fn string(&self, name: &CStr) -> Option<String> {
        self.strings(name).into_iter().next()
    }

    fn list<T: Element>(&self, name: &CStr) -> Option<Vec<T>> {
        let entries = lock(&self.entries);
        let entry = entries.get(name)?;
        T::list(&entry.value).cloned()
    }

    pub(crate) fn handle(&self) -> PropertySetHandle {
        self as *const Self as *mut c_void
    }

    /// # Safety
    /// `handle` comes from `handle` of a `PropertySet` that outlives `'a`.
    pub(crate) unsafe fn from_handle<'a>(handle: PropertySetHandle) -> Option<&'a PropertySet> {
        if handle.is_null() {
            return None;
        }
        // SAFETY: the handle is the address of a live PropertySet owned by the host.
        Some(unsafe { &*(handle as *const PropertySet) })
    }
}

/// # Safety
/// `set` and `name` are null or valid for the call.
unsafe fn resolve<'a>(
    set: PropertySetHandle,
    name: *const c_char,
) -> Result<(&'a PropertySet, &'a CStr), Status> {
    if set.is_null() {
        return Err(status::ERR_BAD_HANDLE);
    }
    if name.is_null() {
        return Err(status::ERR_VALUE);
    }
    // SAFETY: both arguments are checked non-null and valid for this call.
    let props = unsafe { PropertySet::from_handle(set) };
    let Some(props) = props else {
        return Err(status::ERR_BAD_HANDLE);
    };
    // SAFETY: `name` is a NUL-terminated C string valid for this call.
    let name = unsafe { CStr::from_ptr(name) };
    Ok((props, name))
}

unsafe extern "C" fn set<T: Element>(
    set: PropertySetHandle,
    name: *const c_char,
    index: c_int,
    value: T::Raw,
) -> Status {
    // SAFETY: the plugin passes a live handle and C strings.
    let (props, name, value) = unsafe {
        match (resolve(set, name), T::read(value)) {
            (Ok((props, name)), Some(value)) => (props, name, value),
            (Err(status), _) => return status,
            (_, None) => return status::ERR_VALUE,
        }
    };
    let Ok(index) = usize::try_from(index) else {
        return status::ERR_BAD_INDEX;
    };
    let mut entries = lock(&props.entries);
    let Some(entry) = entries.get_mut(name) else {
        if index > 0 {
            return status::ERR_BAD_INDEX;
        }
        entries.insert(
            name.to_owned(),
            Entry {
                value: T::wrap(vec![value]),
                default: None,
            },
        );
        return status::OK;
    };
    if entry.value.len() == 0 {
        entry.value = T::wrap(Vec::new());
    }
    let Some(list) = T::list_mut(&mut entry.value) else {
        return status::ERR_VALUE;
    };
    match index.cmp(&list.len()) {
        std::cmp::Ordering::Less => list[index] = value,
        std::cmp::Ordering::Equal => list.push(value),
        std::cmp::Ordering::Greater => return status::ERR_BAD_INDEX,
    }
    status::OK
}

unsafe extern "C" fn set_n<T: Element>(
    set: PropertySetHandle,
    name: *const c_char,
    count: c_int,
    values: *const T::Raw,
) -> Status {
    // SAFETY: the plugin passes a live handle and C strings.
    let (props, name) = match unsafe { resolve(set, name) } {
        Ok(found) => found,
        Err(status) => return status,
    };
    let Ok(count) = usize::try_from(count) else {
        return status::ERR_BAD_INDEX;
    };
    if count > 0 && values.is_null() {
        return status::ERR_VALUE;
    }
    let mut list = Vec::with_capacity(count);
    for i in 0..count {
        // SAFETY: `values` holds `count` elements, each valid for this call.
        let Some(value) = (unsafe { T::read(*values.add(i)) }) else {
            return status::ERR_VALUE;
        };
        list.push(value);
    }
    let mut entries = lock(&props.entries);
    let Some(entry) = entries.get_mut(name) else {
        entries.insert(
            name.to_owned(),
            Entry {
                value: T::wrap(list),
                default: None,
            },
        );
        return status::OK;
    };
    if entry.value.len() != 0 && T::list(&entry.value).is_none() {
        return status::ERR_VALUE;
    }
    entry.value = T::wrap(list);
    status::OK
}

unsafe extern "C" fn get<T: Element>(
    set: PropertySetHandle,
    name: *const c_char,
    index: c_int,
    out: *mut T::Raw,
) -> Status {
    // SAFETY: the plugin passes a live handle, a C string and one writable slot.
    unsafe { read::<T>(set, name, index, 1, out) }
}

unsafe extern "C" fn get_n<T: Element>(
    set: PropertySetHandle,
    name: *const c_char,
    count: c_int,
    out: *mut T::Raw,
) -> Status {
    // SAFETY: the plugin passes a live handle, a C string and `count` writable slots.
    unsafe { read::<T>(set, name, 0, count, out) }
}

/// # Safety
/// `set` and `name` are null or valid, and `out` is null or holds `count` writable slots.
unsafe fn read<T: Element>(
    set: PropertySetHandle,
    name: *const c_char,
    start: c_int,
    count: c_int,
    out: *mut T::Raw,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the caller passes a live handle and a C string.
    let (props, name) = match unsafe { resolve(set, name) } {
        Ok(found) => found,
        Err(status) => return status,
    };
    let (Ok(start), Ok(count)) = (usize::try_from(start), usize::try_from(count)) else {
        return status::ERR_BAD_INDEX;
    };
    let entries = lock(&props.entries);
    let Some(entry) = entries.get(name) else {
        return status::ERR_UNKNOWN;
    };
    let Some(list) = T::list(&entry.value) else {
        return status::ERR_VALUE;
    };
    let Some(values) = list.get(start..).and_then(|rest| rest.get(..count)) else {
        return status::ERR_BAD_INDEX;
    };
    for (i, value) in values.iter().enumerate() {
        // SAFETY: `out` holds `count` writable slots.
        unsafe { *out.add(i) = value.raw() };
    }
    status::OK
}

unsafe extern "C" fn reset(set: PropertySetHandle, name: *const c_char) -> Status {
    // SAFETY: the plugin passes a live handle and a C string.
    let (props, name) = match unsafe { resolve(set, name) } {
        Ok(found) => found,
        Err(status) => return status,
    };
    let mut entries = lock(&props.entries);
    let Some(entry) = entries.get_mut(name) else {
        return status::ERR_UNKNOWN;
    };
    match entry.default.clone() {
        Some(default) => {
            entry.value = default;
            status::OK
        }
        None => {
            entries.remove(name);
            status::OK
        }
    }
}

unsafe extern "C" fn dimension(
    set: PropertySetHandle,
    name: *const c_char,
    out: *mut c_int,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the plugin passes a live handle and a C string.
    let (props, name) = match unsafe { resolve(set, name) } {
        Ok(found) => found,
        Err(status) => return status,
    };
    let entries = lock(&props.entries);
    let Some(entry) = entries.get(name) else {
        return status::ERR_UNKNOWN;
    };
    let len = entry.value.len();
    let Ok(len) = c_int::try_from(len) else {
        return status::ERR_VALUE;
    };
    // SAFETY: `out` is writable for the call.
    unsafe { *out = len };
    status::OK
}

pub(crate) static PROPERTY_SUITE: PropertySuiteV1 = PropertySuiteV1 {
    prop_set_pointer: set::<*mut c_void>,
    prop_set_string: set::<CString>,
    prop_set_double: set::<f64>,
    prop_set_int: set::<c_int>,
    prop_set_pointer_n: set_n::<*mut c_void>,
    prop_set_string_n: set_n::<CString>,
    prop_set_double_n: set_n::<f64>,
    prop_set_int_n: set_n::<c_int>,
    prop_get_pointer: get::<*mut c_void>,
    prop_get_string: get::<CString>,
    prop_get_double: get::<f64>,
    prop_get_int: get::<c_int>,
    prop_get_pointer_n: get_n::<*mut c_void>,
    prop_get_string_n: get_n::<CString>,
    prop_get_double_n: get_n::<f64>,
    prop_get_int_n: get_n::<c_int>,
    prop_reset: reset,
    prop_get_dimension: dimension,
};

#[cfg(test)]
#[path = "tests/props.rs"]
mod tests;
