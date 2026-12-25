use super::*;
use crate::param_suite::PARAMETER_SUITE;
use std::ffi::c_char;

/// A parameter as a plugin defines it, and its properties to fill in.
fn define<'a>(set: &'a ParamSet, kind: &CStr, name: &CStr) -> &'a PropertySet {
    let mut props = std::ptr::null_mut();
    // SAFETY: the set is alive, the strings are C strings and `props` is writable.
    unsafe {
        let status =
            (PARAMETER_SUITE.param_define)(set.handle(), kind.as_ptr(), name.as_ptr(), &mut props);
        assert_eq!(status, status::OK);
        PropertySet::from_handle(props).unwrap()
    }
}

#[test]
fn an_instance_starts_from_the_defaults() {
    let set = ParamSet::new();
    define(&set, c"OfxParamTypeDouble", c"gain").define_double(c"OfxParamPropDefault", &[1.5]);
    define(&set, c"OfxParamTypeString", c"note").define_str(c"OfxParamPropDefault", &[c"hello"]);
    define(&set, c"OfxParamTypePushButton", c"button");
    let instance = set.instantiate((1920.0, 1080.0));
    assert_eq!(instance.get("gain"), Some(ParamValue::Doubles(vec![1.5])));
    assert_eq!(instance.get("note"), Some(ParamValue::Text("hello".into())));
    assert_eq!(instance.get("button"), None);
}

#[test]
fn a_normalised_default_becomes_pixels() {
    let set = ParamSet::new();
    let normalised = |kind, name, default: &[f64]| {
        let props = define(&set, kind, name);
        props.define_str(
            c"OfxParamPropDefaultCoordinateSystem",
            &[c"OfxParamCoordinatesNormalised"],
        );
        props.define_double(c"OfxParamPropDefault", default);
        props
    };
    normalised(c"OfxParamTypeDouble2D", c"center", &[0.5, 0.25]);
    normalised(c"OfxParamTypeDouble", c"height", &[0.5])
        .define_str(c"OfxParamPropDoubleType", &[c"OfxParamDoubleTypeY"]);
    let instance = set.instantiate((1920.0, 1080.0));
    assert_eq!(
        instance.get("center"),
        Some(ParamValue::Doubles(vec![960.0, 270.0]))
    );
    assert_eq!(
        instance.get("height"),
        Some(ParamValue::Doubles(vec![540.0]))
    );
}

#[test]
fn a_default_with_too_many_components_is_cut() {
    let set = ParamSet::new();
    define(&set, c"OfxParamTypeDouble2D", c"corner")
        .define_double(c"OfxParamPropDefault", &[1.0, 2.0, 3.0, 4.0]);
    assert_eq!(
        set.instantiate((1.0, 1.0)).get("corner"),
        Some(ParamValue::Doubles(vec![1.0, 2.0]))
    );
}

#[test]
fn a_plugin_reads_and_writes_values_through_variadic_calls() {
    let set = ParamSet::new();
    define(&set, c"OfxParamTypeInteger2D", c"size");
    define(&set, c"OfxParamTypeDouble", c"gain");
    define(&set, c"OfxParamTypeString", c"note");
    let instance = set.instantiate((1.0, 1.0));
    let handle = |name: &CStr| instance.find(name).unwrap().handle();
    let (mut x, mut y, mut gain, mut note) = (0, 0, 0.0, std::ptr::null::<c_char>());
    // SAFETY: each call passes the arguments that the type of its parameter asks for.
    unsafe {
        let (set, get) = (
            PARAMETER_SUITE.param_set_value,
            PARAMETER_SUITE.param_get_value,
        );
        assert_eq!(set(handle(c"size"), 3 as c_int, 4 as c_int), status::OK);
        assert_eq!(set(handle(c"gain"), 2.5f64), status::OK);
        assert_eq!(set(handle(c"note"), c"text".as_ptr()), status::OK);
        assert_eq!(get(handle(c"size"), &raw mut x, &raw mut y), status::OK);
        assert_eq!(get(handle(c"gain"), &raw mut gain), status::OK);
        assert_eq!(get(handle(c"note"), &raw mut note), status::OK);
        assert_eq!((x, y, gain), (3, 4, 2.5));
        assert_eq!(CStr::from_ptr(note), c"text");
    }
}

#[test]
fn a_value_is_kept_inside_its_range() {
    let set = ParamSet::new();
    let gain = define(&set, c"OfxParamTypeDouble", c"gain");
    gain.define_double(c"OfxParamPropMin", &[0.0]);
    gain.define_double(c"OfxParamPropMax", &[4.0]);
    define(&set, c"OfxParamTypeChoice", c"mode")
        .define_str(c"OfxParamPropChoiceOption", &[c"Color", c"Alpha"]);
    let instance = set.instantiate((1.0, 1.0));
    for (value, kept) in [(9.0, 4.0), (-1.0, 0.0), (2.0, 2.0)] {
        instance
            .named("gain")
            .unwrap()
            .set(ParamValue::Doubles(vec![value]))
            .unwrap();
        assert_eq!(instance.get("gain"), Some(ParamValue::Doubles(vec![kept])));
    }
    instance
        .named("mode")
        .unwrap()
        .set(ParamValue::Ints(vec![7]))
        .unwrap();
    assert_eq!(instance.get("mode"), Some(ParamValue::Ints(vec![1])));
}

#[test]
fn a_wrong_type_size_or_name_is_refused() {
    let set = ParamSet::new();
    define(&set, c"OfxParamTypeDouble", c"gain");
    let instance = set.instantiate((1.0, 1.0));
    for value in [ParamValue::Ints(vec![1]), ParamValue::Doubles(vec![1.0; 2])] {
        assert_eq!(
            instance.named("gain").unwrap().set(value),
            Err(OfxError::WrongParamType("gain".into()))
        );
    }
    assert_eq!(
        instance.named("other").map(|_| ()),
        Err(OfxError::UnknownParam("other".into()))
    );
}

#[test]
fn a_name_is_defined_once() {
    let set = ParamSet::new();
    define(&set, c"OfxParamTypeDouble", c"gain");
    assert_eq!(
        set.define(c"OfxParamTypeInteger", c"gain").err(),
        Some(status::ERR_EXISTS)
    );
}

#[test]
fn a_copy_goes_from_the_second_param_to_the_first() {
    let set = ParamSet::new();
    for (name, default) in [(c"to", 1.0), (c"from", 2.0)] {
        define(&set, c"OfxParamTypeDouble", name).define_double(c"OfxParamPropDefault", &[default]);
    }
    let instance = set.instantiate((1.0, 1.0));
    let handle = |name: &CStr| instance.find(name).unwrap().handle();
    // SAFETY: both params are alive, and there is no range to copy.
    let copied = unsafe {
        (PARAMETER_SUITE.param_copy)(handle(c"to"), handle(c"from"), 0.0, std::ptr::null())
    };
    assert_eq!(copied, status::OK);
    for name in ["to", "from"] {
        assert_eq!(instance.get(name), Some(ParamValue::Doubles(vec![2.0])));
    }
}

#[test]
fn a_string_choice_starts_from_its_first_option_when_it_has_no_default() {
    let set = ParamSet::new();
    for name in [c"free", c"chosen"] {
        define(&set, c"OfxParamTypeStrChoice", name)
            .define_str(c"OfxParamPropChoiceEnum", &[c"color", c"alpha"]);
    }
    let chosen = set.find(c"chosen").unwrap();
    chosen.props.define_str(c"OfxParamPropDefault", &[c"alpha"]);
    let instance = set.instantiate((1.0, 1.0));
    let info = set.describe();
    for (param, start) in info.iter().zip(["color", "alpha"]) {
        let start = Some(ParamValue::Text(start.into()));
        assert_eq!(param.default, start);
        assert_eq!(instance.get(&param.name), start);
    }
}
