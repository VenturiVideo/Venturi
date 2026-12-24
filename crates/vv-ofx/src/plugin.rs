use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use crate::bundle::{self, PluginPtr};
use crate::effect::{Clip, Depth, Effect, Frame, OUTPUT, SOURCE, same_time};
use crate::params::{ParamInfo, ParamValue};
use crate::props::PropertySet;
use crate::sys::{Status, status};
use crate::{OfxError, host, lock};

const FILTER: &CStr = c"OfxImageEffectContextFilter";
const GENERAL: &CStr = c"OfxImageEffectContextGeneral";
const RGBA: &CStr = c"OfxImageComponentRGBA";
const PREMULTIPLIED: &CStr = c"OfxImageAlphaPremultiplied";
const UNPREMULTIPLIED: &CStr = c"OfxImageAlphaUnPremultiplied";

static LOADED: LazyLock<Mutex<HashMap<PathBuf, Vec<Plugin>>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
pub struct Plugin(Arc<Inner>);

struct Inner {
    plugin: PluginPtr,
    id: String,
    version: (u32, u32),
    label: String,
    group: String,
    params: Vec<ParamInfo>,
    descriptor: Box<Effect>,
    context: &'static CStr,
    depth: Depth,
    /// Held while rendering, for a plugin that is not thread safe.
    render: Option<Mutex<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InstanceInfo {
    pub width: u32,
    pub height: u32,
    pub frame_rate: f64,
    pub duration: f64,
}

pub struct Instance {
    plugin: Plugin,
    effect: Box<Effect>,
    info: InstanceInfo,
    width: usize,
    height: usize,
    /// Set when a parameter that the clip preferences depend on changes.
    preferences_dirty: Arc<AtomicBool>,
    /// Parameters whose last change the plugin failed to take in.
    unnotified: HashSet<String>,
    /// Bottom row first; a pixel is four words of float bits, or one of bytes.
    source: Vec<u32>,
    output: Vec<u32>,
}

impl Plugin {
    /// The usable plugins of a bundle, described once per process.
    pub fn load_bundle(bundle: &Path) -> Result<Vec<Plugin>, OfxError> {
        let identity = bundle::identity(bundle);
        let mut loaded = lock(&LOADED);
        if let Some(plugins) = loaded.get(&identity) {
            return Ok(plugins.clone());
        }
        let module = bundle::module(bundle).map_err(OfxError::Load)?;
        let mut plugins = Vec::new();
        for &plugin in &module.plugins {
            let id = plugin.id();
            match describe(plugin, &id, bundle) {
                Ok(inner) => plugins.push(Plugin(Arc::new(inner))),
                Err(err) => eprintln!("vv-ofx: {id}: {err}"),
            }
        }
        loaded.insert(identity, plugins.clone());
        Ok(plugins)
    }

    pub fn id(&self) -> &str {
        &self.0.id
    }

    pub fn version(&self) -> (u32, u32) {
        self.0.version
    }

    pub fn label(&self) -> &str {
        &self.0.label
    }

    pub fn group(&self) -> &str {
        &self.0.group
    }

    pub fn params(&self) -> &[ParamInfo] {
        &self.0.params
    }

    pub fn instance(&self, info: &InstanceInfo) -> Result<Instance, OfxError> {
        let inner = &*self.0;
        let (width, height) = (f64::from(info.width), f64::from(info.height));
        let effect = inner.descriptor.instantiate((width, height));
        let props = &effect.props;
        props.define_str(c"OfxPropType", &[c"OfxTypeImageEffectInstance"]);
        props.define_str(c"OfxImageEffectPropContext", &[inner.context]);
        props.define_ptr(c"OfxPropInstanceData", std::ptr::null_mut());
        props.define_ptr(c"OfxImageEffectPropPluginHandle", inner.descriptor.handle());
        props.define_double(c"OfxImageEffectPropProjectSize", &[width, height]);
        props.define_double(c"OfxImageEffectPropProjectExtent", &[width, height]);
        props.define_double(c"OfxImageEffectPropProjectOffset", &[0.0, 0.0]);
        props.define_double(c"OfxImageEffectPropPixelAspectRatio", &[1.0]);
        props.define_double(
            c"OfxImageEffectInstancePropEffectDuration",
            &[info.duration],
        );
        props.define_double(c"OfxImageEffectPropFrameRate", &[info.frame_rate]);
        props.define_int(c"OfxImageEffectInstancePropSequentialRender", &[0]);
        props.define_int(c"OfxPropIsInteractive", &[0]);
        for name in effect.clip_names() {
            if let Some(clip) = effect.clip(&name) {
                connect(clip, inner.depth, info);
            }
        }
        inner
            .plugin
            .act(c"OfxActionCreateInstance", Some(&effect), None, None)?;
        let words = info.width as usize * info.height as usize * inner.depth.bytes_per_pixel() / 4;
        // From here on, dropping it destroys the plugin's instance.
        let instance = Instance {
            plugin: self.clone(),
            effect,
            info: *info,
            width: info.width as usize,
            height: info.height as usize,
            preferences_dirty: Arc::default(),
            unnotified: HashSet::new(),
            source: vec![0; words],
            output: vec![0; words],
        };
        instance.listen();
        instance.check_preferences()?;
        Ok(instance)
    }
}

impl PluginPtr {
    fn id(self) -> String {
        // SAFETY: the plugin struct and its strings live as long as the library, which is never unloaded.
        unsafe {
            let identifier = (*self.0).plugin_identifier;
            if identifier.is_null() {
                String::new()
            } else {
                CStr::from_ptr(identifier).to_string_lossy().into_owned()
            }
        }
    }

    fn call(
        self,
        action: &CStr,
        effect: Option<&Effect>,
        input: Option<&PropertySet>,
        output: Option<&PropertySet>,
    ) -> Status {
        let handle = effect.map_or(std::ptr::null_mut(), Effect::handle);
        let [input, output] =
            [input, output].map(|set| set.map_or(std::ptr::null_mut(), PropertySet::handle));
        // SAFETY: the library is never unloaded and every handle outlives the call.
        unsafe { ((*self.0).main_entry)(action.as_ptr(), handle.cast_const(), input, output) }
    }

    /// `call` for the actions whose default answer is a success.
    fn act(
        self,
        action: &'static CStr,
        effect: Option<&Effect>,
        input: Option<&PropertySet>,
        output: Option<&PropertySet>,
    ) -> Result<(), OfxError> {
        match self.call(action, effect, input, output) {
            status::OK | status::REPLY_DEFAULT => Ok(()),
            status => Err(failed(action, status)),
        }
    }

    fn notify(self, effect: &Effect, param: &CStr, reason: &CStr) -> Result<(), OfxError> {
        let input = PropertySet::new();
        input.define_str(c"OfxPropType", &[c"OfxTypeParameter"]);
        input.define_str(c"OfxPropName", &[param]);
        input.define_str(c"OfxPropChangeReason", &[reason]);
        input.define_double(c"OfxPropTime", &[0.0]);
        input.define_double(c"OfxImageEffectPropRenderScale", &[1.0, 1.0]);
        let act = |action| self.act(action, Some(effect), Some(&input), None);
        act(c"OfxActionBeginInstanceChanged")?;
        let changed = act(c"OfxActionInstanceChanged");
        let ended = act(c"OfxActionEndInstanceChanged");
        changed.and(ended)
    }
}

fn failed(action: &'static CStr, status: Status) -> OfxError {
    OfxError::Action {
        action: action.to_str().unwrap_or_default(),
        status,
    }
}

fn describe(plugin: PluginPtr, id: &str, bundle: &Path) -> Result<Inner, OfxError> {
    // SAFETY: the plugin struct lives as long as the library, which is never unloaded.
    let (version, set_host) = unsafe {
        let plugin = &*plugin.0;
        (
            (plugin.plugin_version_major, plugin.plugin_version_minor),
            plugin.set_host,
        )
    };
    // SAFETY: the host is a process-wide static.
    unsafe { set_host(host::host()) };
    plugin.act(c"OfxActionLoad", None, None, None)?;

    let general = Effect::new();
    descriptor_props(&general.props, id, version, bundle);
    plugin.act(c"OfxActionDescribe", Some(&general), None, None)?;

    let contexts = general
        .props
        .strings(c"OfxImageEffectPropSupportedContexts");
    let supports = |context: &CStr| contexts.iter().any(|c| c.as_bytes() == context.to_bytes());
    let context = if supports(FILTER) {
        FILTER
    } else if supports(GENERAL) {
        GENERAL
    } else {
        return Err(OfxError::Unsupported("its contexts"));
    };
    let depths = general
        .props
        .strings(c"OfxImageEffectPropSupportedPixelDepths");
    let depth = [Depth::Float, Depth::Byte]
        .into_iter()
        .find(|d| {
            depths
                .iter()
                .any(|name| name.as_bytes() == d.name().to_bytes())
        })
        .ok_or(OfxError::Unsupported("its pixel depths"))?;

    let descriptor = general.instantiate((1.0, 1.0));
    let input = PropertySet::new();
    input.define_str(c"OfxImageEffectPropContext", &[context]);
    plugin.act(
        c"OfxImageEffectActionDescribeInContext",
        Some(&descriptor),
        Some(&input),
        None,
    )?;
    for name in descriptor.clip_names() {
        let Some(clip) = descriptor.clip(&name) else {
            continue;
        };
        if is_connected(clip) {
            let components = clip.props.strings(c"OfxImageEffectPropSupportedComponents");
            if !components.iter().any(|c| c.as_bytes() == RGBA.to_bytes()) {
                return Err(OfxError::Unsupported("its pixel components"));
            }
            continue;
        }
        // A clip the host never marks optional is mandatory, and the host feeds one image.
        let optional = clip
            .props
            .ints(c"OfxImageClipPropOptional")
            .first()
            .copied()
            .unwrap_or(0);
        if optional == 0 {
            return Err(OfxError::Unsupported("a second mandatory clip"));
        }
    }
    let props = &descriptor.props;
    let unsafe_threads = props
        .string(c"OfxImageEffectPluginRenderThreadSafety")
        .as_deref()
        == Some("OfxImageEffectRenderUnsafe");
    Ok(Inner {
        plugin,
        id: id.to_owned(),
        version,
        label: props
            .string(c"OfxPropLabel")
            .filter(|l| !l.is_empty())
            .unwrap_or_else(|| id.to_owned()),
        group: props
            .string(c"OfxImageEffectPluginPropGrouping")
            .unwrap_or_default(),
        params: descriptor.params.describe(),
        context,
        depth,
        render: unsafe_threads.then(Mutex::default),
        descriptor,
    })
}

fn descriptor_props(props: &PropertySet, id: &str, (major, minor): (u32, u32), bundle: &Path) {
    let id = CString::new(id).unwrap_or_default();
    let version = CString::new(format!("{major}.{minor}")).unwrap_or_default();
    let path = CString::new(&*bundle.to_string_lossy()).unwrap_or_default();
    props.define_str(c"OfxPropType", &[c"OfxTypeImageEffect"]);
    props.define_str(c"OfxPropLabel", &[&id]);
    props.define_str(c"OfxPropShortLabel", &[&id]);
    props.define_str(c"OfxPropLongLabel", &[&id]);
    props.define_str(c"OfxPropVersionLabel", &[&version]);
    props.define_str(c"OfxPropPluginDescription", &[c""]);
    props.define_str(c"OfxImageEffectPluginPropGrouping", &[c""]);
    props.define_str(
        c"OfxImageEffectPluginRenderThreadSafety",
        &[c"OfxImageEffectRenderInstanceSafe"],
    );
    props.define_str(c"OfxPluginPropFilePath", &[&path]);
    props.define_str(c"OfxImageEffectPropSupportedContexts", &[]);
    props.define_str(c"OfxImageEffectPropSupportedPixelDepths", &[]);
    props.define_str(c"OfxImageEffectPropClipPreferencesSlaveParam", &[]);
    props.define_int(c"OfxPropVersion", &[major as c_int, minor as c_int]);
    for name in [
        c"OfxImageEffectPluginPropSingleInstance",
        c"OfxImageEffectPluginPropHostFrameThreading",
        c"OfxImageEffectPropTemporalClipAccess",
        c"OfxImageEffectPropMultipleClipDepths",
        c"OfxImageEffectPropSupportsMultipleClipPARs",
    ] {
        props.define_int(name, &[0]);
    }
    for name in [
        c"OfxImageEffectPropSupportsMultiResolution",
        c"OfxImageEffectPropSupportsTiles",
        c"OfxImageEffectPluginPropFieldRenderTwiceAlways",
    ] {
        props.define_int(name, &[1]);
    }
    props.define_ptr(
        c"OfxImageEffectPluginPropOverlayInteractV1",
        std::ptr::null_mut(),
    );
}

/// Only Source and Output are: the host feeds one image.
fn is_connected(clip: &Clip) -> bool {
    [SOURCE, OUTPUT].contains(&clip.name.as_c_str())
}

fn connect(clip: &Clip, depth: Depth, info: &InstanceInfo) {
    let connected = is_connected(clip);
    if connected {
        let _ = clip.size.set((info.width, info.height));
    }
    let (components, depth) = if connected {
        (RGBA, depth.name())
    } else {
        (c"OfxImageComponentNone", c"OfxBitDepthNone")
    };
    let props = &clip.props;
    props.define_int(c"OfxImageClipPropConnected", &[i32::from(connected)]);
    props.define_int(c"OfxImageClipPropContinuousSamples", &[0]);
    props.define_str(c"OfxImageEffectPropComponents", &[components]);
    props.define_str(c"OfxImageClipPropUnmappedComponents", &[components]);
    props.define_str(c"OfxImageEffectPropPixelDepth", &[depth]);
    props.define_str(c"OfxImageClipPropUnmappedPixelDepth", &[depth]);
    props.define_str(c"OfxImageEffectPropPreMultiplication", &[PREMULTIPLIED]);
    props.define_str(c"OfxImageClipPropFieldOrder", &[c"OfxFieldNone"]);
    props.define_double(c"OfxImagePropPixelAspectRatio", &[1.0]);
    props.define_double(c"OfxImageEffectPropFrameRate", &[info.frame_rate]);
    props.define_double(c"OfxImageEffectPropUnmappedFrameRate", &[info.frame_rate]);
    props.define_double(c"OfxImageEffectPropFrameRange", &[0.0, info.duration]);
    props.define_double(
        c"OfxImageEffectPropUnmappedFrameRange",
        &[0.0, info.duration],
    );
}

impl Instance {
    pub fn param(&self, name: &str) -> Option<ParamValue> {
        self.effect.params.get(name)
    }

    pub fn set_param(&mut self, name: &str, value: ParamValue) -> Result<(), OfxError> {
        if !self.effect.params.set(name, value)? && !self.unnotified.contains(name) {
            return Ok(());
        }
        let param = CString::new(name).unwrap_or_default();
        if is_slave(&self.effect, &param) {
            self.preferences_dirty.store(true, Ordering::Relaxed);
        }
        let notified = self
            .plugin
            .0
            .plugin
            .notify(&self.effect, &param, c"OfxChangeUserEdited");
        if notified.is_ok() {
            self.unnotified.remove(name);
        } else {
            self.unnotified.insert(name.to_owned());
        }
        notified
    }

    /// Passes on to the plugin the changes that it makes itself.
    fn listen(&self) {
        let plugin = self.plugin.0.plugin;
        let dirty = self.preferences_dirty.clone();
        let effect = EffectPtr(&*self.effect);
        self.effect.params.listen(Some(Arc::new(move |param| {
            // SAFETY: `drop` removes the listener before the boxed effect goes away.
            let effect = unsafe { effect.get() };
            if is_slave(effect, param) {
                dirty.store(true, Ordering::Relaxed);
            }
            // The setter that got here did store the value, so it has not failed.
            let _ = plugin.notify(effect, param, c"OfxChangePluginEdited");
        })));
    }

    /// `rgba` is premultiplied, top row first; an error leaves it as it was.
    pub fn render(&mut self, time: f64, rgba: &mut [f32]) -> Result<(), OfxError> {
        if rgba.len() != self.width * self.height * 4 {
            return Err(OfxError::BadFrame);
        }
        let plugin = self.plugin.clone();
        let _turn = plugin.0.render.as_ref().map(lock);
        if rgba.is_empty() {
            return Ok(());
        }
        if self.preferences_dirty.load(Ordering::Relaxed) {
            self.check_preferences()?;
            self.preferences_dirty.store(false, Ordering::Relaxed);
        }
        let input = self.render_input(time);
        if self.is_identity(time, &input)? {
            return Ok(());
        }
        let depth = plugin.0.depth;
        let words = self.source.len() / self.height;
        for (row, out) in rgba
            .chunks_exact(self.width * 4)
            .rev()
            .zip(self.source.chunks_exact_mut(words))
        {
            encode(depth, row, out);
        }
        self.set_frames(time, depth);
        let rendered = self.run(&input);
        for name in [SOURCE, OUTPUT] {
            if let Some(clip) = self.effect.clip(name) {
                clip.set_frame(None);
            }
        }
        rendered?;
        for (row, out) in rgba
            .chunks_exact_mut(self.width * 4)
            .rev()
            .zip(self.output.chunks_exact(words))
        {
            decode(depth, out, row);
        }
        Ok(())
    }

    fn set_frames(&mut self, time: f64, depth: Depth) {
        static RENDERS: AtomicU64 = AtomicU64::new(0);
        // Plugins cache what they learn of an image under its identifier.
        let render = RENDERS.fetch_add(1, Ordering::Relaxed);
        let frames = [
            (SOURCE, self.source.as_mut_ptr()),
            (OUTPUT, self.output.as_mut_ptr()),
        ];
        for (name, data) in frames {
            let Some(clip) = self.effect.clip(name) else {
                continue;
            };
            let identifier = CString::new(format!("{}@{time}#{render}", name.to_string_lossy()))
                .unwrap_or_default();
            clip.set_frame(Some(Frame {
                data: data.cast::<c_void>(),
                width: self.width as u32,
                height: self.height as u32,
                depth,
                time,
                identifier,
            }));
        }
    }

    fn render_input(&self, time: f64) -> PropertySet {
        let input = PropertySet::new();
        input.define_double(c"OfxPropTime", &[time]);
        input.define_double(c"OfxImageEffectPropFrameRange", &[time, time]);
        input.define_double(c"OfxImageEffectPropFrameStep", &[1.0]);
        input.define_double(c"OfxImageEffectPropRenderScale", &[1.0, 1.0]);
        input.define_str(c"OfxImageEffectPropFieldToRender", &[c"OfxFieldNone"]);
        input.define_int(
            c"OfxImageEffectPropRenderWindow",
            &[0, 0, self.width as c_int, self.height as c_int],
        );
        input.define_int(c"OfxPropIsInteractive", &[0]);
        input.define_int(c"OfxImageEffectPropSequentialRenderStatus", &[0]);
        input.define_int(c"OfxImageEffectPropInteractiveRenderStatus", &[0]);
        input.define_int(c"OfxImageEffectPropRenderQualityDraft", &[0]);
        input
    }

    /// Whether the plugin says that its output is its source.
    fn is_identity(&self, time: f64, input: &PropertySet) -> Result<bool, OfxError> {
        const IDENTITY: &CStr = c"OfxImageEffectActionIsIdentity";
        let output = PropertySet::new();
        output.define_str(c"OfxPropName", &[c""]);
        output.define_double(c"OfxPropTime", &[time]);
        let plugin = self.plugin.0.plugin;
        match plugin.call(IDENTITY, Some(&self.effect), Some(input), Some(&output)) {
            status::OK => {
                let source = output
                    .string(c"OfxPropName")
                    .is_some_and(|name| name.as_bytes() == SOURCE.to_bytes());
                let times = output.doubles(c"OfxPropTime");
                if source && !times.iter().all(|&t| same_time(t, time)) {
                    return Err(OfxError::Unsupported("a frame at another time"));
                }
                Ok(source)
            }
            status::REPLY_DEFAULT => Ok(false),
            status => Err(failed(IDENTITY, status)),
        }
    }

    fn run(&self, input: &PropertySet) -> Result<(), OfxError> {
        const RENDER: &CStr = c"OfxImageEffectActionRender";
        let plugin = self.plugin.0.plugin;
        let effect = Some(&*self.effect);
        let input = Some(input);
        plugin.act(
            c"OfxImageEffectActionBeginSequenceRender",
            effect,
            input,
            None,
        )?;
        let rendered = plugin.call(RENDER, effect, input, None);
        let ended = plugin.act(
            c"OfxImageEffectActionEndSequenceRender",
            effect,
            input,
            None,
        );
        if rendered != status::OK {
            return Err(failed(RENDER, rendered));
        }
        ended
    }

    /// The host converts nothing: a plugin may not ask for another output format.
    fn check_preferences(&self) -> Result<(), OfxError> {
        let depth = self.plugin.0.depth.name();
        let prefs = PropertySet::new();
        let key = |suffix: &CStr, clip: &CStr| {
            CString::new(format!(
                "{}_{}",
                suffix.to_string_lossy(),
                clip.to_string_lossy()
            ))
            .unwrap_or_default()
        };
        for name in self.effect.clip_names() {
            let Some(clip) = self.effect.clip(&name) else {
                continue;
            };
            for (from, to) in [
                (
                    c"OfxImageEffectPropComponents",
                    c"OfxImageClipPropComponents",
                ),
                (c"OfxImageEffectPropPixelDepth", c"OfxImageClipPropDepth"),
            ] {
                let value = clip.props.string(from).unwrap_or_default();
                prefs.define_str(&key(to, &name), &[&CString::new(value).unwrap_or_default()]);
            }
            prefs.define_double(&key(c"OfxImageClipPropPAR", &name), &[1.0]);
        }
        prefs.define_double(c"OfxImageEffectPropFrameRate", &[self.info.frame_rate]);
        prefs.define_str(c"OfxImageEffectPropPreMultiplication", &[PREMULTIPLIED]);
        prefs.define_str(c"OfxImageClipPropFieldOrder", &[c"OfxFieldNone"]);
        prefs.define_int(c"OfxImageClipPropContinuousSamples", &[0]);
        prefs.define_int(c"OfxImageEffectFrameVarying", &[0]);
        self.plugin.0.plugin.act(
            c"OfxImageEffectActionGetClipPreferences",
            Some(&self.effect),
            Some(&PropertySet::new()),
            Some(&prefs),
        )?;
        let components = prefs.string(c"OfxImageClipPropComponents_Output");
        let pixel_depth = prefs.string(c"OfxImageClipPropDepth_Output");
        let alpha = prefs.string(c"OfxImageEffectPropPreMultiplication");
        if components.as_deref() == Some(RGBA.to_str().unwrap_or_default())
            && pixel_depth.as_deref() == Some(depth.to_str().unwrap_or_default())
            && alpha.as_deref() != Some(UNPREMULTIPLIED.to_str().unwrap_or_default())
        {
            Ok(())
        } else {
            Err(OfxError::Unsupported("the output format it asks for"))
        }
    }
}

/// Whether the clip preferences of the plugin depend on `param`.
fn is_slave(effect: &Effect, param: &CStr) -> bool {
    effect
        .props
        .strings(c"OfxImageEffectPropClipPreferencesSlaveParam")
        .iter()
        .any(|name| name.as_bytes() == param.to_bytes())
}

struct EffectPtr(*const Effect);

// SAFETY: an `Effect` is shared between threads through its handle anyway.
unsafe impl Send for EffectPtr {}
// SAFETY: as above.
unsafe impl Sync for EffectPtr {}

impl EffectPtr {
    /// # Safety
    /// The effect must still be alive.
    unsafe fn get(&self) -> &Effect {
        // SAFETY: guaranteed by the caller.
        unsafe { &*self.0 }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.effect.params.listen(None);
        self.plugin
            .0
            .plugin
            .call(c"OfxActionDestroyInstance", Some(&self.effect), None, None);
    }
}

fn encode(depth: Depth, row: &[f32], out: &mut [u32]) {
    match depth {
        Depth::Float => {
            for (word, sample) in out.iter_mut().zip(row) {
                *word = sample.to_bits();
            }
        }
        Depth::Byte => {
            for (word, pixel) in out.iter_mut().zip(row.as_chunks::<4>().0) {
                let bytes = pixel.map(|sample| (sample.clamp(0.0, 1.0) * 255.0).round() as u8);
                *word = u32::from_ne_bytes(bytes);
            }
        }
    }
}

fn decode(depth: Depth, words: &[u32], row: &mut [f32]) {
    match depth {
        Depth::Float => {
            for (sample, word) in row.iter_mut().zip(words) {
                *sample = f32::from_bits(*word);
            }
        }
        Depth::Byte => {
            for (pixel, word) in row.as_chunks_mut::<4>().0.iter_mut().zip(words) {
                *pixel = word.to_ne_bytes().map(|byte| f32::from(byte) / 255.0);
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/plugin.rs"]
mod tests;
