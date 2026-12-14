//! BrowserOS には音声機器が無いので、音声の取り込みは持たない。選ぶ種類（AudioMode）だけ残す。

pub const AUDIO_MODE_ENV: &str = "CALLING_AUDIO";
pub const AUDIO_FILE_ENV: &str = "CALLING_AUDIO_FILE";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioMode {
    #[default]
    Platform,
    Tone,
    Silence,
    File,
}

impl AudioMode {
    pub fn from_env() -> Self {
        Self::parse(std::env::var(AUDIO_MODE_ENV).ok().as_deref())
    }

    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::to_ascii_lowercase).as_deref() {
            Some("tone") => AudioMode::Tone,
            Some("silence") => AudioMode::Silence,
            Some("file") => AudioMode::File,
            _ => AudioMode::Platform,
        }
    }
}
