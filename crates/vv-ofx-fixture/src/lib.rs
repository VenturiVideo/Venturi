//! OpenFX plugins for the tests of `vv-ofx`.

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

// The host's declarations, of which a plugin needs only a part.
#[allow(dead_code)]
#[path = "../../vv-ofx/src/sys.rs"]
mod sys;

use sys::*;

type Action = unsafe extern "C" fn(
    *const c_char,
    *const c_void,
    PropertySetHandle,
    PropertySetHandle,
) -> Status;

const FILTER: &CStr = c"OfxImageEffectContextFilter";
const GENERAL: &CStr = c"OfxImageEffectContextGeneral";
const FLOAT: &CStr = c"OfxBitDepthFloat";
const BYTE: &CStr = c"OfxBitDepthByte";

static HOST: AtomicPtr<OfxHost> = AtomicPtr::new(std::ptr::null_mut());

struct Shared(OfxPlugin);
// SAFETY: the plugin structs are never written.
unsafe impl Sync for Shared {}

const fn plugin(id: &'static CStr, main_entry: Action) -> Shared {
    Shared(OfxPlugin {
        plugin_api: c"OfxImageEffectPluginAPI".as_ptr(),
        api_version: 1,
        plugin_identifier: id.as_ptr(),
        plugin_version_major: 1,
        plugin_version_minor: 2,
        set_host,
        main_entry,
    })
}

static PLUGINS: [Shared; 4] = [
    plugin(c"org.venturi.fixture.gain", gain),
    plugin(c"org.venturi.fixture.gradient", gradient),
    plugin(c"org.venturi.fixture.failing", failing),
    plugin(c"org.venturi.fixture.transition", transition),
];

#[unsafe(no_mangle)]
pub extern "C" fn OfxGetNumberOfPlugins() -> c_int {
    PLUGINS.len() as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn OfxGetPlugin(index: c_int) -> *const c_void {
    if index < 0 || index as usize >= PLUGINS.len() {
        return std::ptr::null();
    }
    // SAFETY: the index is in range and the static outlives the caller.
    unsafe { std::ptr::from_ref(&PLUGINS.get_unchecked(index as usize).0).cast() }
}

unsafe extern "C" fn set_host(host: *mut OfxHost) {
    HOST.store(host, Ordering::Release);
}

fn suite<T>(name: &CStr) -> &'static T {
    // SAFETY: the host calls setHost before any action, its suites are static, and T is the struct of `name`.
    unsafe {
        let host = &*HOST.load(Ordering::Acquire);
        &*(host.fetch_suite)(host.host, name.as_ptr(), 1).cast::<T>()
    }
}

fn props() -> &'static PropertySuiteV1 {
    suite(c"OfxPropertySuite")
}
fn effects() -> &'static ImageEffectSuiteV1 {
    suite(c"OfxImageEffectSuite")
}
fn params() -> &'static ParameterSuiteV1 {
    suite(c"OfxParameterSuite")
}

// SAFETY for the helpers below: handles come from the host during the action that uses them.
unsafe fn set_str(set: PropertySetHandle, name: &CStr, values: &[&CStr]) {
    // SAFETY: `set` is a live property set and each value is a valid C string.
    unsafe {
        for (i, value) in values.iter().enumerate() {
            (props().prop_set_string)(set, name.as_ptr(), i as c_int, value.as_ptr());
        }
    }
}

unsafe fn set_double(set: PropertySetHandle, name: &CStr, values: &[f64]) {
    // SAFETY: `set` is a live property set and the doubles are valid.
    unsafe {
        for (i, value) in values.iter().enumerate() {
            (props().prop_set_double)(set, name.as_ptr(), i as c_int, *value);
        }
    }
}

unsafe fn set_int(set: PropertySetHandle, name: &CStr, value: c_int) {
    // SAFETY: `set` is a live property set.
    unsafe {
        (props().prop_set_int)(set, name.as_ptr(), 0, value);
    }
}

unsafe fn ints<const N: usize>(set: PropertySetHandle, name: &CStr) -> [c_int; N] {
    let mut out = [0; N];
    // SAFETY: `set` is a live property set and `out` has room for N ints.
    unsafe {
        (props().prop_get_int_n)(set, name.as_ptr(), N as c_int, out.as_mut_ptr());
    }
    out
}

/// The properties every plugin declares while it is described.
unsafe fn describe(
    effect: ImageEffectHandle,
    label: &CStr,
    contexts: &[&CStr],
    depths: &[&CStr],
) -> Status {
    let mut set = std::ptr::null_mut();
    // SAFETY: `effect` is a live image-effect handle and `set` will receive a valid pointer.
    let status = unsafe { (effects().get_property_set)(effect, &mut set) };
    if status != status::OK {
        return status;
    }
    // SAFETY: `set` was just returned by the host and is live.
    unsafe {
        set_str(set, c"OfxPropLabel", &[label]);
        set_str(set, c"OfxImageEffectPluginPropGrouping", &[c"Venturi/Test"]);
        set_str(set, c"OfxImageEffectPropSupportedContexts", contexts);
        set_str(set, c"OfxImageEffectPropSupportedPixelDepths", depths);
    }
    status::OK
}

unsafe fn define_clips(effect: ImageEffectHandle) -> Status {
    for name in [c"Source", c"Output"] {
        let mut set = std::ptr::null_mut();
        // SAFETY: `effect` is a live image-effect handle and `set` will receive a valid pointer.
        let status = unsafe { (effects().clip_define)(effect, name.as_ptr(), &mut set) };
        if status != status::OK {
            return status;
        }
        // SAFETY: `set` was just returned by the host and is live.
        unsafe {
            set_str(
                set,
                c"OfxImageEffectPropSupportedComponents",
                &[c"OfxImageComponentRGBA"],
            );
        }
    }
    status::OK
}

/// An image of a clip, released when dropped.
struct Image {
    set: PropertySetHandle,
    data: *mut u8,
    bounds: [c_int; 4],
    row_bytes: c_int,
}

// SAFETY: the threads of one render write different rows.
unsafe impl Sync for Image {}

impl Image {
    unsafe fn get(effect: ImageEffectHandle, clip: &CStr, time: f64) -> Option<Image> {
        let mut handle = std::ptr::null_mut();
        let mut image_props = std::ptr::null_mut();
        // SAFETY: `effect` is a live handle and the output pointers are valid.
        if unsafe {
            (effects().clip_get_handle)(effect, clip.as_ptr(), &mut handle, &mut image_props)
        } != status::OK
        {
            return None;
        }
        let mut image = std::ptr::null_mut();
        // SAFETY: `handle` was just returned by the host and is live.
        if unsafe { (effects().clip_get_image)(handle, time, std::ptr::null(), &mut image) }
            != status::OK
        {
            return None;
        }
        let mut data = std::ptr::null_mut();
        // SAFETY: `image` was just returned by the host and is live.
        unsafe {
            (props().prop_get_pointer)(image, c"OfxImagePropData".as_ptr(), 0, &mut data);
        }
        let bounds = unsafe { ints::<4>(image, c"OfxImagePropBounds") };
        let mut row_bytes = 0;
        // SAFETY: `image` is live and the out-pointer is valid.
        unsafe {
            (props().prop_get_int)(image, c"OfxImagePropRowBytes".as_ptr(), 0, &mut row_bytes);
        }
        Some(Image {
            set: image,
            data: data.cast::<u8>(),
            bounds,
            row_bytes,
        })
    }

    /// `None` outside the image. T is one pixel.
    fn pixel<T>(&self, x: c_int, y: c_int) -> Option<*mut T> {
        let [x1, y1, x2, y2] = self.bounds;
        if !(x1..x2).contains(&x) || !(y1..y2).contains(&y) {
            return None;
        }
        let row = (y - y1) as isize * self.row_bytes as isize;
        // SAFETY: the pixel is inside the bounds the host gave for the buffer.
        Some(unsafe { self.data.offset(row).cast::<T>().add((x - x1) as usize) })
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: the set is the one clip_get_image returned and is released exactly once.
        unsafe {
            (effects().clip_release_image)(self.set);
        }
    }
}

unsafe fn time(input: PropertySetHandle) -> f64 {
    let mut t = 0.0;
    // SAFETY: `input` is a live property set from the host.
    unsafe {
        (props().prop_get_double)(input, c"OfxPropTime".as_ptr(), 0, &mut t);
    }
    t
}

unsafe extern "C" fn gain(
    action: *const c_char,
    handle: *const c_void,
    input: PropertySetHandle,
    output: PropertySetHandle,
) -> Status {
    let effect = handle.cast_mut();
    // SAFETY: the host passes a C string and live handles.
    unsafe {
        match CStr::from_ptr(action).to_bytes() {
            b"OfxActionDescribe" => {
                describe(effect, c"Fixture Gain", &[FILTER, GENERAL], &[FLOAT, BYTE])
            }
            b"OfxImageEffectActionDescribeInContext" => {
                gain_params(effect);
                define_clips(effect)
            }
            b"OfxImageEffectActionIsIdentity" if Gain::read(effect).is_neutral() => {
                set_str(output, c"OfxPropName", &[c"Source"]);
                status::OK
            }
            b"OfxImageEffectActionRender" => render_gain(effect, input),
            _ => status::REPLY_DEFAULT,
        }
    }
}

unsafe fn define(set: ParamSetHandle, kind: &CStr, name: &CStr) -> PropertySetHandle {
    let mut out = std::ptr::null_mut();
    // SAFETY: `set` is a live parameter set and the strings are valid.
    unsafe {
        (params().param_define)(set, kind.as_ptr(), name.as_ptr(), &mut out);
    }
    out
}

unsafe fn gain_params(effect: ImageEffectHandle) {
    let mut set = std::ptr::null_mut();
    // SAFETY: `effect` is a live image-effect handle.
    unsafe {
        (effects().get_param_set)(effect, &mut set);
    }

    let gain = unsafe { define(set, c"OfxParamTypeDouble", c"gain") };
    unsafe {
        set_double(gain, c"OfxParamPropDefault", &[1.0]);
        set_double(gain, c"OfxParamPropMin", &[0.0]);
        set_double(gain, c"OfxParamPropMax", &[4.0]);
        set_double(gain, c"OfxParamPropDisplayMin", &[0.0]);
        set_double(gain, c"OfxParamPropDisplayMax", &[2.0]);
        set_str(gain, c"OfxPropLabel", &[c"Gain"]);
        set_str(gain, c"OfxParamPropHint", &[c"Multiplies the color"]);
    }

    let tint = unsafe { define(set, c"OfxParamTypeRGBA", c"tint") };
    unsafe {
        set_double(tint, c"OfxParamPropDefault", &[1.0, 1.0, 1.0, 1.0]);
    }

    let invert = unsafe { define(set, c"OfxParamTypeBoolean", c"invert") };
    unsafe {
        set_int(invert, c"OfxParamPropDefault", 0);
    }

    let mode = unsafe { define(set, c"OfxParamTypeChoice", c"mode") };
    unsafe {
        set_str(mode, c"OfxParamPropChoiceOption", &[c"Color", c"Alpha"]);
        set_int(mode, c"OfxParamPropDefault", 0);
    }

    let note = unsafe { define(set, c"OfxParamTypeString", c"note") };
    unsafe { set_str(note, c"OfxParamPropDefault", &[c"hello"]) };

    let group = unsafe { define(set, c"OfxParamTypeGroup", c"advanced") };
    unsafe { set_str(group, c"OfxPropLabel", &[c"Advanced"]) };

    let offset = unsafe { define(set, c"OfxParamTypeInteger", c"offset_x") };
    unsafe {
        set_int(offset, c"OfxParamPropDefault", 0);
        set_int(offset, c"OfxParamPropMin", -100);
        set_int(offset, c"OfxParamPropMax", 100);
        set_str(offset, c"OfxParamPropParent", &[c"advanced"]);
    }

    let center = unsafe { define(set, c"OfxParamTypeDouble2D", c"center") };
    unsafe {
        set_str(
            center,
            c"OfxParamPropDefaultCoordinateSystem",
            &[c"OfxParamCoordinatesNormalised"],
        );
        set_double(center, c"OfxParamPropDefault", &[0.5, 0.5]);
    }
}

struct Gain {
    gain: f64,
    tint: [f64; 4],
    invert: c_int,
    mode: c_int,
    offset_x: c_int,
}

impl Gain {
    unsafe fn read(effect: ImageEffectHandle) -> Gain {
        let mut set = std::ptr::null_mut();
        // SAFETY: `effect` is a live image-effect handle.
        unsafe {
            (effects().get_param_set)(effect, &mut set);
        }
        unsafe fn handle(set: ParamSetHandle, name: &CStr) -> ParamHandle {
            let mut out = std::ptr::null_mut();
            // SAFETY: `set` is a live parameter set and the output pointer is valid.
            unsafe {
                (params().param_get_handle)(set, name.as_ptr(), &mut out, std::ptr::null_mut());
            }
            out
        }
        let mut gain = 1.0f64;
        let mut tint = [1.0f64; 4];
        let mut invert = 0;
        let mut mode = 0;
        let mut offset_x = 0;
        // SAFETY: the param handles are live and the out-pointers are valid locals.
        unsafe {
            (params().param_get_value)(handle(set, c"gain"), &raw mut gain);
            (params().param_get_value)(
                handle(set, c"tint"),
                &raw mut tint[0],
                &raw mut tint[1],
                &raw mut tint[2],
                &raw mut tint[3],
            );
            (params().param_get_value)(handle(set, c"invert"), &raw mut invert);
            (params().param_get_value)(handle(set, c"mode"), &raw mut mode);
            (params().param_get_value)(handle(set, c"offset_x"), &raw mut offset_x);
        }
        Gain {
            gain,
            tint,
            invert,
            mode,
            offset_x,
        }
    }

    fn is_neutral(&self) -> bool {
        self.gain == 1.0 && self.tint == [1.0; 4] && self.invert == 0 && self.offset_x == 0
    }

    /// `pixel` is RGBA in 0..1.
    fn apply(&self, pixel: [f64; 4]) -> [f64; 4] {
        let [mut r, mut g, mut b, mut a] = pixel;
        if self.mode == 1 {
            a *= self.gain;
        } else {
            r *= self.gain * self.tint[0];
            g *= self.gain * self.tint[1];
            b *= self.gain * self.tint[2];
        }
        if self.invert != 0 {
            r = a - r;
            g = a - g;
            b = a - b;
        }
        [r, g, b, a]
    }
}

struct Job {
    gain: Gain,
    source: Image,
    output: Image,
    window: [c_int; 4],
    float: bool,
}

unsafe fn render_gain(effect: ImageEffectHandle, input: PropertySetHandle) -> Status {
    let time = unsafe { time(input) };
    let (Some(source), Some(output)) = (
        // SAFETY: `effect` is a live handle and `time` is a valid frame.
        unsafe { Image::get(effect, c"Source", time) },
        // SAFETY: `effect` is a live handle and `time` is a valid frame.
        unsafe { Image::get(effect, c"Output", time) },
    ) else {
        return status::FAILED;
    };
    let window = unsafe { ints::<4>(input, c"OfxImageEffectPropRenderWindow") };
    let mut depth = std::ptr::null();
    // SAFETY: `output.set` is a live property set and the out-pointer is valid.
    unsafe {
        (props().prop_get_string)(
            output.set,
            c"OfxImageEffectPropPixelDepth".as_ptr(),
            0,
            &mut depth,
        );
    }
    let float = !depth.is_null() && {
        // SAFETY: the host returned a valid C string pointer.
        unsafe { CStr::from_ptr(depth).to_str().unwrap_or_default() == "OfxBitDepthFloat" }
    };
    // SAFETY: `effect` is a live image-effect handle and its param set is accessible.
    let gain = unsafe { Gain::read(effect) };
    let job = Job {
        gain,
        source,
        output,
        window,
        float,
    };
    // SAFETY: the Job is a local that outlives the call, and the host runs the threads before returning.
    unsafe {
        (suite::<MultiThreadSuiteV1>(c"OfxMultiThreadSuite").multi_thread)(
            gain_rows,
            4,
            std::ptr::from_ref(&job).cast_mut().cast(),
        )
    }
}

unsafe extern "C" fn gain_rows(index: c_uint, count: c_uint, job: *mut c_void) {
    // SAFETY: `render_gain` passes its Job, which outlives the threads.
    let job = unsafe { &*job.cast::<Job>() };
    let rows = (job.window[1]..job.window[3])
        .skip(index as usize)
        .step_by(count as usize);
    if job.float {
        gain_pixels(job, rows, |v: f32| v.into(), |v| v as f32);
    } else {
        gain_pixels(
            job,
            rows,
            |v: u8| f64::from(v) / 255.0,
            |v| (v * 255.0).round() as u8,
        );
    }
}

/// `T` is one component of a pixel.
fn gain_pixels<T: Copy>(
    job: &Job,
    rows: impl Iterator<Item = c_int>,
    load: impl Fn(T) -> f64,
    store: impl Fn(f64) -> T,
) {
    for y in rows {
        for x in job.window[0]..job.window[2] {
            let Some(out) = job.output.pixel::<[T; 4]>(x, y) else {
                continue;
            };
            let source = job.source.pixel::<[T; 4]>(x + job.gain.offset_x, y);
            // SAFETY: both pixels are inside their images and no other thread has this row.
            unsafe {
                let color = source.map_or([0.0; 4], |pixel| job.gain.apply((*pixel).map(&load)));
                *out = color.map(&store);
            }
        }
    }
}

/// Fills the output with the color of each position; T is one pixel.
unsafe fn paint<T>(
    effect: ImageEffectHandle,
    input: PropertySetHandle,
    color: impl Fn(c_int, c_int) -> T,
) -> Status {
    // SAFETY: the host passes live handles to the render action.
    let Some(output) = (unsafe { Image::get(effect, c"Output", time(input)) }) else {
        return status::FAILED;
    };
    let [x1, y1, x2, y2] = output.bounds;
    for y in y1..y2 {
        for x in x1..x2 {
            if let Some(pixel) = output.pixel::<T>(x, y) {
                // SAFETY: the pixel is inside the image and only this thread writes it.
                unsafe { *pixel = color(x, y) };
            }
        }
    }
    status::OK
}

/// Red is x and green is y, which grows upwards.
unsafe extern "C" fn gradient(
    action: *const c_char,
    handle: *const c_void,
    input: PropertySetHandle,
    _output: PropertySetHandle,
) -> Status {
    let effect = handle.cast_mut();
    // SAFETY: the host passes a C string and live handles.
    unsafe {
        match CStr::from_ptr(action).to_bytes() {
            b"OfxActionDescribe" => describe(effect, c"Fixture Gradient", &[FILTER], &[BYTE]),
            b"OfxImageEffectActionDescribeInContext" => define_clips(effect),
            b"OfxImageEffectActionRender" => {
                paint(effect, input, |x, y| [x as u8, y as u8, 0, 255])
            }
            _ => status::REPLY_DEFAULT,
        }
    }
}

/// Spoils the output, then reports a failure.
unsafe extern "C" fn failing(
    action: *const c_char,
    handle: *const c_void,
    input: PropertySetHandle,
    _output: PropertySetHandle,
) -> Status {
    let effect = handle.cast_mut();
    // SAFETY: the host passes a C string and live handles.
    unsafe {
        match CStr::from_ptr(action).to_bytes() {
            b"OfxActionDescribe" => describe(effect, c"Fixture Failing", &[FILTER], &[FLOAT]),
            b"OfxImageEffectActionDescribeInContext" => define_clips(effect),
            b"OfxImageEffectActionRender" => {
                paint(effect, input, |_, _| [9.0f32; 4]);
                status::FAILED
            }
            _ => status::REPLY_DEFAULT,
        }
    }
}

unsafe extern "C" fn transition(
    action: *const c_char,
    handle: *const c_void,
    _input: PropertySetHandle,
    _output: PropertySetHandle,
) -> Status {
    let effect = handle.cast_mut();
    // SAFETY: the host passes a C string and live handles.
    unsafe {
        match CStr::from_ptr(action).to_bytes() {
            b"OfxActionDescribe" => describe(
                effect,
                c"Fixture Transition",
                &[c"OfxImageEffectContextTransition"],
                &[FLOAT],
            ),
            _ => status::REPLY_DEFAULT,
        }
    }
}
