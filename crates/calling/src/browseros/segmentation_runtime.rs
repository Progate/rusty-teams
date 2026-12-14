//! BrowserOS には ONNX の実行環境（ort・tract）が無いので、人物の切り抜きの推論は動かさない。
//! 動かす道具が無いことは、これまでと同じ「実行環境が読み込めない」として返す。

use super::model::ModelSpec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Cpu { threads: usize },
    Gpu,
}

pub trait Runner: Send {
    fn run(&mut self, input: Vec<f32>) -> std::result::Result<Vec<f32>, String>;
}

/// ort の Environment の代わり。作られることは無い。
pub struct Environment(());

pub fn environment() -> Option<&'static Environment> {
    None
}

pub fn gpu_available() -> bool {
    false
}

pub fn runner(_spec: &ModelSpec, _device: Device) -> std::result::Result<Box<dyn Runner>, String> {
    Err("no inference runtime on BrowserOS".to_owned())
}
