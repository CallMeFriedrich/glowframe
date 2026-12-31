//! Settings model (SPEC §7). Unknown fields are ignored, missing fields get
//! defaults (`#[serde(default)]`), out-of-range values are clamped.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const CURRENT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    De,
    En,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorMode {
    Animation,
    Black,
    Free,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorMode {
    Cover,
    Palette,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PalettePreset {
    NeonPink,
    Ocean,
    Sunset,
    Mono,
    Custom,
}

/// sRGB color, serialized as `#RRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub fn parse_hex(s: &str) -> Option<Self> {
        let h = s.trim().strip_prefix('#')?;
        if h.len() != 6 || !h.is_ascii() {
            return None;
        }
        let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        Some(Self(c(0)?, c(2)?, c(4)?))
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Rgb::parse_hex(&s).ok_or_else(|| serde::de::Error::custom(format!("invalid color {s}")))
    }
}

/// SPEC §6.3 fallback palette.
pub const FALLBACK_PALETTE: [Rgb; 3] = [
    Rgb(0xFF, 0x2E, 0xA6),
    Rgb(0xB0, 0x26, 0xFF),
    Rgb(0x5B, 0x3C, 0xFF),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameSettings {
    /// Percent 0..=100.
    pub brightness: u8,
    pub width: u8,
    pub speed: u8,
    pub beat: u8,
    pub color_mode: ColorMode,
    pub palette: PalettePreset,
    pub custom_colors: [Rgb; 3],
}

impl Default for FrameSettings {
    fn default() -> Self {
        Self {
            brightness: 80,
            width: 50,
            speed: 40,
            beat: 60,
            color_mode: ColorMode::Cover,
            palette: PalettePreset::NeonPink,
            custom_colors: FALLBACK_PALETTE,
        }
    }
}

/// Presentation of the lyrics in the idle view (SPEC §5.4b/c, keys 1-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsStyle {
    /// `newspaper` was a short-lived style (v1.10 preview); it loads as
    /// classic so such settings files keep working.
    #[default]
    #[serde(alias = "newspaper")]
    Classic,
    Messages,
    Constellation,
    /// Constellation V2 (SPEC §5.4c2): one continuous chain of words.
    #[serde(rename = "constellation2")]
    ConstellationV2,
    /// Code editor (SPEC §5.4e).
    Code,
    /// One word at a time on inverted colors (SPEC §5.4f).
    #[serde(rename = "word")]
    OneWord,
    /// Cassette with the lyrics on its label (SPEC §5.4g).
    Cassette,
    /// Karaoke stage (SPEC §5.4h).
    Karaoke,
}

impl LyricsStyle {
    /// In key order: digit 1 selects `ALL[0]` and so on (SPEC §4).
    pub const ALL: [LyricsStyle; 8] = [
        LyricsStyle::Classic,
        LyricsStyle::Messages,
        LyricsStyle::Constellation,
        LyricsStyle::ConstellationV2,
        LyricsStyle::Code,
        LyricsStyle::OneWord,
        LyricsStyle::Cassette,
        LyricsStyle::Karaoke,
    ];

    /// Locale key of the style's name (with its number).
    pub fn label_key(self) -> &'static str {
        match self {
            LyricsStyle::Classic => "settings.style_classic",
            LyricsStyle::Messages => "settings.style_messages",
            LyricsStyle::Constellation => "settings.style_constellation",
            LyricsStyle::ConstellationV2 => "settings.style_constellation2",
            LyricsStyle::Code => "settings.style_code",
            LyricsStyle::OneWord => "settings.style_word",
            LyricsStyle::Cassette => "settings.style_cassette",
            LyricsStyle::Karaoke => "settings.style_karaoke",
        }
    }

    /// Neighbour in key order for the arrow keys (wraps around).
    pub fn step(self, delta: isize) -> Self {
        let n = Self::ALL.len() as isize;
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0) as isize;
        Self::ALL[(i + delta).rem_euclid(n) as usize]
    }

    pub fn from_digit(d: u32) -> Option<Self> {
        (1..=9)
            .contains(&d)
            .then(|| Self::ALL.get(d as usize - 1).copied())
            .flatten()
    }
}

/// Auto mode (SPEC §6.7): a new random lyrics style for every song.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoSettings {
    pub enabled: bool,
    /// Styles the auto mode picks from.
    pub styles: Vec<LyricsStyle>,
}

impl Default for AutoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            // The flashing one-word style only on request.
            styles: LyricsStyle::ALL
                .into_iter()
                .filter(|s| *s != LyricsStyle::OneWord)
                .collect(),
        }
    }
}

/// Remote control (SPEC §6.6): phone page and Home Assistant via MQTT.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemoteSettings {
    pub web_enabled: bool,
    pub web_port: u16,
    /// Secret in the phone link (hex); created when first enabled.
    pub web_token: String,
    pub mqtt_enabled: bool,
    pub mqtt_host: String,
    pub mqtt_port: u16,
    pub mqtt_user: String,
    /// DPAPI-protected password (hex), see `remote::secret`.
    pub mqtt_password: String,
    /// Random id of this installation in Home Assistant.
    pub device_id: String,
}

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            web_enabled: false,
            web_port: 8765,
            web_token: String::new(),
            mqtt_enabled: false,
            mqtt_host: String::new(),
            mqtt_port: 1883,
            mqtt_user: String::new(),
            mqtt_password: String::new(),
            device_id: String::new(),
        }
    }
}

/// What a Govee device shows (SPEC §6.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GoveeRole {
    /// Swaps between main and secondary color.
    #[default]
    Auto,
    Main,
    Second,
    /// Not controlled.
    Off,
}

/// Govee lamps over the LAN API (SPEC §6.8).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GoveeSettings {
    pub enabled: bool,
    /// Percent 1..=100.
    pub brightness: u8,
    /// Pulse with the beat (off by default: flickers, not tested).
    pub beat: bool,
    /// Typed addresses for networks where the search finds nothing.
    pub ips: String,
    /// Device id -> role; devices not listed use the default.
    pub roles: BTreeMap<String, GoveeRole>,
}

impl Default for GoveeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            brightness: 80,
            beat: false,
            ips: String::new(),
            roles: BTreeMap::new(),
        }
    }
}

/// Colors of the one-word view (SPEC §5.4f), cycled with Tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordColorMode {
    /// Color sequence from the cover, background inverted.
    #[default]
    Cover,
    /// Own pair A/B from the settings.
    Custom,
    /// The two cover colors with the strongest contrast.
    CoverPair,
}

impl WordColorMode {
    /// Next mode for the Tab key.
    pub fn next(self) -> Self {
        match self {
            Self::Cover => Self::Custom,
            Self::Custom => Self::CoverPair,
            Self::CoverPair => Self::Cover,
        }
    }
}

/// Background of the animation monitors (SPEC §5.1 v1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundMode {
    #[default]
    Black,
    /// The current Windows desktop wallpaper.
    Wallpaper,
    /// The user's image, copied into the app data folder.
    Image,
    /// Real transparency (DirectComposition).
    Transparent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackgroundSettings {
    pub mode: BackgroundMode,
    /// Black overlay 0..=90 %.
    pub dim: u8,
    /// Leave the taskbar uncovered (window covers the work area only).
    pub keep_taskbar: bool,
    /// File name of the copied custom image inside the data folder.
    pub image_file: Option<String>,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            mode: BackgroundMode::Black,
            dim: 50,
            keep_taskbar: false,
            image_file: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LyricsSettings {
    pub enabled: bool,
    pub in_player: bool,
    pub in_cover: bool,
    pub offset_ms: i32,
    pub style: LyricsStyle,
    /// Constellation V2: words visible at once (SPEC §5.4c2, 5..=40).
    pub chain_words: u8,
    /// One-word view colors (SPEC §5.4f, cycled with Tab).
    pub word_colors: WordColorMode,
    /// v0.1.9 setting, migrated into `word_colors`; not written any more.
    #[serde(skip_serializing)]
    pub word_custom: bool,
    pub word_a: Rgb,
    pub word_b: Rgb,
}

impl Default for LyricsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            in_player: true,
            in_cover: true,
            offset_ms: 0,
            style: LyricsStyle::Classic,
            chain_words: 30,
            word_colors: WordColorMode::Cover,
            word_custom: false,
            word_a: Rgb(0xFF, 0xFF, 0xFF),
            word_b: Rgb(0x00, 0x00, 0x00),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    /// `None` = follow the system language.
    pub language: Option<Language>,
    /// Hotkey in `global-hotkey` syntax, e.g. `Ctrl+Alt+L`.
    pub hotkey: String,
    /// Monitor device name (e.g. `\\.\DISPLAY1`) -> mode. Monitors not listed
    /// use the default: primary = Animation, others = Black.
    pub monitors: BTreeMap<String, MonitorMode>,
    /// Animation monitors work together (SPEC §5.1 v1.11): one shared ring,
    /// the main monitor shows the view, the others the album.
    pub link_monitors: bool,
    /// Device name of the main monitor; `None` = the Windows primary.
    pub main_monitor: Option<String>,
    pub cover_view_delay_s: u32,
    /// Clock line with date and time at the top (v1.2).
    pub show_clock: bool,
    /// Start with Windows (v1.5).
    pub autostart: bool,
    pub background: BackgroundSettings,
    pub frame: FrameSettings,
    pub lyrics: LyricsSettings,
    /// Auto mode (SPEC §6.7 v1.9).
    pub auto: AutoSettings,
    /// Phone and Home Assistant control (SPEC §6.6 v1.9).
    pub remote: RemoteSettings,
    /// Govee lamps (SPEC §6.8 v1.14).
    pub govee: GoveeSettings,
    pub hd_cover: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION,
            language: None,
            hotkey: "Ctrl+Alt+L".into(),
            monitors: BTreeMap::new(),
            link_monitors: true,
            main_monitor: None,
            cover_view_delay_s: 5,
            show_clock: true,
            autostart: false,
            background: BackgroundSettings::default(),
            frame: FrameSettings::default(),
            lyrics: LyricsSettings::default(),
            auto: AutoSettings::default(),
            remote: RemoteSettings::default(),
            govee: GoveeSettings::default(),
            hd_cover: true,
        }
    }
}

impl Settings {
    pub fn monitor_mode(&self, name: &str, is_primary: bool) -> MonitorMode {
        self.monitors.get(name).copied().unwrap_or(if is_primary {
            MonitorMode::Animation
        } else {
            MonitorMode::Black
        })
    }

    /// Clamps values into their valid ranges and applies migrations.
    pub fn sanitize(&mut self) {
        // Migrations from older versions go here (none yet).
        self.version = CURRENT_VERSION;
        self.cover_view_delay_s = self.cover_view_delay_s.clamp(2, 60);
        let f = &mut self.frame;
        for v in [&mut f.brightness, &mut f.width, &mut f.speed, &mut f.beat] {
            *v = (*v).min(100);
        }
        self.lyrics.offset_ms = self.lyrics.offset_ms.clamp(-2000, 2000);
        self.lyrics.chain_words = self.lyrics.chain_words.clamp(5, 40);
        self.govee.brightness = self.govee.brightness.clamp(1, 100);
        self.auto.styles.dedup();
        if self.remote.web_port < 1024 {
            self.remote.web_port = RemoteSettings::default().web_port;
        }
        if self.remote.mqtt_port == 0 {
            self.remote.mqtt_port = RemoteSettings::default().mqtt_port;
        }
        // v0.1.9 stored the own pair as a bool.
        if std::mem::take(&mut self.lyrics.word_custom) {
            self.lyrics.word_colors = WordColorMode::Custom;
        }
        self.background.dim = self.background.dim.min(90);
        if self.hotkey.trim().is_empty() {
            self.hotkey = Settings::default().hotkey;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_hex_roundtrip() {
        assert_eq!(Rgb::parse_hex("#ff2ea6"), Some(Rgb(0xFF, 0x2E, 0xA6)));
        assert_eq!(Rgb(1, 2, 255).to_string(), "#0102FF");
        assert_eq!(Rgb::parse_hex("ff2ea6"), None);
        assert_eq!(Rgb::parse_hex("#ff2ea"), None);
    }

    #[test]
    fn monitor_defaults() {
        let mut s = Settings::default();
        assert_eq!(s.monitor_mode("A", true), MonitorMode::Animation);
        assert_eq!(s.monitor_mode("B", false), MonitorMode::Black);
        s.monitors.insert("B".into(), MonitorMode::Free);
        assert_eq!(s.monitor_mode("B", false), MonitorMode::Free);
    }

    #[test]
    fn old_word_custom_migrates() {
        let mut s: Settings =
            serde_json::from_str(r#"{"lyrics":{"word_custom":true}}"#).unwrap_or_default();
        s.sanitize();
        assert_eq!(s.lyrics.word_colors, WordColorMode::Custom);
        let json = serde_json::to_string(&s).unwrap_or_default();
        assert!(!json.contains("word_custom"));
    }

    #[test]
    fn word_color_modes_cycle() {
        let m = WordColorMode::Cover;
        assert_eq!(m.next(), WordColorMode::Custom);
        assert_eq!(m.next().next(), WordColorMode::CoverPair);
        assert_eq!(m.next().next().next(), WordColorMode::Cover);
    }

    #[test]
    fn sanitize_clamps() {
        let mut s = Settings {
            cover_view_delay_s: 0,
            hotkey: " ".into(),
            ..Default::default()
        };
        s.frame.brightness = 250;
        s.lyrics.offset_ms = -9000;
        s.version = 0;
        s.sanitize();
        assert_eq!(s.cover_view_delay_s, 2);
        assert_eq!(s.frame.brightness, 100);
        assert_eq!(s.lyrics.offset_ms, -2000);
        assert_eq!(s.hotkey, "Ctrl+Alt+L");
        assert_eq!(s.version, CURRENT_VERSION);
    }

    #[test]
    fn v15_defaults_and_digits() {
        let s: Settings = serde_json::from_str(r#"{"version":1}"#).unwrap_or_default();
        assert!(!s.autostart);
        assert_eq!(s.background, BackgroundSettings::default());
        assert_eq!(s.background.dim, 50);
        assert_eq!(LyricsStyle::from_digit(1), Some(LyricsStyle::Classic));
        assert_eq!(LyricsStyle::from_digit(3), Some(LyricsStyle::Constellation));
        assert_eq!(
            LyricsStyle::from_digit(4),
            Some(LyricsStyle::ConstellationV2)
        );
        assert_eq!(LyricsStyle::from_digit(5), Some(LyricsStyle::Code));
        assert_eq!(LyricsStyle::from_digit(6), Some(LyricsStyle::OneWord));
        assert_eq!(LyricsStyle::from_digit(8), Some(LyricsStyle::Karaoke));
        assert_eq!(LyricsStyle::from_digit(9), None);
        assert_eq!(LyricsStyle::Classic.step(-1), LyricsStyle::Karaoke);
        assert_eq!(LyricsStyle::Karaoke.step(1), LyricsStyle::Classic);
        // The removed newspaper style loads as classic.
        let old: LyricsStyle = serde_json::from_str("\"newspaper\"").unwrap();
        assert_eq!(old, LyricsStyle::Classic);
        assert_eq!(LyricsStyle::Code.step(1), LyricsStyle::OneWord);
        assert_eq!(LyricsStyle::from_digit(0), None);
        let mut s = s;
        s.background.dim = 200;
        s.sanitize();
        assert_eq!(s.background.dim, 90);
    }

    #[test]
    fn clock_defaults_on_for_old_files() {
        // Settings files from v1.1 have no `show_clock` field.
        let s: Settings =
            serde_json::from_str(r#"{"version":1,"cover_view_delay_s":7}"#).unwrap_or_default();
        assert!(s.show_clock);
        assert_eq!(s.cover_view_delay_s, 7);
    }
}
