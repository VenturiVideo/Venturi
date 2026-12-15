//! ONNX Runtime, shared by the models that run on the GPU.

use std::sync::OnceLock;

use ort::session::Session;
use ort::session::builder::SessionBuilder;

/// ort allows only one environment per process, so it is built once, with
/// no execution providers: each session registers its own.
static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();

fn environment() -> Result<&'static ort::environment::Environment, String> {
    ENV.get_or_init(|| ort::init().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

/// A session builder, on the GPU backend the crate was built with if `gpu`.
pub(crate) fn builder(gpu: bool) -> Result<SessionBuilder, String> {
    let mut builder = Session::builder(environment()?).map_err(|e| e.to_string())?;
    if gpu {
        #[cfg(feature = "parakeet-webgpu")]
        let ep = ort::ep::WebGPU::default().build().error_on_failure();
        #[cfg(feature = "parakeet-cuda")]
        let ep = ort::ep::CUDA::default().build().error_on_failure();
        builder = builder
            .with_execution_providers([ep])
            .map_err(|e| e.to_string())?;
    }
    Ok(builder)
}
