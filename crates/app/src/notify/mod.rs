mod agent_toast;
mod center;
#[cfg(all(target_os = "linux", not(target_vendor = "browseros")))]
mod desktop_history;
#[cfg(all(target_os = "linux", not(target_vendor = "browseros")))]
mod desktop_targets;
mod meeting_view;
mod ring_view;
mod toast;

pub use center::NotificationCenter;
pub use state::notify::*;
