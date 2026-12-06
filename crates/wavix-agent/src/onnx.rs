//! ONNX Runtime, shared by the model adapters (one environment per process).

use std::sync::OnceLock;

pub(crate) fn environment() -> anyhow::Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<Result<ort::environment::Environment, String>> = OnceLock::new();
    ENV.get_or_init(|| ort::init().build().map_err(|e| e.to_string()))
        .as_ref()
        .map_err(|e| anyhow::anyhow!("onnx runtime: {e}"))
}

pub(crate) fn ort_err(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("onnx runtime: {e}")
}
