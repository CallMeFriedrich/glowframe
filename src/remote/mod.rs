//! Remote control (SPEC §6.6): phone page in the local network and Home
//! Assistant via MQTT. Both run on their own threads and send commands
//! into the event loop; they read the shared state to report it.

use std::sync::{Arc, Mutex};

use crate::settings::model::LyricsStyle;

pub mod entities;
pub mod mqtt;
pub mod secret;
pub mod web;

/// A command from the phone page or Home Assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCommand {
    Style(LyricsStyle),
    Show(bool),
    ToggleShow,
    Auto(bool),
    /// Home Assistant: new value of an entity (see `entities`).
    Set {
        key: String,
        value: String,
    },
}

/// What the remotes show; written by the app, read by the threads.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RemoteState {
    pub style: LyricsStyle,
    pub show: bool,
    pub auto: bool,
    pub title: String,
    pub artist: String,
    /// Everything Home Assistant shows; empty while MQTT is off.
    pub entities: Arc<Vec<entities::Entity>>,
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

/// The color adapted for LED lamps: full brightness and more saturation, as
/// dark or pale colors look almost white on a lamp. Grays become white
/// instead of picking up a random tint.
pub fn lamp_color(rgb: [u8; 3]) -> [u8; 3] {
    let c = rgb.map(|x| f32::from(x) / 255.0);
    let max = c[0].max(c[1]).max(c[2]);
    let chroma = max - c[0].min(c[1]).min(c[2]);
    if max <= 0.0 || chroma <= 0.0 {
        return [255; 3];
    }
    let sat = chroma / max;
    let t = ((chroma - 0.02) / 0.08).clamp(0.0, 1.0);
    let new_sat = sat.sqrt() * t * t * (3.0 - 2.0 * t);
    // Position of each channel between the largest (0) and smallest (1).
    c.map(|x| ((1.0 - (max - x) / chroma * new_sat) * 255.0).round() as u8)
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

#[cfg(test)]
mod tests {
    use super::lamp_color;

    #[test]
    fn lamp_colors() {
        // Pure colors stay, grays and black become white.
        assert_eq!(lamp_color([255, 0, 0]), [255, 0, 0]);
        assert_eq!(lamp_color([90, 90, 90]), [255; 3]);
        assert_eq!(lamp_color([0, 0, 0]), [255; 3]);
        // Nearly black: no strong tint from noise.
        assert_eq!(lamp_color([5, 4, 8]), [255; 3]);
        // A dark brown turns into a bright, more saturated orange.
        let [r, g, b] = lamp_color([90, 60, 45]);
        assert_eq!(r, 255);
        assert!(r > g && g > b && b < 90, "{r} {g} {b}");
    }
}
