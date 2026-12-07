//! Remote control (SPEC §6.6): phone page in the local network and Home
//! Assistant via MQTT. Both run on their own threads and send commands
//! into the event loop; they read the shared state to report it.

use std::sync::{Arc, Mutex};

use crate::settings::model::LyricsStyle;

pub mod mqtt;
pub mod secret;
pub mod web;

/// A command from the phone page or Home Assistant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteCommand {
    Style(LyricsStyle),
    Show(bool),
    ToggleShow,
    Auto(bool),
}

/// What the remotes show; written by the app, read by the threads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RemoteState {
    pub style: LyricsStyle,
    pub show: bool,
    pub auto: bool,
    pub title: String,
    pub artist: String,
    /// Localized style names in key order (1-6).
    pub style_names: Vec<String>,
    /// Localized labels of the phone page.
    pub label_show: String,
    pub label_auto: String,
    pub label_style: String,
    pub label_nothing: String,
}

pub type SharedState = Arc<Mutex<RemoteState>>;

/// Snapshot of the shared state (poisoned locks are recovered).
pub fn read(state: &SharedState) -> RemoteState {
    match state.lock() {
        Ok(s) => s.clone(),
        Err(p) => p.into_inner().clone(),
    }
}

/// Index of a style in key order (0 = key 1).
pub fn style_index(style: LyricsStyle) -> usize {
    LyricsStyle::ALL
        .iter()
        .position(|s| *s == style)
        .unwrap_or(0)
}

/// IPv4 address of this PC in the local network. A UDP "connect" only
/// picks the route; no packet is sent.
pub fn local_ip() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.0.2.1:9").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}
