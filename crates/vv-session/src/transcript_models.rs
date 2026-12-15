//! The transcription models in memory: loaded on first use, shared by the
//! transcriptions going on, and on the GPU only as many as fit. Once none
//! is going on they are dropped after a while, unless the user keeps them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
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
    save(&device_path(), name)?;
    // Off the caller's thread: a load holds the pool for seconds.
    std::thread::spawn(|| {
        let device = self::device();
        let mut pool = pool();
        if pool.ctc.as_ref().is_some_and(|l| l.key.1 != device) {
            pool.ctc = None;
        }
        #[cfg(feature = "parakeet-webgpu")]
        if pool.parakeet.as_ref().is_some_and(|l| l.key.1 != device) {
            pool.parakeet = None;
        }
    });
    Ok(())
}

/// Whether the models stay loaded once no transcription is going on.
pub fn keep_loaded() -> bool {
    std::fs::read_to_string(keep_loaded_path()).is_ok_and(|v| v.trim() == "1")
}

pub fn set_keep_loaded(keep: bool) -> Result<(), String> {
    save(&keep_loaded_path(), if keep { "1" } else { "0" })?;
    if !keep {
        // Off the caller's thread: a load holds the pool for seconds.
        std::thread::spawn(|| {
            let pool = pool();
            if pool.users == 0 {
                drop_when_idle(pool.generation);
            }
        });
    }
    Ok(())
}

fn save(path: &Path, value: &str) -> Result<(), String> {
    std::fs::create_dir_all(models_dir())
        .and_then(|()| std::fs::write(path, value))
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// The language of a CTC model (empty for Parakeet) and the device asked
/// for: a change in the settings reloads the model.
type Key = (&'static str, Device);

struct Loaded<M> {
    model: Arc<M>,
    key: Key,
    on_gpu: bool,
    batch: u64,
}

/// A model handed out, found again while a transcription still holds it,
/// even once its slot went to another model.
struct Live<M> {
    model: Weak<M>,
    key: Key,
    on_gpu: bool,
    batch: u64,
}

struct Pool {
    ctc: Option<Loaded<vv_transcribe::Model>>,
    live_ctc: Vec<Live<vv_transcribe::Model>>,
    #[cfg(feature = "parakeet-webgpu")]
    parakeet: Option<Loaded<vv_transcribe::parakeet::Model>>,
    #[cfg(feature = "parakeet-webgpu")]
    live_parakeet: Vec<Live<vv_transcribe::parakeet::Model>>,
    users: usize,
    /// Bumped by every use: an idle timer started before it does nothing.
    generation: u64,
    /// Bumped when work starts with none going on.
    batch: u64,
}

static POOL: Mutex<Pool> = Mutex::new(Pool {
    ctc: None,
    live_ctc: Vec::new(),
    #[cfg(feature = "parakeet-webgpu")]
    parakeet: None,
    #[cfg(feature = "parakeet-webgpu")]
    live_parakeet: Vec::new(),
    users: 0,
    generation: 0,
    batch: 0,
});

/// Loads happen under the lock, so concurrent callers wait rather than
/// load a model twice.
fn pool() -> MutexGuard<'static, Pool> {
    POOL.lock().unwrap_or_else(|e| e.into_inner())
}

/// The model under `key` in `slot` or still held by a transcription. One
/// that fell back to the CPU serves only its own batch: the next tries
/// the GPU again.
fn find<M>(
    slot: &Option<Loaded<M>>,
    live: &mut Vec<Live<M>>,
    key: Key,
    batch: u64,
) -> Option<Loaded<M>> {
    live.retain(|l| l.model.strong_count() > 0);
    let usable =
        |k: Key, on_gpu: bool, b: u64| k == key && (on_gpu || k.1 == Device::Cpu || b == batch);
    if let Some(l) = slot
        && usable(l.key, l.on_gpu, l.batch)
    {
        return Some(Loaded {
            model: l.model.clone(),
            ..*l
        });
    }
    live.iter()
        .filter(|l| usable(l.key, l.on_gpu, l.batch))
        .find_map(|l| {
            Some(Loaded {
                model: l.model.upgrade()?,
                key: l.key,
                on_gpu: l.on_gpu,
                batch: l.batch,
            })
        })
}

fn remember<M>(live: &mut Vec<Live<M>>, loaded: &Loaded<M>) {
    live.push(Live {
        model: Arc::downgrade(&loaded.model),
        key: loaded.key,
        on_gpu: loaded.on_gpu,
        batch: loaded.batch,
    });
}

/// Held while transcribing: the models stay loaded until the last one
/// is dropped.
pub struct InUse(());

pub fn in_use() -> InUse {
    let mut pool = pool();
    if pool.users == 0 {
        pool.batch += 1;
    }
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
    let mut guard = pool();
    let pool = &mut *guard;
    let (key, batch) = ((language.code, device), pool.batch);
    if let Some(found) = find(&pool.ctc, &mut pool.live_ctc, key, batch) {
        let model = found.model.clone();
        pool.ctc = Some(found);
        return Ok(model);
    }
    pool.ctc = None;
    let gpu = device == Device::Gpu && pool.make_room(vv_transcribe::Model::GPU_BYTES);
    let loaded = load_ctc(weights, language, key, gpu, batch)?;
    Ok(pool.keep_ctc(loaded))
}

/// The CTC model of `language` on the CPU, in place of one that failed on
/// the GPU, for the rest of the batch.
pub(crate) fn ctc_on_cpu(
    weights: &Path,
    language: &'static Language,
) -> Result<Arc<vv_transcribe::Model>, String> {
    let mut pool = pool();
    let (key, batch) = ((language.code, device()), pool.batch);
    pool.ctc = None;
    pool.live_ctc.retain(|l| l.key != key);
    let loaded = load_ctc(weights, language, key, false, batch)?;
    Ok(pool.keep_ctc(loaded))
}

fn load_ctc(
    weights: &Path,
    language: &Language,
    key: Key,
    gpu: bool,
    batch: u64,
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
        key,
        on_gpu,
        batch,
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
    let mut guard = pool();
    let pool = &mut *guard;
    let (key, batch) = (("", device), pool.batch);
    if let Some(found) = find(&pool.parakeet, &mut pool.live_parakeet, key, batch) {
        let model = found.model.clone();
        pool.parakeet = Some(found);
        return Ok(model);
    }
    pool.parakeet = None;
    let ctc_missing = then_ctc.filter(|(_, language)| {
        find(
            &pool.ctc,
            &mut pool.live_ctc,
            (language.code, device),
            batch,
        )
        .is_none()
    });
    let both = parakeet::GPU_BYTES + vv_transcribe::Model::GPU_BYTES;
    if device == Device::Gpu
        && let Some((weights, language)) = ctc_missing
        && vv_transcribe::vram::free_bytes().is_some_and(|free| free >= both)
    {
        pool.ctc = None;
        let ctc_key = (language.code, device);
        let (model, ctc) = std::thread::scope(|scope| {
            let ctc = scope.spawn(|| load_ctc(weights, language, ctc_key, true, batch));
            (load_parakeet(dir, key, true, batch), ctc.join())
        });
        // The CTC model is only a head start: a failure shows when it is used.
        if let Ok(Ok(ctc)) = ctc {
            pool.keep_ctc(ctc);
        }
        return Ok(pool.keep_parakeet(model?));
    }
    let gpu = device == Device::Gpu && pool.make_room(parakeet::GPU_BYTES);
    let loaded = load_parakeet(dir, key, gpu, batch)?;
    Ok(pool.keep_parakeet(loaded))
}

#[cfg(feature = "parakeet-webgpu")]
fn load_parakeet(
    dir: &Path,
    key: Key,
    gpu: bool,
    batch: u64,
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
        key,
        on_gpu,
        batch,
    })
}

impl Pool {
    fn keep_ctc(&mut self, loaded: Loaded<vv_transcribe::Model>) -> Arc<vv_transcribe::Model> {
        remember(&mut self.live_ctc, &loaded);
        let model = loaded.model.clone();
        self.ctc = Some(loaded);
        model
    }

    #[cfg(feature = "parakeet-webgpu")]
    fn keep_parakeet(
        &mut self,
        loaded: Loaded<vv_transcribe::parakeet::Model>,
    ) -> Arc<vv_transcribe::parakeet::Model> {
        remember(&mut self.live_parakeet, &loaded);
        let model = loaded.model.clone();
        self.parakeet = Some(loaded);
        model
    }

    /// Whether a model of `bytes` fits on the GPU, after dropping the other
    /// models there if it does not fit beside them. With no word from the
    /// driver it is tried alone.
    #[cfg(feature = "parakeet-webgpu")]
    fn make_room(&mut self, bytes: u64) -> bool {
        let fits = || vv_transcribe::vram::free_bytes().map(|free| free >= bytes);
        if fits() == Some(true) {
            return true;
        }
        if self.ctc.as_ref().is_some_and(|l| l.on_gpu) {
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
