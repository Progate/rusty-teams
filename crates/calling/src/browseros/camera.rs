//! BrowserOS にはカメラが無いので、カメラは「0 台」で、映像の取り込みは始められない。
//! 保存した選択の読み替えなど、機器に触れない部分は本体（camera.rs）と同じ。
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use libwebrtc::native::yuv_helper::abgr_to_i420;
use libwebrtc::video_frame::I420Buffer;

use crate::blur::BlurSettings;
use crate::capture::Capture;
use crate::devices::{DeviceChoice, DeviceEntry};
use crate::error::{Error, Result};
use crate::video_quality::VideoQuality;

const BYTES_PER_PIXEL: u32 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraDevice {
    pub key: String,
    pub name: String,
}

/// Shared capture counters for call-report stats (format + fps + decode time).
#[derive(Debug, Default)]
pub struct CameraCaptureStats {
    format: std::sync::Mutex<String>,
    started: std::sync::Mutex<Option<Instant>>,
    frames: AtomicU64,
    decode_ns: AtomicU64,
}

impl CameraCaptureStats {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn set_format(&self, label: impl Into<String>) {
        if let Ok(mut slot) = self.format.lock() {
            *slot = label.into();
        }
        if let Ok(mut started) = self.started.lock() {
            *started = Some(Instant::now());
        }
        self.frames.store(0, Ordering::Relaxed);
        self.decode_ns.store(0, Ordering::Relaxed);
    }

    /// A failed open must not leave the previous camera's format in the report.
    pub fn reset(&self) {
        if let Ok(mut slot) = self.format.lock() {
            slot.clear();
        }
        if let Ok(mut started) = self.started.lock() {
            *started = None;
        }
        self.frames.store(0, Ordering::Relaxed);
        self.decode_ns.store(0, Ordering::Relaxed);
    }

    fn note_frame(&self, decode: Duration) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.decode_ns
            .fetch_add(decode.as_nanos() as u64, Ordering::Relaxed);
    }

    pub fn format_label(&self) -> String {
        self.format
            .lock()
            .map(|label| label.clone())
            .unwrap_or_default()
    }

    pub fn summary(&self) -> Option<String> {
        let label = self.format_label();
        if label.is_empty() {
            return None;
        }
        let frames = self.frames.swap(0, Ordering::Relaxed);
        let decode_ns = self.decode_ns.swap(0, Ordering::Relaxed);
        let decode_ms = if frames == 0 {
            0.0
        } else {
            (decode_ns as f64 / frames as f64) / 1_000_000.0
        };
        let fps = self
            .started
            .lock()
            .ok()
            .and_then(|mut started| started.replace(Instant::now()))
            .map(|started| {
                let seconds = started.elapsed().as_secs_f64().max(0.001);
                frames as f64 / seconds
            })
            .unwrap_or(0.0);
        Some(format!(
            " camera={label} capture={fps:.1}fps decode={decode_ms:.1}ms"
        ))
    }
}


pub fn list_cameras() -> Vec<CameraDevice> {
    Vec::new()
}

#[allow(clippy::too_many_arguments)]
pub fn start_camera(
    _choice: &DeviceChoice,
    _quality: VideoQuality,
    _blur: Arc<BlurSettings>,
    _stats: Arc<CameraCaptureStats>,
    _on_opened: impl FnOnce(String) + Send + 'static,
    _deliver: impl FnMut(I420Buffer) + Send + 'static,
    _failed: impl FnOnce(String) + Send + 'static,
    _checked: impl FnOnce(CameraCheck) + Send + 'static,
) -> Result<Capture> {
    Err(Error::Webrtc("no camera on BrowserOS".to_owned()))
}

/// A list index as older saves hold it ("0", "1"), and as Linux keys are.
/// A longer number is a device id, never an index.
fn legacy_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 3 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    key.parse().ok()
}

/// A saved list index becomes the stable key of the camera at that index,
/// so the pickers find it and a new camera cannot shift it. Lists whose keys
/// are indices themselves (Linux) are left alone.
pub fn migrated_camera_choice(
    choice: &DeviceChoice,
    cameras: &[CameraDevice],
) -> Option<DeviceChoice> {
    let DeviceChoice::Device(key) = choice else {
        return None;
    };
    if cameras.iter().any(|camera| &camera.key == key) {
        return None;
    }
    let camera = cameras.get(legacy_index(key)? as usize)?;
    (legacy_index(&camera.key).is_none()).then(|| DeviceChoice::Device(camera.key.clone()))
}

/// The call report line for a saved camera that is not present. It names
/// no device.
pub const MISSING_CAMERA_DETAIL: &str = "saved camera not present, using the default camera";

fn camera_listed(cameras: &[CameraDevice], key: &str) -> bool {
    let named = |camera: &CameraDevice| {
        if cfg!(windows) {
            camera.key.eq_ignore_ascii_case(key) || camera.name.eq_ignore_ascii_case(key)
        } else {
            camera.key == key
        }
    };
    if cameras.iter().any(named) {
        return true;
    }
    // An old save holds the list position; it counts where the keys are not
    // positions themselves (Linux keys are node numbers).
    legacy_index(key)
        .and_then(|position| cameras.get(position as usize))
        .is_some_and(|camera| legacy_index(&camera.key).is_none())
}

/// The camera to open for a saved choice. A saved camera that is not listed
/// is the default camera, without a message, as for microphones. The saved
/// key itself stays, so the camera is used again once it is back. An empty
/// list means the cameras could not be listed, so the choice is kept.
pub fn camera_present_or_default(cameras: &[CameraDevice], choice: &DeviceChoice) -> DeviceChoice {
    match choice {
        DeviceChoice::Device(key) if !cameras.is_empty() && !camera_listed(cameras, key) => {
            DeviceChoice::SystemDefault
        }
        _ => choice.clone(),
    }
}

/// Whether the call report gets the missing camera line: once per change.
/// `reported` holds the choice last named as missing; a camera that is
/// present again, or another choice, clears it.
pub fn missing_camera_changed(
    reported: &mut Option<DeviceChoice>,
    choice: &DeviceChoice,
    missing: bool,
) -> bool {
    if !missing {
        *reported = None;
        return false;
    }
    if reported.as_ref() == Some(choice) {
        return false;
    }
    *reported = Some(choice.clone());
    true
}

/// Whether picking `wanted` needs a restart of the capture that opened
/// `running`: the camera it resolved to, `None` while it is still listing.
/// Resolving to the same camera keeps it, so a missing camera while the
/// default camera runs does not restart the default camera, as for
/// microphones (`input_switch`).
pub fn camera_restart_needed(
    cameras: &[CameraDevice],
    running: Option<&DeviceChoice>,
    wanted: &DeviceChoice,
) -> bool {
    running != Some(&camera_present_or_default(cameras, wanted))
}

/// What the capture thread found before opening: whether the saved camera
/// was missing so the default camera opens, and the camera list it saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CameraCheck {
    pub saved_missing: bool,
    pub cameras: Vec<CameraDevice>,
}

pub fn i420_from_rgba(rgba: &[u8], width: u32, height: u32) -> I420Buffer {
    let mut buffer = I420Buffer::new(width, height);
    let (stride_y, stride_u, stride_v) = buffer.strides();
    let (plane_y, plane_u, plane_v) = buffer.data_mut();
    abgr_to_i420(
        rgba,
        width * BYTES_PER_PIXEL,
        plane_y,
        stride_y,
        plane_u,
        stride_u,
        plane_v,
        stride_v,
        width as i32,
        height as i32,
    );
    buffer
}

pub const DEFAULT_CAMERA_LABEL: &str = "Default camera";

/// Error text for the notice and the call report. Errors can carry the
/// device id; reports name a camera only by its format, so every id in
/// `ids` is masked.
pub fn failure_detail(reason: &str, ids: &[String]) -> String {
    ids.iter()
        .map(|id| id.trim())
        .filter(|id| !id.is_empty())
        .fold(reason.to_owned(), |text, id| text.replace(id, "<camera>"))
}

pub fn camera_entries(cameras: &[CameraDevice]) -> Vec<DeviceEntry> {
    let default_entry = DeviceEntry {
        choice: DeviceChoice::SystemDefault,
        label: DEFAULT_CAMERA_LABEL.to_owned(),
    };
    let named = cameras
        .iter()
        .filter(|camera| !camera.name.trim().is_empty())
        .map(|camera| DeviceEntry {
            choice: DeviceChoice::Device(camera.key.clone()),
            label: camera.name.clone(),
        });
    std::iter::once(default_entry).chain(named).collect()
}

