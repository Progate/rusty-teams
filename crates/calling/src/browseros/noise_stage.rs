//! BrowserOS には音声の入り口も推論の道具（DeepFilterNet）も無いので、ノイズ抑制は何もしない。

use crate::mic_processing::MicSettings;

pub fn prepare() {}

pub fn is_ready() -> bool {
    false
}

pub fn apply_for_outgoing(_settings: MicSettings, _device_track_outgoing: bool) {}

pub fn overloaded() -> bool {
    false
}

pub fn clear() {}
