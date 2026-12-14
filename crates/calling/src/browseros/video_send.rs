//! BrowserOS には映像の送り口（エンコーダー）が無いので、送信の本体（LocalVideo）は持たない。
//! 自分の映像を画面に出す LocalSink と、選ぶ種類（VideoMode）だけ残す。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use libwebrtc::video_frame::{I420Buffer, VideoBuffer as _, VideoFrame, VideoRotation};
use libwebrtc::video_source::native::NativeVideoSource;

use crate::blur::BlurSettings;
use crate::standout::StandoutOverlay;
use crate::video_frame::{FrameGate, PERSON_FPS, SCREEN_FPS, VideoHub, VideoKey, picture_from_i420};

pub const VIDEO_MODE_ENV: &str = "CALLING_VIDEO";
pub const SCREEN_SHARE_FPS: u32 = 15;
pub const MOTION_SHARE_FPS: u32 = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoMode {
    #[default]
    Platform,
    Pattern,
    Off,
}

impl VideoMode {
    pub fn from_env() -> Self {
        Self::parse(std::env::var(VIDEO_MODE_ENV).ok().as_deref())
    }

    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::to_ascii_lowercase).as_deref() {
            Some("pattern") => VideoMode::Pattern,
            Some("off") => VideoMode::Off,
            _ => VideoMode::Platform,
        }
    }
}

/// Where a captured frame goes: the encoder source and, for the self view, the UI hub.
pub struct LocalSink {
    source: NativeVideoSource,
    self_view: Option<(Arc<VideoHub>, VideoKey, FrameGate)>,
    mirror: Option<Arc<BlurSettings>>,
    standout: Option<StandoutOverlay>,
    frame_size: Option<Arc<AtomicU64>>,
}

impl LocalSink {
    pub fn new(source: NativeVideoSource, hub: Option<(Arc<VideoHub>, VideoKey)>) -> Self {
        let self_view = hub.map(|(hub, key)| {
            let fps = if matches!(key, VideoKey::LocalScreen) {
                SCREEN_FPS
            } else {
                PERSON_FPS
            };
            (hub, key, FrameGate::new(fps))
        });
        LocalSink {
            source,
            self_view,
            mirror: None,
            standout: None,
            frame_size: None,
        }
    }

    pub fn reporting_size(mut self, frame_size: Arc<AtomicU64>) -> Self {
        self.frame_size = Some(frame_size);
        self
    }

    pub fn mirrored_by(mut self, settings: Arc<BlurSettings>) -> Self {
        self.mirror = Some(settings);
        self
    }

    pub fn with_standout(mut self, settings: Arc<BlurSettings>) -> Self {
        self.standout = Some(StandoutOverlay::new(settings));
        self
    }

    pub fn push(&mut self, buffer: I420Buffer) {
        let buffer = match &mut self.standout {
            Some(overlay) => overlay.apply(buffer),
            None => buffer,
        };
        if let Some(frame_size) = &self.frame_size {
            frame_size.store(
                pack_size(buffer.width(), buffer.height()),
                Ordering::Relaxed,
            );
        }
        let mut frame = VideoFrame::new(VideoRotation::VideoRotation0, buffer);
        frame.timestamp_us = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_micros() as i64);
        self.source.capture_frame(&frame);
        let Some((hub, key, gate)) = &mut self.self_view else {
            return;
        };
        if gate.admit(Instant::now())
            && let Some(mut picture) = picture_from_i420(frame.buffer, key.max_width())
        {
            if self
                .mirror
                .as_ref()
                .is_some_and(|settings| settings.effects().mirror)
            {
                picture.flip_horizontally();
            }
            hub.publish(key.clone(), picture);
        }
    }
}

fn pack_size(width: u32, height: u32) -> u64 {
    (u64::from(width) << 32) | u64::from(height)
}
