//! BrowserOS には映像の受け口（デコーダー）が無いので、受信の本体は持たない。
//! 受け取りの数え方（VideoCounters）と、受け口を回す関数（何も受け取らずに終わる）だけ残す。

use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use libwebrtc::video_track::RtcVideoTrack;
use tokio::task::JoinHandle;

use crate::video_frame::VideoHub;
use crate::video_layout::VideoRouter;

#[derive(Default)]
pub struct VideoCounters {
    pub received: AtomicU64,
    pub published: AtomicU64,
}

pub fn spawn_video_pump(
    _track: RtcVideoTrack,
    _mid: String,
    _router: VideoRouter,
    _hub: Arc<VideoHub>,
    _counters: Arc<VideoCounters>,
) -> JoinHandle<()> {
    tokio::spawn(async {})
}
