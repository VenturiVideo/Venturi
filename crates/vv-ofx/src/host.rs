use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::OnceLock;

use crate::effect::IMAGE_EFFECT_SUITE;
use crate::param_suite::PARAMETER_SUITE;
use crate::props::{PROPERTY_SUITE, PropertySet};
use crate::support::{MEMORY_SUITE, MESSAGE_SUITE_V1, MESSAGE_SUITE_V2, MULTI_THREAD_SUITE};
use crate::sys::{OfxHost, PropertySetHandle};

static HOST: OnceLock<Shared> = OnceLock::new();

struct Shared(OfxHost);

// SAFETY: the host is built once and never mutated afterwards.
unsafe impl Send for Shared {}

// SAFETY: the host is read-only after init, so sharing it across threads is sound.
unsafe impl Sync for Shared {}

pub(crate) fn host() -> *mut OfxHost {
    let shared = HOST.get_or_init(init);
    std::ptr::from_ref(&shared.0).cast_mut()
}

fn suite<T>(suite: &'static T) -> *const c_void {
    suite as *const T as *const c_void
}

fn init() -> Shared {
    // Leaked so the handle stays valid for the whole process; the host outlives no caller.
    let props: &'static PropertySet = Box::leak(Box::new(PropertySet::new()));
    props.define_str(c"OfxPropType", &[c"OfxTypeImageEffectHost"]);
    props.define_str(c"OfxPropName", &[c"org.venturi.Venturi"]);
    props.define_str(c"OfxPropLabel", &[c"Venturi"]);
    props.define_int(
        c"OfxPropVersion",
        &[
            env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
            env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
            env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0),
        ],
    );
    props.define_str(
        c"OfxPropVersionLabel",
        &[CString::new(env!("CARGO_PKG_VERSION"))
            .unwrap_or_default()
            .as_c_str()],
    );
    props.define_int(c"OfxPropAPIVersion", &[1, 5]);
    props.define_int(c"OfxImageEffectHostPropIsBackground", &[0]);
    props.define_int(c"OfxImageEffectPropSupportsOverlays", &[0]);
    props.define_int(c"OfxImageEffectPropSupportsMultiResolution", &[0]);
    props.define_int(c"OfxImageEffectPropSupportsTiles", &[0]);
    props.define_int(c"OfxImageEffectPropTemporalClipAccess", &[0]);
    props.define_str(
        c"OfxImageEffectPropSupportedComponents",
        &[c"OfxImageComponentRGBA"],
    );
    props.define_str(
        c"OfxImageEffectPropSupportedContexts",
        &[
            c"OfxImageEffectContextFilter",
            c"OfxImageEffectContextGeneral",
        ],
    );
    props.define_str(
        c"OfxImageEffectPropSupportedPixelDepths",
        &[c"OfxBitDepthFloat", c"OfxBitDepthByte"],
    );
    props.define_int(c"OfxImageEffectPropMultipleClipDepths", &[0]);
    props.define_int(c"OfxImageEffectPropSupportsMultipleClipPARs", &[0]);
    props.define_int(c"OfxImageEffectPropSetableFrameRate", &[0]);
    props.define_int(c"OfxImageEffectPropSetableFielding", &[0]);
    props.define_int(c"OfxImageEffectInstancePropSequentialRender", &[0]);
    props.define_str(
        c"OfxImageEffectHostPropNativeOrigin",
        &[c"kOfxImageEffectHostPropNativeOriginBottomLeft"],
    );
    props.define_int(c"OfxParamHostPropSupportsCustomAnimation", &[0]);
    props.define_int(c"OfxParamHostPropSupportsStringAnimation", &[0]);
    props.define_int(c"OfxParamHostPropSupportsBooleanAnimation", &[0]);
    props.define_int(c"OfxParamHostPropSupportsChoiceAnimation", &[0]);
    props.define_int(c"OfxParamHostPropSupportsStrChoiceAnimation", &[0]);
    props.define_int(c"OfxParamHostPropSupportsCustomInteract", &[0]);
    props.define_int(c"OfxParamHostPropSupportsStrChoice", &[1]);
    props.define_int(c"OfxParamHostPropMaxParameters", &[-1]);
    props.define_int(c"OfxParamHostPropMaxPages", &[0]);
    props.define_int(c"OfxParamHostPropPageRowColumnCount", &[0, 0]);
    props.define_ptr(c"OfxPropHostOSHandle", std::ptr::null_mut());

    Shared(OfxHost {
        host: props.handle(),
        fetch_suite,
    })
}

unsafe extern "C" fn fetch_suite(
    _host: PropertySetHandle,
    name: *const c_char,
    version: c_int,
) -> *const c_void {
    if name.is_null() {
        return std::ptr::null();
    }
    // SAFETY: name is a NUL-terminated C string owned by the caller.
    let name = unsafe { CStr::from_ptr(name) };
    match (name.to_bytes(), version) {
        (b"OfxPropertySuite", 1) => suite(&PROPERTY_SUITE),
        (b"OfxParameterSuite", 1) => suite(&PARAMETER_SUITE),
        (b"OfxImageEffectSuite", 1) => suite(&IMAGE_EFFECT_SUITE),
        (b"OfxMemorySuite", 1) => suite(&MEMORY_SUITE),
        (b"OfxMultiThreadSuite", 1) => suite(&MULTI_THREAD_SUITE),
        (b"OfxMessageSuite", 1) => suite(&MESSAGE_SUITE_V1),
        (b"OfxMessageSuite", 2) => suite(&MESSAGE_SUITE_V2),
        _ => std::ptr::null(),
    }
}
