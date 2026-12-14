mod cosmic_text_system;
// BrowserOS には GPU の口が無いので、wgpu で描く部分を外し、文字の組版だけを出す
#[cfg(not(target_vendor = "browseros"))]
mod wgpu_atlas;
#[cfg(not(target_vendor = "browseros"))]
mod wgpu_context;
#[cfg(not(target_vendor = "browseros"))]
mod wgpu_renderer;

pub use cosmic_text_system::*;
#[cfg(not(target_vendor = "browseros"))]
pub use wgpu;
#[cfg(not(target_vendor = "browseros"))]
pub use wgpu_atlas::*;
#[cfg(not(target_vendor = "browseros"))]
pub use wgpu_context::*;
#[cfg(all(
    not(target_family = "wasm"),
    any(test, feature = "bench-support", feature = "test-support")
))]
pub use wgpu_renderer::WgpuHeadlessRenderer;
#[cfg(not(target_vendor = "browseros"))]
pub use wgpu_renderer::{GpuContext, WgpuRenderer, WgpuSurfaceConfig};
