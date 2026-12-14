// BrowserOS には libwebrtc（C++）も web-sys も無い。calling が映像の加工（背景ぼかし・
// 合成・縮小）に使う I420Buffer と色変換だけを、純粋な Rust で持つ（browseros/）。
// 通話そのもの（PeerConnection など）はここに無く、calling 側で「使えない」を返す。
// 他の target では従来どおり lib_native.rs（上流の lib.rs そのまま）を使う。

#[cfg(target_vendor = "browseros")]
mod browseros;
#[cfg(target_vendor = "browseros")]
pub use browseros::*;

#[cfg(not(target_vendor = "browseros"))]
include!("lib_native.rs");
