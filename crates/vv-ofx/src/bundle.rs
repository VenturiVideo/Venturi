use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, c_int};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use libloading::{Library, Symbol};

use crate::lock;
use crate::sys::{OfxHost, OfxPlugin, Status, status};

pub(crate) const ARCH_DIRS: &[&str] = if cfg!(target_os = "macos") {
    &["MacOS"]
} else if cfg!(all(windows, target_arch = "x86_64")) {
    &["Win64"]
} else if cfg!(all(windows, target_arch = "x86")) {
    &["Win32"]
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    &["Linux-x86-64"]
} else if cfg!(all(target_os = "linux", target_arch = "x86")) {
    &["Linux-x86"]
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    &["Linux-aarch64"]
} else {
    &[]
};

pub fn default_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("OFX_PLUGIN_PATH")
        .map(|v| {
            std::env::split_paths(&v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();

    #[cfg(target_os = "linux")]
    dirs.push(PathBuf::from("/usr/OFX/Plugins"));

    #[cfg(target_os = "macos")]
    dirs.push(PathBuf::from("/Library/OFX/Plugins"));

    #[cfg(windows)]
    {
        let base = std::env::var_os("CommonProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("C:\\Program Files\\Common Files"));
        dirs.push(base.join("OFX").join("Plugins"));
    }

    dirs
}

const MAX_DEPTH: usize = 8;

pub fn find_bundles(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    for dir in dirs {
        search(dir, 0, &mut found);
    }
    found.into_iter().collect()
}

fn search(dir: &Path, depth: usize, found: &mut BTreeSet<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        // '@' entries are hidden or placeholder folders per the OFX standard.
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('@') {
            continue;
        }
        if is_bundle(&path) {
            found.insert(path);
            continue;
        }
        if depth < MAX_DEPTH && path.is_dir() {
            search(&path, depth + 1, found);
        }
    }
}

fn is_bundle(path: &Path) -> bool {
    const SUFFIX: &str = ".ofx.bundle";
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name.len() > SUFFIX.len()
                && name
                    .get(name.len() - SUFFIX.len()..)
                    .is_some_and(|tail| tail.eq_ignore_ascii_case(SUFFIX))
        })
}

pub(crate) fn binary_path(bundle: &Path) -> Option<PathBuf> {
    let file = Path::new(bundle.file_name()?).with_extension("");
    ARCH_DIRS
        .iter()
        .map(|arch| bundle.join("Contents").join(arch).join(&file))
        .find(|p| p.is_file())
}

pub(crate) fn identity(bundle: &Path) -> PathBuf {
    fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf())
}

#[derive(Clone, Copy)]
pub(crate) struct PluginPtr(pub(crate) *mut OfxPlugin);

// SAFETY: OfxPlugin structs are static, immutable data owned by the mapped library.
unsafe impl Send for PluginPtr {}
unsafe impl Sync for PluginPtr {}

pub(crate) struct Module {
    pub(crate) plugins: Vec<PluginPtr>,
}

type Slot = Arc<OnceLock<Result<Arc<Module>, String>>>;

static MODULES: LazyLock<Mutex<HashMap<PathBuf, Slot>>> = LazyLock::new(Mutex::default);

pub(crate) fn module(bundle: &Path) -> Result<Arc<Module>, String> {
    let binary =
        binary_path(bundle).ok_or_else(|| format!("no binary for {}", bundle.display()))?;

    let slot = {
        let mut modules = lock(&MODULES);
        modules
            .entry(identity(bundle))
            .or_insert_with(|| Arc::new(OnceLock::new()))
            .clone()
    };

    slot.get_or_init(|| load(&binary)).clone()
}

fn load(binary: &Path) -> Result<Arc<Module>, String> {
    let lib = open(binary)?;
    // Never drop the library: plugins keep pointers into it for the life of the process.
    let lib = std::mem::ManuallyDrop::new(lib);

    // SAFETY: the library stays mapped for the process lifetime; the symbol is a plain fn pointer.
    let set_host: Option<Symbol<unsafe extern "C" fn(*const OfxHost) -> Status>> =
        unsafe { lib.get(b"OfxSetHost\0").ok() };
    // Older plugins do not export OfxSetHost, so a missing symbol is not an error.
    if let Some(set_host) = set_host {
        // SAFETY: the host outlives the call and the plugin only reads through the pointer.
        let status = unsafe { set_host(crate::host::host() as *const OfxHost) };
        if status == status::FAILED {
            return Err(format!("OfxSetHost failed with {}", status));
        }
    }

    // SAFETY: the library stays mapped for the process lifetime; the symbol is a plain fn pointer.
    let count: Symbol<unsafe extern "C" fn() -> c_int> = unsafe {
        lib.get(b"OfxGetNumberOfPlugins\0")
            .map_err(|_| format!("{}: no OfxGetNumberOfPlugins", binary.display()))?
    };
    let n = unsafe { count() };
    if n < 0 {
        return Err(format!("{}: bad plugin count {}", binary.display(), n));
    }

    // SAFETY: the library stays mapped for the process lifetime; the symbol is a plain fn pointer.
    let get_plugin: Symbol<unsafe extern "C" fn(c_int) -> *mut OfxPlugin> = unsafe {
        lib.get(b"OfxGetPlugin\0")
            .map_err(|_| format!("{}: no OfxGetPlugin", binary.display()))?
    };

    let mut plugins = Vec::with_capacity(n as usize);
    for i in 0..n {
        let raw = unsafe { get_plugin(i) };
        if raw.is_null() {
            continue;
        }
        // SAFETY: the plugin struct is owned by the still-mapped library and outlives this read.
        let plugin = unsafe { &*raw };
        if plugin.plugin_api.is_null() || plugin.api_version != 1 {
            continue;
        }
        // SAFETY: plugin_api is a NUL-terminated static string owned by the library.
        let api = unsafe { CStr::from_ptr(plugin.plugin_api) };
        if api != c"OfxImageEffectPluginAPI" {
            continue;
        }
        plugins.push(PluginPtr(raw));
    }

    Ok(Arc::new(Module { plugins }))
}

#[cfg(unix)]
fn open(path: &Path) -> Result<Library, String> {
    use libloading::os::unix::{Library as UnixLibrary, RTLD_LOCAL, RTLD_NOW};
    // SAFETY: dlopen runs the plugin's initialisers, which the user accepted by installing it.
    unsafe { UnixLibrary::open(Some(path), RTLD_NOW | RTLD_LOCAL) }
        .map(Into::into)
        .map_err(|e| format!("dlopen {}: {}", path.display(), e))
}

#[cfg(windows)]
fn open(path: &Path) -> Result<Library, String> {
    use libloading::os::windows::{LOAD_WITH_ALTERED_SEARCH_PATH, Library as WinLibrary};
    let abs =
        std::path::absolute(path).map_err(|e| format!("absolute {}: {}", path.display(), e))?;
    // SAFETY: LoadLibrary runs the plugin's initialisers, which the user accepted by installing it.
    unsafe { WinLibrary::load_with_flags(&abs, LOAD_WITH_ALTERED_SEARCH_PATH) }
        .map(Into::into)
        .map_err(|e| format!("LoadLibrary {}: {}", abs.display(), e))
}

#[cfg(test)]
#[path = "tests/bundle.rs"]
mod tests;
