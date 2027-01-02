//! CPU host for OpenFX 1.5 image-effect plugins.
//! Discovers, loads, and drives OFX plugin bundles from Rust.

mod bundle;
mod effect;
mod host;
mod param_suite;
mod params;
mod plugin;
mod props;
mod support;
mod sys;

#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testing;

pub use bundle::{default_dirs, find_bundles};
pub use params::{ParamInfo, ParamKind, ParamValue};
pub use plugin::{Instance, InstanceInfo, Plugin};

use std::fmt;
use std::sync::{Mutex, MutexGuard};

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug, PartialEq)]
pub enum OfxError {
    Load(String),
    Action { action: &'static str, status: i32 },
    Unsupported(&'static str),
    UnknownParam(String),
    WrongParamType(String),
    BadFrame,
}

impl fmt::Display for OfxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(msg) => write!(f, "failed to load plugin: {msg}"),
            Self::Action { action, status } => {
                write!(f, "action '{action}' returned status {status}")
            }
            Self::Unsupported(feature) => write!(f, "unsupported feature: {feature}"),
            Self::UnknownParam(name) => write!(f, "unknown parameter: {name}"),
            Self::WrongParamType(name) => write!(f, "wrong type for parameter: {name}"),
            Self::BadFrame => write!(f, "the frame buffer does not have the size of the instance"),
        }
    }
}

impl std::error::Error for OfxError {}
