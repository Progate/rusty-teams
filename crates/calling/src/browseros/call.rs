//! BrowserOS には音声・カメラ・WebRTC が無いので、通話は始められない。
//! 通話の設定・結果の型と、他の crate が使う名前だけを残し、通話を始める関数は
//! エラーを返す（本体は call/）。

#![allow(dead_code)]

use std::path::PathBuf;
use std::time::Duration;

use chatsvc::TrouterCallback;
use session::Session;
use tokio::sync::mpsc;

use crate::audio_io::AudioMode;
use crate::control::CallControl;
use crate::devices::DeviceChoice;
use crate::engine::{CallEngine, EngineConfig};
use crate::error::{Error, Result};
use crate::mic_processing::MicSettings;
use crate::push::CallNotification;
use crate::relay::DEFAULT_RELAY_HOST;
use crate::signaling::{Attached, Callee, MeetingTarget, Participant, TenantRouting};
use crate::timeline::TimelineEntry;
use crate::trouter_events::{CallEnd, CallbackLinks};
use crate::video_send::VideoMode;

const RECONNECT_WINDOW: Duration = Duration::from_secs(30);
const DEFAULT_KEEP_ALIVE_SECONDS: u64 = 2700;
const MIN_KEEP_ALIVE_SECONDS: u64 = 60;
const KEEP_ALIVE_FRACTION: f64 = 0.9;
pub const DATA_CHANNEL_ENV: &str = "CALLING_DATA_CHANNEL";

#[derive(Debug, Clone)]
pub struct CallOptions {
    pub hold_after_connected: Option<Duration>,
    pub hard_limit: Option<Duration>,
    pub reconnect_window: Duration,
    pub audio: AudioMode,
    pub video: VideoMode,
    pub camera: DeviceChoice,
    pub tone_hz: f32,
    pub input: DeviceChoice,
    pub output: DeviceChoice,
    pub relay_host: String,
    pub routing: TenantRouting,
    pub record_remote: bool,
    pub wav_path: Option<PathBuf>,
    pub sdp_dump_dir: Option<PathBuf>,
    pub trace: bool,
    pub data_channel: bool,
    pub concurrent: bool,
    pub start_camera: bool,
    pub mic: MicSettings,
}

impl Default for CallOptions {
    fn default() -> Self {
        CallOptions {
            hold_after_connected: None,
            hard_limit: None,
            reconnect_window: RECONNECT_WINDOW,
            audio: AudioMode::from_env(),
            video: VideoMode::from_env(),
            camera: DeviceChoice::SystemDefault,
            tone_hz: 440.0,
            input: DeviceChoice::SystemDefault,
            output: DeviceChoice::SystemDefault,
            relay_host: DEFAULT_RELAY_HOST.to_owned(),
            routing: TenantRouting::default(),
            record_remote: false,
            wav_path: None,
            sdp_dump_dir: None,
            trace: std::env::var_os(crate::engine::TRACE_ENV).is_some(),
            data_channel: data_channel_from_env(),
            concurrent: false,
            start_camera: false,
            mic: MicSettings::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AudioSecond {
    pub second: u32,
    pub packets: u64,
    pub bytes: u64,
    pub audio_level: f64,
    pub decoded_rms: f32,
    pub tone_ratio: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct VideoReport {
    pub inbound_packets: u64,
    pub inbound_frames_decoded: u64,
    pub inbound_width: u32,
    pub inbound_height: u32,
    pub frames_received: u64,
    pub frames_published: u64,
    pub outbound_packets: u64,
    pub outbound_frames_encoded: u64,
    pub outbound_width: u32,
    pub outbound_height: u32,
    pub remote_reports: u64,
    pub remote_round_trip_ms: f64,
}

#[derive(Debug, Clone, Default)]
pub struct CallReport {
    pub timeline: Vec<TimelineEntry>,
    pub ice_connected_ms: Option<u128>,
    pub peer_connected_ms: Option<u128>,
    pub selected_pair: Option<String>,
    pub tls_version: String,
    pub dtls_cipher: String,
    pub srtp_cipher: String,
    pub inbound_packets: u64,
    pub inbound_bytes: u64,
    pub outbound_packets: u64,
    pub video: VideoReport,
    pub own_streams: Vec<String>,
    pub seconds_with_inbound_audio: u32,
    pub seconds: Vec<AudioSecond>,
    pub end: Option<CallEnd>,
    pub left_cleanly: bool,
    pub recorded_samples: usize,
}

#[derive(Debug, Clone)]
pub enum CallSpec {
    Echo,
    People {
        callees: Vec<Callee>,
        thread_id: String,
    },
    Meeting(MeetingTarget),
}

pub(crate) struct IncomingCall {
    pub accept: AcceptMode,
    pub notification: CallNotification,
    pub attached: Attached,
    pub links: CallbackLinks,
    pub participant: Participant,
    pub callbacks: mpsc::UnboundedReceiver<TrouterCallback>,
}

pub(crate) enum Plan {
    Outgoing(CallSpec),
    Incoming(Box<IncomingCall>),
}

fn data_channel_from_env() -> bool {
    !matches!(
        std::env::var(DATA_CHANNEL_ENV).ok().as_deref(),
        Some("0" | "off")
    )
}

pub fn keep_alive_period(seconds: Option<u64>) -> Duration {
    let seconds = seconds
        .unwrap_or(DEFAULT_KEEP_ALIVE_SECONDS)
        .max(MIN_KEEP_ALIVE_SECONDS);
    Duration::from_secs_f64(seconds as f64 * KEEP_ALIVE_FRACTION)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptMode {
    Audio,
    Video,
}

/// Places the Echo test call on its own non-ringable Trouter instance; the app uses a shared engine instead.
pub async fn run_test_call(
    session: &Session,
    poll_session: &Session,
    options: CallOptions,
    control: CallControl,
) -> Result<CallReport> {
    let config = EngineConfig {
        ringable: false,
        routing: options.routing.clone(),
        relay_host: options.relay_host.clone(),
        trace: options.trace,
        dump_dir: None,
        instance: chatsvc::InstanceNames {
            global: "__testCallTrouter".into(),
            binding: "__testCallRealtime".into(),
            endpoint_storage_key: "__testCallEpid".into(),
        },
    };
    let (engine, _events) =
        CallEngine::start(session.clone(), poll_session.clone(), config).await?;
    let report = engine
        .run(Plan::Outgoing(CallSpec::Echo), options, control)
        .await;
    engine.stop().await;
    report
}


impl CallEngine {
    /// BrowserOS では通話の媒体が使えないので、始めずにエラーで返す。
    pub(crate) async fn run(
        &self,
        _plan: Plan,
        _options: CallOptions,
        _control: CallControl,
    ) -> Result<CallReport> {
        Err(Error::Webrtc("calls are not available on BrowserOS".to_owned()))
    }
}
