//! The transcription models in memory: loaded on first use, shared by the
//! transcriptions going on, and on the GPU only as many as fit. Once none
//! is going on they are dropped after a while, unless the user keeps them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

pub use vv_transcribe::Device;
use vv_transcribe::Language;

use crate::transcript::models_dir;

/// Unused this long, the models are dropped: requests back to back (an
/// agent transcribing clip by clip) do not reload them each time.
const IDLE: Duration = Duration::from_secs(60);

/// Whether this build can run the models on the GPU.
pub fn gpu_available() -> bool {
    cfg!(feature = "parakeet-webgpu")
}

fn parse_device(value: &str) -> Option<Device> {
    match value.trim() {
        "cpu" => Some(Device::Cpu),
        "gpu" => Some(Device::Gpu),
        _ => None,
    }
}

fn device_path() -> PathBuf {
    models_dir().join("device")
}

fn keep_loaded_path() -> PathBuf {
    models_dir().join("keep-loaded")
}

/// Where the models run: `VV_TRANSCRIBE_DEVICE` overrides, then the saved
/// choice, else the GPU when the build has one.
pub fn device() -> Device {
    if !gpu_available() {
        return Device::Cpu;
    }
    std::env::var("VV_TRANSCRIBE_DEVICE")
        .ok()
        .and_then(|device| parse_device(&device))
        .or_else(|| {
            std::fs::read_to_string(device_path())
                .ok()
                .and_then(|device| parse_device(&device))
        })
        .unwrap_or(Device::Gpu)
}

pub fn set_device(device: Device) -> Result<(), String> {
    let name = match device {
        Device::Cpu => "cpu",
        Device::Gpu => "gpu",
    };
    save(&device_path(), name)
}

/// Whether the models stay loaded once no transcription is going on.
pub fn keep_loaded() -> bool {
    std::fs::read_to_string(keep_loaded_path()).is_ok_and(|v| v.trim() == "1")
}

pub fn set_keep_loaded(keep: bool) -> Result<(), String> {
    save(&keep_loaded_path(), if keep { "1" } else { "0" })?;
    let pool = pool();
    if !keep && pool.users == 0 {
        drop_when_idle(pool.generation);
    }
    Ok(())
}

fn save(path: &Path, value: &str) -> Result<(), String> {
    std::fs::create_dir_all(models_dir())
        .and_then(|()| std::fs::write(path, value))
        .map_err(|e| format!("{}: {e}", path.display()))
}

struct Loaded<M> {
    model: Arc<M>,
    /// The device asked for: a change in the settings reloads the model.
    device: Device,
    #[cfg_attr(not(feature = "parakeet-webgpu"), expect(dead_code))]
    on_gpu: bool,
}

struct Pool {
    ctc: Option<(&'static str, Loaded<vv_transcribe::Model>)>,
    #[cfg(feature = "parakeet-webgpu")]
    parakeet: Option<Loaded<vv_transcribe::parakeet::Model>>,
    users: usize,
    /// Bumped by every use: an idle timer started before it does nothing.
    generation: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    ctc: None,
    #[cfg(feature = "parakeet-webgpu")]
    parakeet: None,
    users: 0,
    generation: 0,
});

/// Loads happen under the lock, so concurrent callers wait rather than
/// load a model twice.
fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Held while transcribing: the models stay loaded until the last one
/// is dropped.
pub struct InUse(());

pub fn in_use() -> InUse {
    let mut pool = pool();
    pool.users += 1;
    pool.generation += 1;
    InUse(())
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut pool = pool();
        pool.users -= 1;
        if pool.users == 0 && !keep_loaded() {
            drop_when_idle(pool.generation);
        }
    }
}

fn drop_when_idle(generation: u64) {
    std::thread::spawn(move || {
        std::thread::sleep(IDLE);
        let mut pool = pool();
        if pool.users == 0 && pool.generation == generation && !keep_loaded() {
            pool.ctc = None;
            #[cfg(feature = "parakeet-webgpu")]
            {
                pool.parakeet = None;
            }
        }
    });
}

/// The CTC model of `language`, from its `weights`.
pub(crate) fn ctc(
    weights: &Path,
    language: &'static Language,
) -> Result<Arc<vv_transcribe::Model>, String> {
    let device = device();
    let mut pool = pool();
    if let Some((code, loaded)) = &pool.ctc
        && *code == language.code
        && loaded.device == device
    {
        return Ok(loaded.model.clone());
    }
    pool.ctc = None;
    let gpu = device == Device::Gpu && pool.make_room(vv_transcribe::Model::GPU_BYTES);
    let loaded = load_ctc(weights, language, device, gpu)?;
    let model = loaded.model.clone();
    pool.ctc = Some((language.code, loaded));
    Ok(model)
}

fn load_ctc(
    weights: &Path,
    language: &Language,
    device: Device,
    gpu: bool,
) -> Result<Loaded<vv_transcribe::Model>, String> {
    let load = |on: Device| vv_transcribe::Model::load(weights, language, on);
    let model = if gpu {
        load(Device::Gpu).or_else(|e| {
            eprintln!("[ctc] could not load on the GPU ({e}); running on the CPU");
            load(Device::Cpu)
        })?
    } else {
        load(Device::Cpu)?
    };
    let on_gpu = model.device() == Device::Gpu;
    Ok(Loaded {
        model: Arc::new(model),
        device,
        on_gpu,
    })
}

/// The Parakeet model from `dir`. With `then_ctc`, the CTC model that will
/// place its words: loaded alongside, at once, when both fit on the GPU.
#[cfg(feature = "parakeet-webgpu")]
pub(crate) fn parakeet(
    dir: &Path,
    then_ctc: Option<(&Path, &'static Language)>,
) -> Result<Arc<vv_transcribe::parakeet::Model>, String> {
    use vv_transcribe::parakeet;
    let device = device();
    let mut pool = pool();
    if let Some(loaded) = &pool.parakeet
        && loaded.device == device
    {
        return Ok(loaded.model.clone());
    }
    pool.parakeet = None;
    let ctc_missing = then_ctc.filter(|(_, language)| {
        !pool
            .ctc
            .as_ref()
            .is_some_and(|(code, l)| *code == language.code && l.device == device)
    });
    let both = parakeet::GPU_BYTES + vv_transcribe::Model::GPU_BYTES;
    if device == Device::Gpu
        && let Some((weights, language)) = ctc_missing
        && vv_transcribe::vram::free_bytes().is_some_and(|free| free >= both)
    {
        pool.ctc = None;
        let (model, ctc) = std::thread::scope(|scope| {
            let ctc = scope.spawn(|| load_ctc(weights, language, device, true));
            (load_parakeet(dir, device, true), ctc.join())
        });
        // The CTC model is only a head start: a failure shows when it is used.
        if let Ok(Ok(ctc)) = ctc {
            pool.ctc = Some((language.code, ctc));
        }
        let loaded = model?;
        let model = loaded.model.clone();
        pool.parakeet = Some(loaded);
        return Ok(model);
    }
    let gpu = device == Device::Gpu && pool.make_room(parakeet::GPU_BYTES);
    let loaded = load_parakeet(dir, device, gpu)?;
    let model = loaded.model.clone();
    pool.parakeet = Some(loaded);
    Ok(model)
}

#[cfg(feature = "parakeet-webgpu")]
fn load_parakeet(
    dir: &Path,
    device: Device,
    gpu: bool,
) -> Result<Loaded<vv_transcribe::parakeet::Model>, String> {
    use vv_transcribe::parakeet::Model;
    let (model, on_gpu) = if gpu {
        match Model::load(dir, Device::Gpu) {
            Ok(model) => (model, true),
            Err(e) => {
                eprintln!("[parakeet] could not load on the GPU ({e}); running on the CPU");
                (Model::load(dir, Device::Cpu)?, false)
            }
        }
    } else {
        (Model::load(dir, Device::Cpu)?, false)
    };
    Ok(Loaded {
        model: Arc::new(model),
        device,
        on_gpu,
    })
}

impl Pool {
    /// Whether a model of `bytes` fits on the GPU, after dropping the other
    /// models there if it does not fit beside them. With no word from the
    /// driver it is tried alone.
    #[cfg(feature = "parakeet-webgpu")]
    fn make_room(&mut self, bytes: u64) -> bool {
        let fits = || vv_transcribe::vram::free_bytes().map(|free| free >= bytes);
        if fits() == Some(true) {
            return true;
        }
        if self.ctc.as_ref().is_some_and(|(_, l)| l.on_gpu) {
            self.ctc = None;
        }
        if self.parakeet.as_ref().is_some_and(|l| l.on_gpu) {
            self.parakeet = None;
        }
        let fits = fits().unwrap_or(true);
        if !fits {
            eprintln!("[transcribe] not enough free video memory: running on the CPU");
        }
        fits
    }

    #[cfg(not(feature = "parakeet-webgpu"))]
    fn make_room(&mut self, _bytes: u64) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "tests/transcript_models.rs"]
mod tests;
