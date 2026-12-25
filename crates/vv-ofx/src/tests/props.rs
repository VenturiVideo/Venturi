use super::*;

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap()
}

fn set_string(set: &PropertySet, name: &str, value: &str) -> Status {
    set_string_at(set, name, 0, value)
}

fn set_string_at(set: &PropertySet, name: &str, index: c_int, value: &str) -> Status {
    let name = cstr(name);
    let value = cstr(value);
    // SAFETY: the handle and both C strings are valid for the call.
    unsafe { (PROPERTY_SUITE.prop_set_string)(set.handle(), name.as_ptr(), index, value.as_ptr()) }
}

fn get_string(set: &PropertySet, name: &str, index: c_int) -> (Status, *const c_char) {
    let name = cstr(name);
    let mut out: *const c_char = std::ptr::null();
    // SAFETY: the handle and name are valid for the call and `out` is writable.
    let status =
        unsafe { (PROPERTY_SUITE.prop_get_string)(set.handle(), name.as_ptr(), index, &mut out) };
    (status, out)
}

fn get_int(set: &PropertySet, name: &str, index: c_int) -> Status {
    let name = cstr(name);
    let mut out: c_int = 0;
    // SAFETY: the handle and name are valid for the call and `out` is writable.
    unsafe { (PROPERTY_SUITE.prop_get_int)(set.handle(), name.as_ptr(), index, &mut out) }
}

fn set_ints(set: &PropertySet, name: &str, values: &[c_int]) -> Status {
    let name = cstr(name);
    // SAFETY: the handle and name are valid for the call and `values` holds `values.len()` ints.
    unsafe {
        (PROPERTY_SUITE.prop_set_int_n)(
            set.handle(),
            name.as_ptr(),
            values.len() as c_int,
            values.as_ptr(),
        )
    }
}

fn get_ints(set: &PropertySet, name: &str, count: c_int) -> (Status, Vec<c_int>) {
    let name = cstr(name);
    let mut out = vec![0; count.max(0) as usize];
    // SAFETY: the handle and name are valid for the call and `out` holds `count` writable ints.
    let status = unsafe {
        (PROPERTY_SUITE.prop_get_int_n)(set.handle(), name.as_ptr(), count, out.as_mut_ptr())
    };
    (status, out)
}

fn dimension(set: &PropertySet, name: &str) -> (Status, c_int) {
    let name = cstr(name);
    let mut out: c_int = 0;
    // SAFETY: the handle and name are valid for the call and `out` is writable.
    let status =
        unsafe { (PROPERTY_SUITE.prop_get_dimension)(set.handle(), name.as_ptr(), &mut out) };
    (status, out)
}

fn reset(set: &PropertySet, name: &str) -> Status {
    let name = cstr(name);
    // SAFETY: the handle and name are valid for the call.
    unsafe { (PROPERTY_SUITE.prop_reset)(set.handle(), name.as_ptr()) }
}

#[test]
fn a_string_pointer_stays_valid_after_another_property_is_set() {
    let set = PropertySet::new();
    assert_eq!(set_string(&set, "title", "first"), status::OK);
    let (status, ptr) = get_string(&set, "title", 0);
    assert_eq!(status, status::OK);
    // Setting more properties rehashes the map, but a CString's buffer never moves.
    for i in 0..64 {
        set_string(&set, &format!("k{i}"), "x");
    }
    assert_eq!(unsafe { CStr::from_ptr(ptr) }.to_string_lossy(), "first");
    assert_eq!(set.string(&cstr("title")).as_deref(), Some("first"));
}

#[test]
fn reset_restores_the_default_and_removes_plugin_properties() {
    let set = PropertySet::new();
    set.define_str(&cstr("mode"), &[c"auto"]);
    assert_eq!(set_string(&set, "mode", "manual"), status::OK);
    assert_eq!(reset(&set, "mode"), status::OK);
    assert_eq!(set.string(&cstr("mode")).as_deref(), Some("auto"));

    assert_eq!(set_string(&set, "extra", "tmp"), status::OK);
    assert_eq!(reset(&set, "extra"), status::OK);
    assert_eq!(get_string(&set, "extra", 0).0, status::ERR_UNKNOWN);
}

#[test]
fn a_bad_index_is_rejected() {
    let set = PropertySet::new();
    assert_eq!(set_string(&set, "a", "one"), status::OK);
    assert_eq!(get_string(&set, "a", 1).0, status::ERR_BAD_INDEX);
    assert_eq!(set_string_at(&set, "a", 2, "two"), status::ERR_BAD_INDEX);
    assert_eq!(set_string_at(&set, "a", -1, "two"), status::ERR_BAD_INDEX);
    assert_eq!(set.string(&cstr("a")).as_deref(), Some("one"));
}

#[test]
fn a_wrong_type_is_rejected() {
    let set = PropertySet::new();
    set.define_int(&cstr("count"), &[1]);
    assert_eq!(get_int(&set, "count", 0), status::OK);
    assert_eq!(get_string(&set, "count", 0).0, status::ERR_VALUE);
    assert_eq!(set_string(&set, "count", "one"), status::ERR_VALUE);
}

#[test]
fn a_missing_property_is_unknown() {
    let set = PropertySet::new();
    assert_eq!(get_string(&set, "nope", 0).0, status::ERR_UNKNOWN);
    assert_eq!(get_int(&set, "nope", 0), status::ERR_UNKNOWN);
    assert_eq!(reset(&set, "nope"), status::ERR_UNKNOWN);
    assert_eq!(dimension(&set, "nope").0, status::ERR_UNKNOWN);
}

#[test]
fn a_null_handle_or_name_is_refused() {
    let set = PropertySet::new();
    let get = |handle: PropertySetHandle, name: *const c_char| {
        let mut out = 0;
        // SAFETY: the suite checks for null and `out` is writable.
        unsafe { (PROPERTY_SUITE.prop_get_int)(handle, name, 0, &mut out) }
    };
    assert_eq!(
        get(std::ptr::null_mut(), c"a".as_ptr()),
        status::ERR_BAD_HANDLE
    );
    assert_eq!(get(set.handle(), std::ptr::null()), status::ERR_VALUE);
}

#[test]
fn n_calls_replace_the_whole_list_and_dimension_reports_it() {
    let set = PropertySet::new();
    assert_eq!(set_ints(&set, "xs", &[1, 2, 3]), status::OK);
    assert_eq!(dimension(&set, "xs"), (status::OK, 3));
    assert_eq!(get_ints(&set, "xs", 3), (status::OK, vec![1, 2, 3]));

    assert_eq!(set_ints(&set, "xs", &[7]), status::OK);
    assert_eq!(dimension(&set, "xs"), (status::OK, 1));
    assert_eq!(get_ints(&set, "xs", 2).0, status::ERR_BAD_INDEX);
    assert_eq!(set.ints(&cstr("xs")), vec![7]);
}
