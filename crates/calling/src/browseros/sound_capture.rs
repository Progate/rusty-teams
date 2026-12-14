//! BrowserOS には音声機器（マイク・出力の取り込み）が無いので、取り込みは始められない。

use crate::capture::Capture;
use crate::devices::DeviceChoice;
use crate::error::{Error, Result};
use crate::pcm::{Downmix, SampleQueue};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopbackKind {
    ProcessExclude,
    WholeEndpoint,
    Monitor,
    Synthetic,
}

impl LoopbackKind {
    pub fn excludes_own_playback(self) -> bool {
        matches!(self, LoopbackKind::ProcessExclude | LoopbackKind::Synthetic)
    }
}

pub struct LoopbackStart {
    pub capture: Capture,
    pub kind: LoopbackKind,
    pub warning: Option<String>,
}

pub fn capture_name_matches(device_name: &str, target: &str) -> bool {
    if target.is_empty() {
        return false;
    }
    let device = device_name.to_ascii_lowercase();
    let wanted = target.to_ascii_lowercase();
    device.contains(&wanted) || wanted.contains(&device)
}

pub struct MicrophoneStart {
    pub capture: Capture,
    pub source: String,
}

fn unavailable() -> Error {
    Error::Audio("no audio devices on BrowserOS".to_owned())
}

pub fn start_microphone(
    _choice: &DeviceChoice,
    _label: Option<&str>,
    _queue: SampleQueue,
    _downmix: Downmix,
) -> Result<MicrophoneStart> {
    Err(unavailable())
}

pub fn start_loopback(_queue: SampleQueue) -> Result<LoopbackStart> {
    Err(unavailable())
}
