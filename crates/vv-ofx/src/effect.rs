use crate::lock;
use crate::params::ParamSet;
use crate::props::PropertySet;
use crate::sys::*;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Depth {
    Byte,
    Float,
}

impl Depth {
    pub(crate) fn name(self) -> &'static CStr {
        match self {
            Depth::Byte => c"OfxBitDepthByte",
            Depth::Float => c"OfxBitDepthFloat",
        }
    }

    pub(crate) fn bytes_per_pixel(self) -> usize {
        match self {
            Depth::Byte => 4,
            Depth::Float => 16,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Frame {
    pub(crate) data: *mut c_void,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) depth: Depth,
    pub(crate) time: f64,
    pub(crate) identifier: CString,
}

// Pixels are bottom-row-first, dense, premultiplied RGBA; the caller keeps the buffer alive.
// SAFETY: the pixel buffer is owned by the caller and outlives every Frame copy.
unsafe impl Send for Frame {}
// SAFETY: the pixel buffer is owned by the caller and outlives every Frame reference.
unsafe impl Sync for Frame {}

pub(crate) const OUTPUT: &CStr = c"Output";
pub(crate) const SOURCE: &CStr = c"Source";

pub(crate) fn same_time(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.01
}

pub(crate) struct Clip {
    pub(crate) name: CString,
    pub(crate) props: PropertySet,
    pub(crate) size: OnceLock<(u32, u32)>,
    frame: Mutex<Option<Frame>>,
}

impl Clip {
    pub(crate) fn set_frame(&self, frame: Option<Frame>) {
        *lock(&self.frame) = frame;
    }
}

pub(crate) struct Effect {
    pub(crate) props: PropertySet,
    pub(crate) params: ParamSet,
    #[expect(clippy::vec_box, reason = "plugins hold pointers to them")]
    clips: Mutex<Vec<Box<Clip>>>,
}

impl Effect {
    pub(crate) fn new() -> Box<Effect> {
        Box::new(Effect {
            props: PropertySet::new(),
            params: ParamSet::new(),
            clips: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn handle(&self) -> ImageEffectHandle {
        self as *const Effect as *mut c_void
    }

    /// # Safety
    /// `handle` must come from `Effect::handle` and the `Effect` must still be alive.
    pub(crate) unsafe fn from_handle<'a>(handle: ImageEffectHandle) -> Option<&'a Effect> {
        if handle.is_null() {
            None
        } else {
            // SAFETY: caller guarantees handle was produced by Effect::handle and is still alive.
            Some(unsafe { &*(handle as *const Effect) })
        }
    }

    pub(crate) fn clip(&self, name: &CStr) -> Option<&Clip> {
        let clips = lock(&self.clips);
        let clip: *const Clip = &**clips.iter().find(|c| c.name.as_c_str() == name)?;
        // SAFETY: clips are boxed and never removed while the Effect lives.
        Some(unsafe { &*clip })
    }

    pub(crate) fn clip_names(&self) -> Vec<CString> {
        lock(&self.clips).iter().map(|c| c.name.clone()).collect()
    }

    pub(crate) fn instantiate(&self, project_size: (f64, f64)) -> Box<Effect> {
        let clips = lock(&self.clips);
        let new_clips: Vec<Box<Clip>> = clips
            .iter()
            .map(|c| {
                Box::new(Clip {
                    name: c.name.clone(),
                    props: c.props.clone(),
                    size: OnceLock::new(),
                    frame: Mutex::new(None),
                })
            })
            .collect();
        drop(clips);
        Box::new(Effect {
            props: self.props.clone(),
            params: self.params.instantiate(project_size),
            clips: Mutex::new(new_clips),
        })
    }
}

/// # Safety
/// `handle` must come from `clip_get_handle` and the `Clip` must still be alive.
unsafe fn clip_from<'a>(handle: ImageClipHandle) -> Option<&'a Clip> {
    if handle.is_null() {
        None
    } else {
        // SAFETY: caller guarantees handle was produced by clip_get_handle and is still alive.
        Some(unsafe { &*(handle as *const Clip) })
    }
}

unsafe extern "C" fn clip_define(
    effect: ImageEffectHandle,
    name: *const c_char,
    out: *mut PropertySetHandle,
) -> Status {
    let Some(effect) = (unsafe { Effect::from_handle(effect) }) else {
        return status::ERR_BAD_HANDLE;
    };
    if name.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: name is a valid C string provided by the plugin.
    let name = unsafe { CStr::from_ptr(name) };

    let props = PropertySet::new();
    props.define_str(c"OfxPropType", &[c"OfxTypeClip"]);
    props.define_str(c"OfxPropName", &[name]);
    props.define_str(c"OfxPropLabel", &[name]);
    props.define_str(c"OfxPropShortLabel", &[name]);
    props.define_str(c"OfxPropLongLabel", &[name]);
    props.define_str(c"OfxImageEffectPropSupportedComponents", &[]);
    props.define_int(c"OfxImageEffectPropTemporalClipAccess", &[0]);
    props.define_int(c"OfxImageClipPropOptional", &[0]);
    props.define_int(c"OfxImageClipPropIsMask", &[0]);
    props.define_str(c"OfxImageClipPropFieldExtraction", &[c"OfxFieldDoubled"]);
    props.define_int(c"OfxImageEffectPropSupportsTiles", &[1]);

    let mut clips = lock(&effect.clips);
    if clips.iter().any(|c| c.name.as_c_str() == name) {
        return status::ERR_EXISTS;
    }
    let clip = Box::new(Clip {
        name: name.to_owned(),
        props,
        size: OnceLock::new(),
        frame: Mutex::new(None),
    });
    let props_handle = clip.props.handle();
    clips.push(clip);
    drop(clips);

    if !out.is_null() {
        // SAFETY: out is a valid pointer provided by the plugin.
        unsafe { *out = props_handle };
    }

    status::OK
}

unsafe extern "C" fn clip_get_handle(
    effect: ImageEffectHandle,
    name: *const c_char,
    out_clip: *mut ImageClipHandle,
    out_props: *mut PropertySetHandle,
) -> Status {
    let Some(effect) = (unsafe { Effect::from_handle(effect) }) else {
        return status::ERR_BAD_HANDLE;
    };
    if name.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: name is a valid C string provided by the plugin.
    let name = unsafe { CStr::from_ptr(name) };

    let Some(clip) = effect.clip(name) else {
        return status::ERR_BAD_HANDLE;
    };

    if out_clip.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: the plugin's out-pointers are valid, and it may leave out the properties.
    unsafe {
        *out_clip = clip as *const Clip as *mut c_void;
        if !out_props.is_null() {
            *out_props = clip.props.handle();
        }
    }

    status::OK
}

unsafe extern "C" fn clip_get_property_set(
    clip: ImageClipHandle,
    out: *mut PropertySetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    let Some(clip) = (unsafe { clip_from(clip) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = clip.props.handle() };
    status::OK
}

unsafe extern "C" fn clip_get_image(
    clip: ImageClipHandle,
    time: OfxTime,
    _region: *const OfxRectD,
    out: *mut PropertySetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    let Some(clip) = (unsafe { clip_from(clip) }) else {
        return status::ERR_BAD_HANDLE;
    };

    let guard = lock(&clip.frame);
    let Some(frame) = guard.as_ref() else {
        return status::FAILED;
    };

    if !same_time(frame.time, time) {
        return status::FAILED;
    }

    let props = PropertySet::new();
    props.define_str(c"OfxPropType", &[c"OfxTypeImage"]);
    props.define_str(c"OfxImageEffectPropPixelDepth", &[frame.depth.name()]);
    props.define_str(c"OfxImageEffectPropComponents", &[c"OfxImageComponentRGBA"]);
    props.define_str(
        c"OfxImageEffectPropPreMultiplication",
        &[c"OfxImageAlphaPremultiplied"],
    );
    props.define_double(c"OfxImageEffectPropRenderScale", &[1.0, 1.0]);
    props.define_double(c"OfxImagePropPixelAspectRatio", &[1.0]);
    props.define_ptr(c"OfxImagePropData", frame.data);
    props.define_int(
        c"OfxImagePropBounds",
        &[0, 0, frame.width as i32, frame.height as i32],
    );
    props.define_int(
        c"OfxImagePropRegionOfDefinition",
        &[0, 0, frame.width as i32, frame.height as i32],
    );
    props.define_int(
        c"OfxImagePropRowBytes",
        &[frame.width as i32 * frame.depth.bytes_per_pixel() as i32],
    );
    props.define_str(c"OfxImagePropField", &[c"OfxFieldNone"]);
    props.define_str(c"OfxImagePropUniqueIdentifier", &[&frame.identifier]);

    let handle = Box::into_raw(Box::new(props));
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = handle as *mut c_void };
    status::OK
}

unsafe extern "C" fn clip_release_image(handle: PropertySetHandle) -> Status {
    if handle.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: handle was produced by clip_get_image and points to a boxed PropertySet.
    unsafe {
        let _ = Box::from_raw(handle as *mut PropertySet);
    }
    status::OK
}

unsafe extern "C" fn clip_get_region_of_definition(
    clip: ImageClipHandle,
    _time: OfxTime,
    out: *mut OfxRectD,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    let Some(clip) = (unsafe { clip_from(clip) }) else {
        return status::ERR_BAD_HANDLE;
    };
    let Some(&(w, h)) = clip.size.get() else {
        return status::FAILED;
    };
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe {
        (*out).x1 = 0.0;
        (*out).y1 = 0.0;
        (*out).x2 = w as f64;
        (*out).y2 = h as f64;
    }
    status::OK
}

unsafe extern "C" fn abort(_effect: ImageEffectHandle) -> c_int {
    0
}

unsafe extern "C" fn image_memory_alloc(
    _effect: ImageEffectHandle,
    size: usize,
    out: *mut ImageMemoryHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = std::ptr::null_mut() };
    let words = size.div_ceil(16);
    let mut v: Vec<u128> = Vec::new();
    // try_reserve avoids panicking on allocation failure.
    if v.try_reserve(words).is_err() {
        return status::ERR_MEMORY;
    }
    v.resize(words, 0);
    let handle = Box::into_raw(Box::new(v));
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = handle as *mut c_void };
    status::OK
}

unsafe extern "C" fn image_memory_free(handle: ImageMemoryHandle) -> Status {
    if handle.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: handle was produced by image_memory_alloc and points to a boxed Vec<u128>.
    unsafe {
        let _ = Box::from_raw(handle as *mut Vec<u128>);
    }
    status::OK
}

unsafe extern "C" fn image_memory_lock(handle: ImageMemoryHandle, out: *mut *mut c_void) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = std::ptr::null_mut() };
    if handle.is_null() {
        return status::ERR_BAD_HANDLE;
    }
    // SAFETY: handle was produced by image_memory_alloc and points to a boxed Vec<u128>.
    unsafe {
        let v = &*(handle as *const Vec<u128>);
        *out = v.as_ptr() as *mut c_void;
    }
    status::OK
}

unsafe extern "C" fn image_memory_unlock(_handle: ImageMemoryHandle) -> Status {
    status::OK
}

unsafe extern "C" fn effect_get_property_set(
    effect: ImageEffectHandle,
    out: *mut PropertySetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    let Some(effect) = (unsafe { Effect::from_handle(effect) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = effect.props.handle() };
    status::OK
}

unsafe extern "C" fn effect_get_param_set(
    effect: ImageEffectHandle,
    out: *mut ParamSetHandle,
) -> Status {
    if out.is_null() {
        return status::ERR_VALUE;
    }
    let Some(effect) = (unsafe { Effect::from_handle(effect) }) else {
        return status::ERR_BAD_HANDLE;
    };
    // SAFETY: out is a valid pointer provided by the plugin.
    unsafe { *out = effect.params.handle() };
    status::OK
}

pub(crate) static IMAGE_EFFECT_SUITE: ImageEffectSuiteV1 = ImageEffectSuiteV1 {
    get_property_set: effect_get_property_set,
    get_param_set: effect_get_param_set,
    clip_define,
    clip_get_handle,
    clip_get_property_set,
    clip_get_image,
    clip_release_image,
    clip_get_region_of_definition,
    abort,
    image_memory_alloc,
    image_memory_free,
    image_memory_lock,
    image_memory_unlock,
};

#[cfg(test)]
#[path = "tests/effect.rs"]
mod tests;
