//! BrowserOS には画面の取り込み（デスクトップのキャプチャ）が無いので、共有できる画面・窓は
//! 「0 個」で、共有は始められない。共有元の型と、メニューの出し分けは本体（screen.rs）と同じ。
#![allow(dead_code)]

use std::sync::Arc;
use std::sync::atomic::AtomicU32;

use libwebrtc::video_frame::I420Buffer;

use crate::capture::Capture;
use crate::error::{Error, Result};
use crate::video_frame::VideoPicture;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareKind {
    Screen,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareSource {
    pub id: u64,
    pub kind: ShareKind,
    pub title: String,
}

impl ShareSource {
    pub fn label(&self) -> String {
        match (self.kind, self.title.trim()) {
            (ShareKind::Screen, "") => "Entire screen".to_owned(),
            (_, "") => "Window".to_owned(),
            (_, title) => title.to_owned(),
        }
    }
}

pub fn list_share_sources() -> Vec<ShareSource> {
    Vec::new()
}

pub fn share_thumbnail(
    _wanted: &ShareSource,
    _max_width: u32,
    _max_height: u32,
) -> Option<VideoPicture> {
    None
}

/// `ended` runs at most once, when the share stops on its own.
pub fn start_screen_capture(
    _wanted: ShareSource,
    _fps: Arc<AtomicU32>,
    _deliver: impl FnMut(I420Buffer) + Send + 'static,
    _ended: impl FnOnce(Option<String>) + Send + 'static,
) -> Result<Capture> {
    Err(Error::Webrtc("no screen capture on BrowserOS".to_owned()))
}

/// Where the share menu gets its sources. Wayland and macOS use a system dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharePicker {
    List,
    Portal,
}

pub fn share_picker_for(wayland_display: Option<&str>) -> SharePicker {
    share_picker_for_host(cfg!(target_os = "macos"), wayland_display)
}

pub fn share_picker_for_host(macos: bool, wayland_display: Option<&str>) -> SharePicker {
    if macos {
        return SharePicker::Portal;
    }
    match wayland_display {
        Some(value) if !value.is_empty() => SharePicker::Portal,
        _ => SharePicker::List,
    }
}

pub fn current_share_picker() -> SharePicker {
    share_picker_for(std::env::var("WAYLAND_DISPLAY").ok().as_deref())
}

/// Portal menus must not enumerate or thumbnail sources. That would open the dialog early.
pub fn share_sources_for_menu(picker: SharePicker, sources: Vec<ShareSource>) -> Vec<ShareSource> {
    match picker {
        SharePicker::Portal => Vec::new(),
        SharePicker::List => sources,
    }
}

pub use crate::notices::{PORTAL_UNAVAILABLE_NOTICE, SHARE_SOURCE_GONE_NOTICE};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalFollowUp {
    Share(ShareSource),
    Quiet,
    Notice(&'static str),
}
