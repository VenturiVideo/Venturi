//! ONNX Runtime, shared by the models that run on the GPU.

use std::sync::OnceLock;

use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::SessionBuilder;

/// ort allows only one environment per process, so it is built once, with
/// no execution providers: each session registers its own.
static ENV: OnceLock<Result<Environment, String>> = OnceLock::new();

fn environment() -> Result<&'static Environment, String> {
    ENV.get_or_init(build_environment)
        .as_ref()
        .map_err(Clone::clone)
}

#[cfg(feature = "parakeet-cuda")]
fn build_environment() -> Result<Environment, String> {
    ort::init().build().map_err(|e| e.to_string())
}

/// Loaded here and not linked: ort's prebuilt static library needs BMI2
/// before `main`, and the app would not start on older CPUs.
#[cfg(feature = "parakeet-webgpu")]
fn build_environment() -> Result<Environment, String> {
    ort::init_from(webgpu::library("onnxruntime")?)
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())
}

/// A session builder, on the GPU backend the crate was built with if `gpu`.
pub(crate) fn builder(gpu: bool) -> Result<SessionBuilder, String> {
    let env = environment()?;
    // Every session has a thread per core: spinning between the decoder's
    // tiny steps, they would keep the whole CPU busy for nothing.
    let builder = Session::builder(env)
        .and_then(|b| Ok(b.with_intra_op_spinning(false)?))
        .map_err(|e| e.to_string())?;
    if !gpu {
        return Ok(builder);
    }
    #[cfg(feature = "parakeet-webgpu")]
    let builder = builder.with_devices([webgpu::device(env)?], None);
    #[cfg(feature = "parakeet-cuda")]
    let builder =
        builder.with_execution_providers([ort::ep::CUDA::default().build().error_on_failure()]);
    builder.map_err(|e| e.to_string())
}

#[cfg(feature = "parakeet-webgpu")]
mod webgpu {
    use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use ort::device::Device;
    use ort::environment::Environment;

    /// Any of the plugin's devices will do: it ignores which one it gets
    /// and picks the most powerful GPU itself.
    pub fn device(env: &Environment) -> Result<Device<'_>, String> {
        static PLUGIN: OnceLock<Result<(), String>> = OnceLock::new();
        PLUGIN
            .get_or_init(|| {
                env.register_ep_library("webgpu", library("onnxruntime_providers_webgpu")?)
                    .map_err(|e| e.to_string())
            })
            .clone()?;
        env.devices()
            .find(|d| d.ep().is_ok_and(|ep| ep == "WebGpuExecutionProvider"))
            .ok_or_else(|| "no WebGPU device".into())
    }

    pub fn library(name: &str) -> Result<PathBuf, String> {
        let dir = match std::env::var_os("VV_ORT_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => default_dir(&std::env::current_exe().map_err(|e| e.to_string())?),
        };
        library_in(&dir, name)
    }

    /// `../lib/venturi`: the layout of the installs and, for `target/lib`,
    /// of the cargo builds, whose examples and tests are a folder deeper.
    pub fn default_dir(exe: &Path) -> PathBuf {
        let mut dir = exe.parent().unwrap_or(Path::new("."));
        if dir.ends_with("examples") || dir.ends_with("deps") {
            dir = dir.parent().unwrap_or(dir);
        }
        dir.join("../lib/venturi")
    }

    pub fn library_in(dir: &Path, name: &str) -> Result<PathBuf, String> {
        let path = dir.join(format!("{DLL_PREFIX}{name}{DLL_SUFFIX}"));
        if path.is_file() {
            Ok(path)
        } else {
            Err(format!("{} is missing", path.display()))
        }
    }
}

#[cfg(all(test, feature = "parakeet-webgpu"))]
#[path = "tests/runtime.rs"]
mod tests;
