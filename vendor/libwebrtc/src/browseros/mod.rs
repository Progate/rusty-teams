//! BrowserOS には libwebrtc（C++）が無い。
//!
//! calling が映像の加工（背景ぼかし・合成・縮小）に使う `I420Buffer` と色変換は、
//! 純粋な Rust で実際に動く（video_frame・native::yuv_helper）。
//! それ以外（通話の回線・音声機器・映像の送り口）は、calling がコンパイルできる最小の
//! 型だけを置き、機器は 0 個・操作はエラーを返す。

use std::fmt;

pub mod video_frame;

pub mod native {
    #[path = "yuv_helper.rs"]
    pub mod yuv_helper;
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum MediaType {
    Audio,
    Video,
    Data,
    Unsupported,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RtcErrorType {
    Internal,
    InvalidSdp,
    InvalidState,
}

#[derive(Debug)]
pub struct RtcError {
    pub error_type: RtcErrorType,
    pub message: String,
}

impl fmt::Display for RtcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "an RtcError occurred: {:?} - {}", self.error_type, self.message)
    }
}

impl std::error::Error for RtcError {}

fn unavailable() -> RtcError {
    RtcError {
        error_type: RtcErrorType::InvalidState,
        message: "WebRTC is not available on BrowserOS".to_owned(),
    }
}

pub mod rtp_parameters {
    #[derive(Debug, Clone)]
    pub struct RtpCodecCapability {
        pub channels: Option<u16>,
        pub clock_rate: Option<u64>,
        pub mime_type: String,
        pub sdp_fmtp_line: Option<String>,
    }

    #[derive(Debug, Clone, Default)]
    pub struct RtpCapabilities {
        pub codecs: Vec<RtpCodecCapability>,
    }

    #[derive(Debug, Clone)]
    pub struct RtpEncodingParameters {
        pub active: bool,
        pub max_bitrate: Option<u64>,
        pub max_framerate: Option<f64>,
        pub rid: String,
        pub scale_resolution_down_by: Option<f64>,
        pub scalability_mode: Option<String>,
        pub has_ssrc: bool,
        pub ssrc: u32,
    }

    impl Default for RtpEncodingParameters {
        fn default() -> Self {
            Self {
                active: true,
                max_bitrate: None,
                max_framerate: None,
                rid: String::new(),
                scale_resolution_down_by: None,
                scalability_mode: None,
                has_ssrc: false,
                ssrc: 0,
            }
        }
    }
}

pub mod rtp_transceiver {
    use super::{RtcError, rtp_parameters::{RtpCodecCapability, RtpEncodingParameters}};

    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    pub enum RtpTransceiverDirection {
        SendRecv,
        SendOnly,
        RecvOnly,
        Inactive,
        Stopped,
    }

    #[derive(Debug, Clone)]
    pub struct RtpTransceiverInit {
        pub direction: RtpTransceiverDirection,
        pub stream_ids: Vec<String>,
        pub send_encodings: Vec<RtpEncodingParameters>,
    }

    /// 回線が張れないので、持っている者はいない。
    #[derive(Debug, Clone)]
    pub struct RtpTransceiver(());

    impl RtpTransceiver {
        pub fn set_codec_preferences(&self, _codecs: Vec<RtpCodecCapability>) -> Result<(), RtcError> {
            Err(super::unavailable())
        }
    }
}

pub mod peer_connection {
    use super::{MediaType, RtcError, rtp_transceiver::{RtpTransceiver, RtpTransceiverInit}};

    #[derive(Debug, Clone)]
    pub struct PeerConnection(());

    impl PeerConnection {
        pub fn add_transceiver_for_media(
            &self,
            _media_type: MediaType,
            _init: RtpTransceiverInit,
        ) -> Result<RtpTransceiver, RtcError> {
            Err(super::unavailable())
        }
    }
}

pub mod peer_connection_factory {
    use super::{MediaType, rtp_parameters::RtpCapabilities};

    #[derive(Debug, Clone)]
    pub struct IceServer {
        pub urls: Vec<String>,
        pub username: String,
        pub password: String,
    }

    /// 音声機器が 0 個の工場。
    #[derive(Debug, Clone, Default)]
    pub struct PeerConnectionFactory(());

    impl PeerConnectionFactory {
        pub fn get_rtp_sender_capabilities(&self, _media_type: MediaType) -> RtpCapabilities {
            RtpCapabilities::default()
        }

        pub fn get_rtp_receiver_capabilities(&self, _media_type: MediaType) -> RtpCapabilities {
            RtpCapabilities::default()
        }
    }

    pub mod native {
        use super::PeerConnectionFactory;

        pub trait PeerConnectionFactoryExt {
            fn acquire_platform_adm(&self) -> bool;
            fn release_platform_adm(&self);
            fn recording_devices(&self) -> i16;
            fn recording_device_name(&self, index: u16) -> String;
            fn recording_device_guid(&self, index: u16) -> String;
            fn playout_devices(&self) -> i16;
            fn playout_device_name(&self, index: u16) -> String;
            fn playout_device_guid(&self, index: u16) -> String;
            fn set_recording_device(&self, index: u16) -> bool;
            fn set_playout_device(&self, index: u16) -> bool;
            fn init_recording(&self) -> bool;
            fn start_recording(&self) -> bool;
            fn stop_recording(&self);
            fn init_playout(&self) -> bool;
            fn start_playout(&self) -> bool;
            fn stop_playout(&self);
        }

        impl PeerConnectionFactoryExt for PeerConnectionFactory {
            fn acquire_platform_adm(&self) -> bool {
                false
            }
            fn release_platform_adm(&self) {}
            fn recording_devices(&self) -> i16 {
                0
            }
            fn recording_device_name(&self, _index: u16) -> String {
                String::new()
            }
            fn recording_device_guid(&self, _index: u16) -> String {
                String::new()
            }
            fn playout_devices(&self) -> i16 {
                0
            }
            fn playout_device_name(&self, _index: u16) -> String {
                String::new()
            }
            fn playout_device_guid(&self, _index: u16) -> String {
                String::new()
            }
            fn set_recording_device(&self, _index: u16) -> bool {
                false
            }
            fn set_playout_device(&self, _index: u16) -> bool {
                false
            }
            fn init_recording(&self) -> bool {
                false
            }
            fn start_recording(&self) -> bool {
                false
            }
            fn stop_recording(&self) {}
            fn init_playout(&self) -> bool {
                false
            }
            fn start_playout(&self) -> bool {
                false
            }
            fn stop_playout(&self) {}
        }
    }
}

pub mod video_source {
    #[derive(Debug, Clone)]
    pub struct VideoResolution {
        pub width: u32,
        pub height: u32,
    }

    pub mod native {
        use super::VideoResolution;
        use crate::video_frame::{VideoBuffer, VideoFrame};

        /// 送り先の無い映像の口。受け取ったフレームは捨てる。
        #[derive(Debug, Clone)]
        pub struct NativeVideoSource(());

        impl NativeVideoSource {
            pub fn new(_resolution: VideoResolution, _is_screencast: bool) -> NativeVideoSource {
                NativeVideoSource(())
            }

            pub fn capture_frame<T: AsRef<dyn VideoBuffer>>(&self, _frame: &VideoFrame<T>) -> bool {
                false
            }
        }
    }
}

pub mod video_track {
    #[derive(Debug, Clone)]
    pub struct RtcVideoTrack(());
}
