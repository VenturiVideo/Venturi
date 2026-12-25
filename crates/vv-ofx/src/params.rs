use std::ffi::{CStr, CString, c_int};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::props::{PropertySet, Values};
use crate::sys::{ParamHandle, ParamSetHandle, Status, status};
use crate::{OfxError, lock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    Integer,
    Integer2D,
    Integer3D,
    Double,
    Double2D,
    Double3D,
    Rgb,
    Rgba,
    Boolean,
    Choice,
    StrChoice,
    String,
    Custom,
    Group,
    Page,
    PushButton,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Ints(Vec<i32>),
    Doubles(Vec<f64>),
    Text(String),
}

pub(crate) enum Stored {
    Ints(Vec<c_int>),
    Doubles(Vec<f64>),
    Text(CString),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Ints(usize),
    Doubles(usize),
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub label: String,
    pub hint: String,
    pub kind: ParamKind,
    pub default: Option<ParamValue>,
    pub min: Option<ParamValue>,
    pub max: Option<ParamValue>,
    pub display_min: Option<ParamValue>,
    pub display_max: Option<ParamValue>,
    pub options: Vec<String>,
    pub parent: Option<String>,
    pub secret: bool,
    pub enabled: bool,
}

/// Told the name of a parameter that the plugin itself changed.
type Listener = Arc<dyn Fn(&CStr) -> Result<(), OfxError> + Send + Sync>;
type ListenerSlot = Arc<Mutex<Option<Listener>>>;

pub(crate) struct Param {
    pub(crate) name: CString,
    pub(crate) kind: ParamKind,
    pub(crate) props: PropertySet,
    value: Mutex<Option<Stored>>,
    /// The plugin failed to take in the last change.
    untold: AtomicBool,
    listener: ListenerSlot,
}

pub(crate) struct ParamSet {
    #[expect(clippy::vec_box, reason = "plugins hold pointers to them")]
    params: Mutex<Vec<Box<Param>>>,
    props: PropertySet,
    listener: ListenerSlot,
}

impl ParamKind {
    fn from_ofx(name: &CStr) -> Option<Self> {
        match name.to_bytes() {
            b"OfxParamTypeInteger" => Some(Self::Integer),
            b"OfxParamTypeInteger2D" => Some(Self::Integer2D),
            b"OfxParamTypeInteger3D" => Some(Self::Integer3D),
            b"OfxParamTypeDouble" => Some(Self::Double),
            b"OfxParamTypeDouble2D" => Some(Self::Double2D),
            b"OfxParamTypeDouble3D" => Some(Self::Double3D),
            b"OfxParamTypeRGB" => Some(Self::Rgb),
            b"OfxParamTypeRGBA" => Some(Self::Rgba),
            b"OfxParamTypeBoolean" => Some(Self::Boolean),
            b"OfxParamTypeChoice" => Some(Self::Choice),
            b"OfxParamTypeStrChoice" => Some(Self::StrChoice),
            b"OfxParamTypeString" => Some(Self::String),
            b"OfxParamTypeCustom" => Some(Self::Custom),
            b"OfxParamTypeGroup" => Some(Self::Group),
            b"OfxParamTypePage" => Some(Self::Page),
            b"OfxParamTypePushButton" => Some(Self::PushButton),
            _ => None,
        }
    }

    pub(crate) fn shape(self) -> Option<Shape> {
        match self {
            Self::Integer | Self::Boolean | Self::Choice => Some(Shape::Ints(1)),
            Self::Integer2D => Some(Shape::Ints(2)),
            Self::Integer3D => Some(Shape::Ints(3)),
            Self::Double => Some(Shape::Doubles(1)),
            Self::Double2D => Some(Shape::Doubles(2)),
            Self::Double3D => Some(Shape::Doubles(3)),
            Self::Rgb => Some(Shape::Doubles(3)),
            Self::Rgba => Some(Shape::Doubles(4)),
            Self::StrChoice | Self::String | Self::Custom => Some(Shape::Text),
            Self::Group | Self::Page | Self::PushButton => None,
        }
    }
}

impl Param {
    pub(crate) fn value(&self) -> MutexGuard<'_, Option<Stored>> {
        lock(&self.value)
    }

    pub(crate) fn handle(&self) -> ParamHandle {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    /// Whether to tell the plugin: the value changed, or it missed the last change.
    pub(crate) fn set(&self, value: ParamValue) -> Result<bool, OfxError> {
        let stored = self.stored(value)?;
        let mut slot = lock(&self.value);
        let changed = !slot.as_ref().is_some_and(|old| old.same(&stored));
        if changed {
            *slot = Some(stored);
        }
        // Cleared before telling: a plugin that sets it again when told would never stop.
        let untold = self.untold.swap(false, Ordering::Relaxed);
        Ok(changed || untold)
    }

    /// Keeps a failed notification for the next set.
    pub(crate) fn record(&self, told: Result<(), OfxError>) -> Result<(), OfxError> {
        if told.is_err() {
            self.untold.store(true, Ordering::Relaxed);
        }
        told
    }

    pub(crate) fn set_by_plugin(&self, value: ParamValue) -> Result<(), OfxError> {
        if self.set(value)? {
            // Out of its lock: the plugin may change other parameters when told.
            let listener = lock(&self.listener).clone();
            if let Some(told) = listener {
                // The value is stored, so the plugin's call has not failed.
                let _ = self.record(told(&self.name));
            }
        }
        Ok(())
    }

    /// The default as listed, or the first option of a string choice without a valid one.
    fn default(&self) -> Option<ParamValue> {
        let default = listed(&self.props, self.kind.shape()?, c"OfxParamPropDefault");
        if self.kind == ParamKind::StrChoice {
            let options = self.props.strings(c"OfxParamPropChoiceEnum");
            let valid = matches!(&default, Some(ParamValue::Text(text)) if options.contains(text));
            if !valid && let Some(first) = options.into_iter().next() {
                return Some(ParamValue::Text(first));
            }
        }
        default
    }

    fn wrong_type(&self) -> OfxError {
        OfxError::WrongParamType(self.name.to_string_lossy().into_owned())
    }

    fn stored(&self, value: ParamValue) -> Result<Stored, OfxError> {
        let shape = self.kind.shape().ok_or_else(|| self.wrong_type())?;
        match (shape, value) {
            (Shape::Ints(n), ParamValue::Ints(mut v)) => {
                if v.len() != n {
                    return Err(self.wrong_type());
                }
                limit(
                    &mut v,
                    &self.props.ints(c"OfxParamPropMin"),
                    &self.props.ints(c"OfxParamPropMax"),
                );
                if self.kind == ParamKind::Boolean {
                    for x in &mut v {
                        *x = (*x).clamp(0, 1);
                    }
                }
                if self.kind == ParamKind::Choice {
                    let count = self.props.strings(c"OfxParamPropChoiceOption").len();
                    if count > 0 {
                        let last = count as c_int - 1;
                        for x in &mut v {
                            *x = (*x).clamp(0, last);
                        }
                    }
                }
                Ok(Stored::Ints(v))
            }
            (Shape::Doubles(n), ParamValue::Doubles(mut v)) => {
                if v.len() != n {
                    return Err(self.wrong_type());
                }
                limit(
                    &mut v,
                    &self.props.doubles(c"OfxParamPropMin"),
                    &self.props.doubles(c"OfxParamPropMax"),
                );
                Ok(Stored::Doubles(v))
            }
            (Shape::Text, ParamValue::Text(s)) => {
                if s.as_bytes().contains(&0) {
                    return Err(self.wrong_type());
                }
                if self.kind == ParamKind::StrChoice {
                    let allowed = self.props.strings(c"OfxParamPropChoiceEnum");
                    if !allowed.is_empty() && !allowed.iter().any(|o| o == &s) {
                        return Err(self.wrong_type());
                    }
                }
                let text = CString::new(s).map_err(|_| self.wrong_type())?;
                Ok(Stored::Text(text))
            }
            _ => Err(self.wrong_type()),
        }
    }
}

impl ParamSet {
    pub(crate) fn new() -> Self {
        Self {
            params: Mutex::new(Vec::new()),
            props: PropertySet::new(),
            listener: ListenerSlot::default(),
        }
    }

    pub(crate) fn listen(&self, listener: Option<Listener>) {
        *lock(&self.listener) = listener;
    }

    pub(crate) fn define(&self, kind: &CStr, name: &CStr) -> Result<&Param, Status> {
        let kind = ParamKind::from_ofx(kind).ok_or(status::ERR_UNSUPPORTED)?;
        let mut params = lock(&self.params);
        if params.iter().any(|p| p.name.as_c_str() == name) {
            return Err(status::ERR_EXISTS);
        }
        let boxed = Box::new(Param {
            name: name.to_owned(),
            kind,
            props: PropertySet::new(),
            value: Mutex::new(None),
            untold: AtomicBool::new(false),
            listener: self.listener.clone(),
        });
        define_props(&boxed.props, kind, name);
        let param: *const Param = &*boxed;
        params.push(boxed);
        // SAFETY: the Param is boxed and never moved or removed while the ParamSet lives.
        Ok(unsafe { &*param })
    }

    pub(crate) fn find(&self, name: &CStr) -> Option<&Param> {
        let params = lock(&self.params);
        let found = params.iter().find(|p| p.name.as_c_str() == name)?;
        let found: *const Param = &**found;
        // SAFETY: the Param is boxed and never moved or removed while the ParamSet lives.
        Some(unsafe { &*found })
    }

    pub(crate) fn props(&self) -> &PropertySet {
        &self.props
    }

    pub(crate) fn get(&self, name: &str) -> Option<ParamValue> {
        let param = self.named(name).ok()?;
        param.value().as_ref().map(ParamValue::from)
    }

    pub(crate) fn named(&self, name: &str) -> Result<&Param, OfxError> {
        CString::new(name)
            .ok()
            .and_then(|name| self.find(&name))
            .ok_or_else(|| OfxError::UnknownParam(name.to_owned()))
    }

    pub(crate) fn handle(&self) -> ParamSetHandle {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    pub(crate) unsafe fn from_handle<'a>(handle: ParamSetHandle) -> Option<&'a ParamSet> {
        if handle.is_null() {
            return None;
        }
        // SAFETY: the handle came from ParamSet::handle and outlives this borrow.
        Some(unsafe { &*(handle.cast::<ParamSet>()) })
    }

    pub(crate) fn instantiate(&self, project_size: (f64, f64)) -> ParamSet {
        let out = ParamSet::new();
        let mut out_params = lock(&out.params);
        let params = lock(&self.params);
        for p in params.iter() {
            let props = p.props.clone();
            props.define_str(c"OfxPropType", &[c"OfxTypeParameterInstance"]);
            let value = p
                .default()
                .and_then(|v| p.stored(normalise(&props, p.kind, v, project_size)).ok());
            out_params.push(Box::new(Param {
                name: p.name.clone(),
                kind: p.kind,
                props,
                value: Mutex::new(value),
                untold: AtomicBool::new(false),
                listener: out.listener.clone(),
            }));
        }
        drop(out_params);
        out
    }

    pub(crate) fn describe(&self) -> Vec<ParamInfo> {
        lock(&self.params)
            .iter()
            .map(|p| {
                let shape = p.kind.shape();
                let listed = |name: &CStr| shape.map(|s| listed(&p.props, s, name))?;
                ParamInfo {
                    name: p.name.to_string_lossy().into_owned(),
                    label: p
                        .props
                        .string(c"OfxPropLabel")
                        .unwrap_or_else(|| p.name.to_string_lossy().into_owned()),
                    hint: p.props.string(c"OfxParamPropHint").unwrap_or_default(),
                    kind: p.kind,
                    default: p.default(),
                    min: listed(c"OfxParamPropMin"),
                    max: listed(c"OfxParamPropMax"),
                    display_min: listed(c"OfxParamPropDisplayMin"),
                    display_max: listed(c"OfxParamPropDisplayMax"),
                    options: p.props.strings(c"OfxParamPropChoiceOption"),
                    parent: p
                        .props
                        .string(c"OfxParamPropParent")
                        .filter(|s| !s.is_empty()),
                    secret: p
                        .props
                        .ints(c"OfxParamPropSecret")
                        .first()
                        .copied()
                        .unwrap_or_default()
                        != 0,
                    enabled: p
                        .props
                        .ints(c"OfxParamPropEnabled")
                        .first()
                        .copied()
                        .unwrap_or_default()
                        != 0,
                }
            })
            .collect()
    }
}

impl Stored {
    fn same(&self, other: &Stored) -> bool {
        match (self, other) {
            (Stored::Ints(a), Stored::Ints(b)) => a == b,
            // By bits, or setting a NaN would be a change every time.
            (Stored::Doubles(a), Stored::Doubles(b)) => a
                .iter()
                .map(|x| x.to_bits())
                .eq(b.iter().map(|x| x.to_bits())),
            (Stored::Text(a), Stored::Text(b)) => a == b,
            _ => false,
        }
    }
}

impl From<&Stored> for ParamValue {
    fn from(s: &Stored) -> Self {
        match s {
            Stored::Ints(v) => ParamValue::Ints(v.clone()),
            Stored::Doubles(v) => ParamValue::Doubles(v.clone()),
            Stored::Text(t) => ParamValue::Text(t.to_string_lossy().into_owned()),
        }
    }
}

/// The components of a property: a plugin may set more than its parameter has.
fn listed(props: &PropertySet, shape: Shape, name: &CStr) -> Option<ParamValue> {
    match shape {
        Shape::Ints(n) => {
            let mut v = props.ints(name);
            v.truncate(n);
            (!v.is_empty()).then_some(ParamValue::Ints(v))
        }
        Shape::Doubles(n) => {
            let mut v = props.doubles(name);
            v.truncate(n);
            (!v.is_empty()).then_some(ParamValue::Doubles(v))
        }
        Shape::Text => props.string(name).map(ParamValue::Text),
    }
}

// Each bound applies on its own; `clamp` would panic on lo > hi or NaN.
fn limit<T: Copy + PartialOrd>(values: &mut [T], lo: &[T], hi: &[T]) {
    for (i, x) in values.iter_mut().enumerate() {
        if let Some(l) = lo.get(i)
            && *x < *l
        {
            *x = *l;
        }
        if let Some(h) = hi.get(i)
            && *x > *h
        {
            *x = *h;
        }
    }
}

fn normalise(
    props: &PropertySet,
    kind: ParamKind,
    value: ParamValue,
    project_size: (f64, f64),
) -> ParamValue {
    let (w, h) = project_size;
    let normalised = props
        .string(c"OfxParamPropDefaultCoordinateSystem")
        .as_deref()
        == Some("OfxParamCoordinatesNormalised");
    match (kind, &value) {
        (ParamKind::Double2D, ParamValue::Doubles(v)) if normalised => {
            ParamValue::Doubles(v.iter().zip([w, h]).map(|(x, size)| x * size).collect())
        }
        (ParamKind::Double, ParamValue::Doubles(v)) if normalised => {
            let dt = props.string(c"OfxParamPropDoubleType").unwrap_or_default();
            let factor = if dt == "OfxParamDoubleTypeY" || dt == "OfxParamDoubleTypeYAbsolute" {
                h
            } else {
                w
            };
            ParamValue::Doubles(v.iter().map(|&x| x * factor).collect())
        }
        _ => value,
    }
}

fn define_props(props: &PropertySet, kind: ParamKind, name: &CStr) {
    props.define_str(c"OfxPropType", &[c"OfxTypeParameter"]);
    props.define_str(c"OfxPropName", &[name]);
    props.define_str(c"OfxPropLabel", &[name]);
    props.define_str(c"OfxPropShortLabel", &[name]);
    props.define_str(c"OfxPropLongLabel", &[name]);
    props.define_str(c"OfxParamPropScriptName", &[name]);
    props.define_str(c"OfxParamPropType", &[kind_ofx(kind)]);
    props.define_str(c"OfxParamPropHint", &[c""]);
    props.define_int(c"OfxParamPropSecret", &[0]);
    props.define_int(c"OfxParamPropEnabled", &[1]);
    props.define_str(c"OfxParamPropParent", &[c""]);
    props.define_int(c"OfxParamPropAnimates", &[1]);
    props.define_int(c"OfxParamPropPersistant", &[1]);
    props.define_int(c"OfxParamPropEvaluateOnChange", &[1]);
    props.define_int(c"OfxParamPropCanUndo", &[1]);
    props.define_int(c"OfxParamPropPluginMayWrite", &[0]);
    props.define_int(c"OfxParamPropIsAnimating", &[0]);
    props.define_int(c"OfxParamPropIsAutoKeying", &[0]);
    props.define_str(
        c"OfxParamPropCacheInvalidation",
        &[c"OfxParamInvalidateValueChange"],
    );

    match kind.shape() {
        Some(Shape::Ints(n)) => {
            props.define(c"OfxParamPropDefault", Values::Int(vec![0; n]));
            if !matches!(kind, ParamKind::Boolean | ParamKind::Choice) {
                props.define_int(c"OfxParamPropMin", &vec![i32::MIN; n]);
                props.define_int(c"OfxParamPropMax", &vec![i32::MAX; n]);
                props.define_int(c"OfxParamPropDisplayMin", &vec![i32::MIN; n]);
                props.define_int(c"OfxParamPropDisplayMax", &vec![i32::MAX; n]);
            }
        }
        Some(Shape::Doubles(n)) => {
            props.define(c"OfxParamPropDefault", Values::Double(vec![0.0; n]));
            props.define_double(c"OfxParamPropIncrement", &vec![1.0; n]);
            props.define_int(c"OfxParamPropDigits", &vec![2; n]);
            props.define_str(c"OfxParamPropDoubleType", &[c"OfxParamDoubleTypePlain"]);
            props.define_str(
                c"OfxParamPropDefaultCoordinateSystem",
                &[c"OfxParamCoordinatesCanonical"],
            );
            let (lo, hi, dlo, dhi) = if matches!(kind, ParamKind::Rgb | ParamKind::Rgba) {
                (f64::MIN, f64::MAX, 0.0, 1.0)
            } else {
                (f64::MIN, f64::MAX, f64::MIN, f64::MAX)
            };
            props.define_double(c"OfxParamPropMin", &vec![lo; n]);
            props.define_double(c"OfxParamPropMax", &vec![hi; n]);
            props.define_double(c"OfxParamPropDisplayMin", &vec![dlo; n]);
            props.define_double(c"OfxParamPropDisplayMax", &vec![dhi; n]);
        }
        Some(Shape::Text) => {
            props.define(
                c"OfxParamPropDefault",
                Values::String(vec![CString::new("").unwrap()]),
            );
            if kind == ParamKind::String {
                props.define_str(c"OfxParamPropStringMode", &[c"OfxParamStringIsSingleLine"]);
                props.define_int(c"OfxParamPropStringFilePathExists", &[1]);
            }
        }
        None => {}
    }

    if matches!(kind, ParamKind::Choice | ParamKind::StrChoice) {
        props.define_str(c"OfxParamPropChoiceOption", &[]);
    }
    if kind == ParamKind::StrChoice {
        props.define_str(c"OfxParamPropChoiceEnum", &[]);
    }
    if kind == ParamKind::Group {
        props.define_int(c"OfxParamPropGroupOpen", &[1]);
    }
    if kind == ParamKind::Page {
        props.define(c"OfxParamPropPageChild", Values::String(Vec::new()));
    }
}

fn kind_ofx(kind: ParamKind) -> &'static CStr {
    match kind {
        ParamKind::Integer => c"OfxParamTypeInteger",
        ParamKind::Integer2D => c"OfxParamTypeInteger2D",
        ParamKind::Integer3D => c"OfxParamTypeInteger3D",
        ParamKind::Double => c"OfxParamTypeDouble",
        ParamKind::Double2D => c"OfxParamTypeDouble2D",
        ParamKind::Double3D => c"OfxParamTypeDouble3D",
        ParamKind::Rgb => c"OfxParamTypeRGB",
        ParamKind::Rgba => c"OfxParamTypeRGBA",
        ParamKind::Boolean => c"OfxParamTypeBoolean",
        ParamKind::Choice => c"OfxParamTypeChoice",
        ParamKind::StrChoice => c"OfxParamTypeStrChoice",
        ParamKind::String => c"OfxParamTypeString",
        ParamKind::Custom => c"OfxParamTypeCustom",
        ParamKind::Group => c"OfxParamTypeGroup",
        ParamKind::Page => c"OfxParamTypePage",
        ParamKind::PushButton => c"OfxParamTypePushButton",
    }
}

#[cfg(test)]
#[path = "tests/params.rs"]
mod tests;
