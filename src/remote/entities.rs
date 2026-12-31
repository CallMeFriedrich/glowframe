//! Everything Home Assistant sees and controls (SPEC §6.6 v1.13): builds
//! the entity list from the app state and turns commands back into settings
//! changes or actions. Pure logic; the MQTT client only transports it.

use serde_json::{Value, json};

use super::lamp_color;
use crate::govee::GoveeDevice;
use crate::i18n::I18n;
use crate::media::{Command, RepeatMode};
use crate::settings::model::{
    BackgroundMode, ColorMode, GoveeRole, Language, LyricsStyle, PalettePreset, Rgb, WordColorMode,
};
use crate::settings::{MonitorMode, Settings};
use crate::settings_window::MonitorInfo;

/// Payload that makes an entity "unknown" in Home Assistant.
const UNKNOWN: &str = "None";
/// Longest state Home Assistant accepts.
const MAX_STATE: usize = 255;
const CONFIG: bool = true;
const MAIN: bool = false;

/// One entity; the MQTT client adds ids, topics and the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    /// Home Assistant component, e.g. `switch`.
    pub component: &'static str,
    /// Topic part and unique id; stable across versions and languages.
    pub key: String,
    /// Name, icon and the options of the component.
    pub config: Value,
    /// Payload of the state topic; `None` = no state (buttons).
    pub state: Option<String>,
    /// Accepts commands on `<key>/set`.
    pub command: bool,
    /// The state is JSON whose fields are also attributes.
    pub attributes: bool,
}

/// The running song.
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub shuffle: Option<bool>,
    pub repeat: Option<RepeatMode>,
}

/// App state the entities are built from.
#[derive(Debug, Clone, PartialEq)]
pub struct Inputs {
    pub settings: Settings,
    pub language: Language,
    pub monitors: Vec<MonitorInfo>,
    pub govee: Vec<GoveeDevice>,
    pub show: bool,
    pub colors: Option<[[u8; 3]; 2]>,
    pub song: Option<Song>,
    /// Newer version, if one was found.
    pub latest: Option<String>,
    pub installing: bool,
}

/// What a command asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    /// The passed settings were changed.
    Settings,
    Show(bool),
    Media(Command),
    Hotkey(String),
    CheckUpdate,
    InstallUpdate,
}

type Choices<T> = [(T, &'static str)];

const LANGUAGES: [(Language, &str); 2] = [(Language::De, "Deutsch"), (Language::En, "English")];
const MONITOR_MODES: [(MonitorMode, &str); 3] = [
    (MonitorMode::Animation, "settings.mode_animation"),
    (MonitorMode::Black, "settings.mode_black"),
    (MonitorMode::Free, "settings.mode_free"),
];
const BACKGROUNDS: [(BackgroundMode, &str); 4] = [
    (BackgroundMode::Black, "settings.bg_black"),
    (BackgroundMode::Wallpaper, "settings.bg_wallpaper"),
    (BackgroundMode::Image, "settings.bg_image"),
    (BackgroundMode::Transparent, "settings.bg_transparent"),
];
const COLOR_MODES: [(ColorMode, &str); 2] = [
    (ColorMode::Cover, "settings.color_cover"),
    (ColorMode::Palette, "settings.color_palette"),
];
const PALETTES: [(PalettePreset, &str); 5] = [
    (PalettePreset::NeonPink, "settings.preset_neon_pink"),
    (PalettePreset::Ocean, "settings.preset_ocean"),
    (PalettePreset::Sunset, "settings.preset_sunset"),
    (PalettePreset::Mono, "settings.preset_mono"),
    (PalettePreset::Custom, "settings.preset_custom"),
];
const WORD_COLORS: [(WordColorMode, &str); 3] = [
    (WordColorMode::Cover, "settings.word_cover"),
    (WordColorMode::Custom, "settings.word_custom"),
    (WordColorMode::CoverPair, "settings.word_cover_pair"),
];
const GOVEE_ROLES: [(GoveeRole, &str); 4] = [
    (GoveeRole::Auto, "settings.govee_auto"),
    (GoveeRole::Main, "settings.govee_main"),
    (GoveeRole::Second, "settings.govee_second"),
    (GoveeRole::Off, "settings.govee_off"),
];
const REPEATS: [(RepeatMode, &str); 3] = [
    (RepeatMode::Off, "ha.repeat_off"),
    (RepeatMode::All, "ha.repeat_all"),
    (RepeatMode::One, "ha.repeat_one"),
];

/// Settings switches: key (= name in `[ha]`) and icon.
const SWITCHES: [(&str, &str); 11] = [
    ("autostart", "mdi:microsoft-windows"),
    ("show_clock", "mdi:clock-outline"),
    ("keep_taskbar", "mdi:dock-bottom"),
    ("link_monitors", "mdi:monitor-multiple"),
    ("lyrics", "mdi:text"),
    ("lyrics_player", "mdi:text-box-outline"),
    ("lyrics_cover", "mdi:image-text"),
    ("hd_cover", "mdi:high-definition-box"),
    ("web", "mdi:cellphone-link"),
    ("govee", "mdi:led-strip-variant"),
    ("govee_beat", "mdi:pulse"),
];

struct Number {
    key: &'static str,
    icon: &'static str,
    min: i64,
    max: i64,
    step: i64,
    unit: Option<&'static str>,
}

const fn number(
    key: &'static str,
    icon: &'static str,
    (min, max, step): (i64, i64, i64),
    unit: Option<&'static str>,
) -> Number {
    Number {
        key,
        icon,
        min,
        max,
        step,
        unit,
    }
}

const PERCENT: (i64, i64, i64) = (0, 100, 1);
const NUMBERS: [Number; 10] = [
    number("cover_delay", "mdi:timer-outline", (2, 60, 1), Some("s")),
    number("background_dim", "mdi:brightness-4", (0, 90, 1), Some("%")),
    number("frame_brightness", "mdi:brightness-6", PERCENT, Some("%")),
    number("frame_width", "mdi:arrow-expand", PERCENT, Some("%")),
    number("frame_speed", "mdi:speedometer", PERCENT, Some("%")),
    number("frame_beat", "mdi:pulse", PERCENT, Some("%")),
    number(
        "lyrics_offset",
        "mdi:timer-sync-outline",
        (-2000, 2000, 50),
        Some("ms"),
    ),
    number("chain_words", "mdi:star-four-points", (5, 40, 1), None),
    number(
        "govee_brightness",
        "mdi:brightness-6",
        (1, 100, 1),
        Some("%"),
    ),
    number("web_port", "mdi:ethernet", (1024, 65535, 1), None),
];

/// Free colors: each one is a text field and a light for the same value.
const COLORS: [&str; 5] = [
    "frame_color_1",
    "frame_color_2",
    "frame_color_3",
    "word_color_a",
    "word_color_b",
];
const LIGHT: &str = "_light";
const AUTO_STYLE: &str = "auto_style_";
const MONITOR: &str = "monitor_";
const GOVEE: &str = "govee_role_";

// ----- access to the settings by key -----

fn switch_field<'a>(s: &'a mut Settings, key: &str) -> Option<&'a mut bool> {
    Some(match key {
        "auto" => &mut s.auto.enabled,
        "autostart" => &mut s.autostart,
        "show_clock" => &mut s.show_clock,
        "keep_taskbar" => &mut s.background.keep_taskbar,
        "link_monitors" => &mut s.link_monitors,
        "lyrics" => &mut s.lyrics.enabled,
        "lyrics_player" => &mut s.lyrics.in_player,
        "lyrics_cover" => &mut s.lyrics.in_cover,
        "hd_cover" => &mut s.hd_cover,
        "web" => &mut s.remote.web_enabled,
        "govee" => &mut s.govee.enabled,
        "govee_beat" => &mut s.govee.beat,
        _ => return None,
    })
}

fn color_field<'a>(s: &'a mut Settings, key: &str) -> Option<&'a mut Rgb> {
    let [c1, c2, c3] = &mut s.frame.custom_colors;
    Some(match key {
        "frame_color_1" => c1,
        "frame_color_2" => c2,
        "frame_color_3" => c3,
        "word_color_a" => &mut s.lyrics.word_a,
        "word_color_b" => &mut s.lyrics.word_b,
        _ => return None,
    })
}

/// Reads a number setting, after storing `set` if given.
fn number_value(s: &mut Settings, key: &str, set: Option<i64>) -> Option<i64> {
    fn num<T: Copy + TryFrom<i64> + Into<i64>>(v: &mut T, set: Option<i64>) -> i64 {
        if let Some(n) = set.and_then(|n| T::try_from(n).ok()) {
            *v = n;
        }
        (*v).into()
    }
    Some(match key {
        "cover_delay" => num(&mut s.cover_view_delay_s, set),
        "background_dim" => num(&mut s.background.dim, set),
        "frame_brightness" => num(&mut s.frame.brightness, set),
        "frame_width" => num(&mut s.frame.width, set),
        "frame_speed" => num(&mut s.frame.speed, set),
        "frame_beat" => num(&mut s.frame.beat, set),
        "lyrics_offset" => num(&mut s.lyrics.offset_ms, set),
        "chain_words" => num(&mut s.lyrics.chain_words, set),
        "govee_brightness" => num(&mut s.govee.brightness, set),
        "web_port" => num(&mut s.remote.web_port, set),
        _ => return None,
    })
}

fn style_key(style: LyricsStyle) -> &'static str {
    // The locale key is stable: `settings.style_<name>`.
    style
        .label_key()
        .strip_prefix("settings.style_")
        .unwrap_or_default()
}

/// `\\.\DISPLAY1` -> `monitor_display1`.
fn id_key(prefix: &str, id: &str) -> String {
    let name: String = id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    format!("{prefix}{name}")
}

fn monitor_name(i18n: &I18n, index: usize) -> String {
    i18n.tf("ha.monitor", &[("n", &(index + 1).to_string())])
}

fn label<T: PartialEq>(i18n: &I18n, choices: &Choices<T>, value: &T) -> String {
    choices
        .iter()
        .find(|(v, _)| v == value)
        .map_or(UNKNOWN.into(), |(_, k)| i18n.t(k).to_string())
}

fn pick<T: Copy>(i18n: &I18n, choices: &Choices<T>, text: &str) -> Option<T> {
    choices
        .iter()
        .find(|(_, k)| i18n.t(k) == text)
        .map(|(v, _)| *v)
}

// ----- entity list -----

struct Builder<'a> {
    i18n: &'a I18n,
    list: Vec<Entity>,
}

impl Builder<'_> {
    fn t(&self, key: &str) -> String {
        self.i18n.t(&format!("ha.{key}")).to_string()
    }

    /// Adds a controllable entity; `extra` holds the component's options.
    fn add(
        &mut self,
        component: &'static str,
        key: &str,
        (name, icon, config): (String, &str, bool),
        extra: Value,
        state: Option<String>,
    ) -> &mut Entity {
        let mut c = json!({ "name": name, "icon": icon });
        if config {
            c["entity_category"] = json!("config");
        }
        if let Value::Object(extra) = extra {
            for (k, v) in extra {
                c[k] = v;
            }
        }
        let index = self.list.len();
        self.list.push(Entity {
            component,
            key: key.into(),
            config: c,
            state,
            command: true,
            attributes: false,
        });
        &mut self.list[index]
    }

    fn switch(&mut self, key: &str, head: (String, &str, bool), on: Option<bool>) {
        let state = on.map_or(UNKNOWN, |on| if on { "ON" } else { "OFF" });
        self.add("switch", key, head, json!({}), Some(state.into()));
    }

    fn select<T: PartialEq>(
        &mut self,
        key: &str,
        head: (String, &str, bool),
        choices: &Choices<T>,
        value: Option<T>,
    ) {
        let options: Vec<&str> = choices.iter().map(|(_, k)| self.i18n.t(k)).collect();
        let state = value.map_or(UNKNOWN.into(), |v| label(self.i18n, choices, &v));
        self.add(
            "select",
            key,
            head,
            json!({ "options": options }),
            Some(state),
        );
    }

    fn sensor(&mut self, key: &str, name: String, icon: &str, extra: Value, state: String) {
        self.add("sensor", key, (name, icon, MAIN), extra, Some(state))
            .command = false;
    }

    fn color(&mut self, key: &str, c: Rgb) {
        let name = self.t(key);
        let wheel = self.i18n.tf("ha.color_wheel", &[("name", &name)]);
        self.add(
            "text",
            key,
            (name, "mdi:palette", CONFIG),
            json!({ "min": 6, "max": 7, "pattern": "^#?[0-9A-Fa-f]{6}$" }),
            Some(c.to_string()),
        );
        self.add(
            "light",
            &format!("{key}{LIGHT}"),
            (wheel, "mdi:palette", CONFIG),
            json!({
                "schema": "json",
                "brightness": true,
                "supported_color_modes": ["rgb"],
            }),
            Some(light_state(c)),
        );
    }
}

/// All entities with their current states.
pub fn build(inputs: &Inputs, i18n: &I18n) -> Vec<Entity> {
    // The field accessors need `&mut`; this copy is only read.
    let mut s = inputs.settings.clone();
    let mut b = Builder {
        i18n,
        list: Vec::with_capacity(64),
    };

    // Main entities. The first five keys exist since v1.9/v1.12.
    let styles: Vec<_> = LyricsStyle::ALL.map(|x| (x, x.label_key())).to_vec();
    let name = |k: &str| i18n.t(k).to_string();
    b.select(
        "style",
        (name("remote.style"), "mdi:music-note", MAIN),
        &styles,
        Some(s.lyrics.style),
    );
    b.switch(
        "show",
        (name("remote.show"), "mdi:television-play", MAIN),
        Some(inputs.show),
    );
    b.switch(
        "auto",
        (name("remote.auto"), "mdi:shuffle-variant", MAIN),
        Some(s.auto.enabled),
    );
    for (i, key) in ["color_main", "color_second"].into_iter().enumerate() {
        b.sensor(
            key,
            name(&format!("remote.{key}")),
            "mdi:palette",
            json!({ "value_template": "{{ value_json.hex }}" }),
            color_payload(inputs.colors.map(|c| c[i])),
        );
        if let Some(e) = b.list.last_mut() {
            e.attributes = true;
        }
    }

    // Music.
    let song = inputs.song.as_ref();
    b.switch(
        "playing",
        (b.t("playing"), "mdi:play-circle-outline", MAIN),
        song.map(|x| x.playing),
    );
    for (key, icon) in [
        ("play_pause", "mdi:play-pause"),
        ("previous", "mdi:skip-previous"),
        ("next", "mdi:skip-next"),
    ] {
        b.add("button", key, (b.t(key), icon, MAIN), json!({}), None);
    }
    b.switch(
        "shuffle",
        (b.t("shuffle"), "mdi:shuffle", MAIN),
        song.and_then(|x| x.shuffle),
    );
    b.select(
        "repeat",
        (b.t("repeat"), "mdi:repeat", MAIN),
        &REPEATS,
        song.and_then(|x| x.repeat),
    );
    for (key, icon, text) in [
        ("title", "mdi:music", song.map(|x| &x.title)),
        ("artist", "mdi:account-music", song.map(|x| &x.artist)),
        ("album", "mdi:album", song.map(|x| &x.album)),
    ] {
        let state = match text.map(|t| t.trim()) {
            Some(t) if !t.is_empty() => t.chars().take(MAX_STATE).collect(),
            _ => UNKNOWN.to_string(),
        };
        b.sensor(key, b.t(key), icon, json!({}), state);
    }

    // Updates.
    let installed = env!("CARGO_PKG_VERSION");
    b.add(
        "update",
        "update",
        (b.t("update"), "mdi:package-up", MAIN),
        json!({ "payload_install": "INSTALL" }),
        Some(
            json!({
                "installed_version": installed,
                "latest_version": inputs.latest.as_deref().unwrap_or(installed),
                "in_progress": inputs.installing,
                "title": "Glowframe",
            })
            .to_string(),
        ),
    );
    b.add(
        "button",
        "update_check",
        (b.t("update_check"), "mdi:update", CONFIG),
        json!({}),
        None,
    );

    // Settings.
    b.select(
        "language",
        (b.t("language"), "mdi:translate", CONFIG),
        &LANGUAGES,
        Some(inputs.language),
    );
    b.add(
        "text",
        "hotkey",
        (b.t("hotkey"), "mdi:keyboard-outline", CONFIG),
        json!({ "min": 1, "max": 60 }),
        Some(s.hotkey.clone()),
    );
    for (key, icon) in SWITCHES {
        let on = switch_field(&mut s, key).map(|v| *v);
        b.switch(key, (b.t(key), icon, CONFIG), on);
    }
    for n in &NUMBERS {
        let Some(value) = number_value(&mut s, n.key, None) else {
            continue;
        };
        let mut extra = json!({
            "min": n.min,
            "max": n.max,
            "step": n.step,
            "mode": if n.key == "web_port" { "box" } else { "slider" },
        });
        if let Some(unit) = n.unit {
            extra["unit_of_measurement"] = json!(unit);
        }
        b.add(
            "number",
            n.key,
            (b.t(n.key), n.icon, CONFIG),
            extra,
            Some(value.to_string()),
        );
    }
    for (i, m) in inputs.monitors.iter().enumerate() {
        b.select(
            &id_key(MONITOR, &m.id),
            (monitor_name(i18n, i), "mdi:monitor", CONFIG),
            &MONITOR_MODES,
            Some(s.monitor_mode(&m.id, m.primary)),
        );
    }
    for d in &inputs.govee {
        b.select(
            &id_key(GOVEE, &d.id),
            (d.name(), "mdi:led-strip-variant", CONFIG),
            &GOVEE_ROLES,
            Some(s.govee.roles.get(&d.id).copied().unwrap_or_default()),
        );
    }
    if !inputs.monitors.is_empty() {
        let options: Vec<String> = (0..inputs.monitors.len())
            .map(|i| monitor_name(i18n, i))
            .collect();
        let main = inputs
            .monitors
            .iter()
            .position(|m| s.main_monitor.as_ref() == Some(&m.id))
            .or_else(|| inputs.monitors.iter().position(|m| m.primary))
            .unwrap_or(0);
        let state = options[main].clone();
        b.add(
            "select",
            "main_monitor",
            (b.t("main_monitor"), "mdi:monitor-star", CONFIG),
            json!({ "options": options }),
            Some(state),
        );
    }
    b.select(
        "background",
        (b.t("background"), "mdi:wallpaper", CONFIG),
        &BACKGROUNDS,
        Some(s.background.mode),
    );
    b.select(
        "frame_color_mode",
        (b.t("frame_color_mode"), "mdi:format-color-fill", CONFIG),
        &COLOR_MODES,
        Some(s.frame.color_mode),
    );
    b.select(
        "frame_palette",
        (b.t("frame_palette"), "mdi:palette-swatch", CONFIG),
        &PALETTES,
        Some(s.frame.palette),
    );
    b.select(
        "word_colors",
        (b.t("word_colors"), "mdi:format-color-text", CONFIG),
        &WORD_COLORS,
        Some(s.lyrics.word_colors),
    );
    for key in COLORS {
        if let Some(c) = color_field(&mut s, key).map(|c| *c) {
            b.color(key, c);
        }
    }
    for style in LyricsStyle::ALL {
        // Without the key number in front of the style name.
        let label = i18n.t(style.label_key());
        let label = label.trim_start_matches(|c: char| c.is_ascii_digit() || c == ' ');
        b.switch(
            &format!("{AUTO_STYLE}{}", style_key(style)),
            (
                i18n.tf("ha.auto_style", &[("style", label)]),
                "mdi:shuffle-variant",
                CONFIG,
            ),
            Some(s.auto.styles.contains(&style)),
        );
    }
    b.list
}

/// JSON of a color sensor: the state (`hex`) and its attributes. `null`
/// makes the sensor "unknown" in Home Assistant.
fn color_payload(color: Option<[u8; 3]>) -> String {
    json!({
        "hex": color.map(|[r, g, b]| Rgb(r, g, b).to_string()),
        "rgb_color": color,
        "lamp_rgb_color": color.map(lamp_color),
    })
    .to_string()
}

/// A color as a light: hue at full value plus brightness.
fn light_state(c: Rgb) -> String {
    let max = c.0.max(c.1).max(c.2);
    let [r, g, b] = if max == 0 {
        [255; 3]
    } else {
        [c.0, c.1, c.2].map(|x| scale(x, 255, max))
    };
    json!({
        "state": "ON",
        "color_mode": "rgb",
        "brightness": max,
        "color": { "r": r, "g": g, "b": b },
    })
    .to_string()
}

/// `x * num / den`, rounded.
fn scale(x: u8, num: u8, den: u8) -> u8 {
    let den = u32::from(den.max(1));
    ((u32::from(x) * u32::from(num) + den / 2) / den).min(255) as u8
}

/// New color from a light command. "Off" is ignored, so that "all lights
/// off" never changes a setting.
fn light_command(old: Rgb, payload: &str) -> Option<Rgb> {
    let v: Value = serde_json::from_str(payload).ok()?;
    if v["state"].as_str() != Some("ON") {
        return None;
    }
    let byte = |v: &Value| v.as_f64().map(|x| x.round().clamp(0.0, 255.0) as u8);
    let max = old.0.max(old.1).max(old.2);
    let color = &v["color"];
    let picked = byte(&color["r"])
        .zip(byte(&color["g"]))
        .zip(byte(&color["b"]))
        .map(|((r, g), b)| [r, g, b]);
    let brightness = byte(&v["brightness"]);
    if picked.is_none() && brightness.is_none() {
        return None;
    }
    // Black has no hue and no brightness worth keeping.
    let level = brightness.unwrap_or(if max == 0 { 255 } else { max });
    let base = match picked {
        Some(c) => c,
        None if max == 0 => [255; 3],
        None => [old.0, old.1, old.2].map(|x| scale(x, 255, max)),
    };
    let [r, g, b] = base.map(|x| scale(x, level, 255));
    Some(Rgb(r, g, b))
}

/// Normalizes a typed hotkey ("strg + alt + l" works too). Like the
/// recorder it needs Ctrl or Alt, so normal typing is never hijacked.
fn parse_hotkey(text: &str) -> Option<String> {
    let mut modifier = false;
    let parts: Vec<String> = text
        .split('+')
        .map(|p| {
            let p = p.trim();
            match p.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "strg" => {
                    modifier = true;
                    "Ctrl".into()
                }
                "alt" => {
                    modifier = true;
                    "Alt".into()
                }
                "shift" | "umschalt" => "Shift".into(),
                // Letters, digits and F1-F24.
                _ if p.len() == 1 || p.get(1..).is_some_and(|n| n.parse::<u8>().is_ok()) => {
                    p.to_ascii_uppercase()
                }
                _ => p.into(),
            }
        })
        .collect();
    let spec = parts.join("+");
    (modifier && spec.parse::<global_hotkey::hotkey::HotKey>().is_ok()).then_some(spec)
}

/// Applies a command from Home Assistant to `s` or returns the action to
/// run. `None` = unknown key or invalid value.
pub fn command(
    s: &mut Settings,
    monitors: &[MonitorInfo],
    govee: &[GoveeDevice],
    i18n: &I18n,
    key: &str,
    value: &str,
) -> Option<Effect> {
    let value = value.trim();
    let on = match value {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    };
    // Actions.
    match key {
        "show" => return on.map(Effect::Show),
        "playing" => return on.map(|v| Effect::Media(Command::SetPlaying(v))),
        "shuffle" => return on.map(|v| Effect::Media(Command::SetShuffle(v))),
        "repeat" => {
            return pick(i18n, &REPEATS, value).map(|m| Effect::Media(Command::SetRepeat(m)));
        }
        "play_pause" => return Some(Effect::Media(Command::PlayPause)),
        "next" => return Some(Effect::Media(Command::Next)),
        "previous" => return Some(Effect::Media(Command::Previous)),
        "update" => return (value == "INSTALL").then_some(Effect::InstallUpdate),
        "update_check" => return Some(Effect::CheckUpdate),
        "hotkey" => return parse_hotkey(value).map(Effect::Hotkey),
        _ => {}
    }
    // Settings.
    if let Some(field) = switch_field(s, key) {
        *field = on?;
    } else if let Some(n) = NUMBERS.iter().find(|n| n.key == key) {
        let v: f64 = value.parse().ok().filter(|v: &f64| v.is_finite())?;
        number_value(s, key, Some((v.round() as i64).clamp(n.min, n.max)))?;
    } else if let Some(field) = color_field(s, key) {
        *field = Rgb::parse_hex(&format!("#{}", value.trim_start_matches('#')))?;
    } else if let Some(field) = key.strip_suffix(LIGHT).and_then(|k| color_field(s, k)) {
        *field = light_command(*field, value)?;
    } else if let Some(name) = key.strip_prefix(AUTO_STYLE) {
        let style = LyricsStyle::ALL
            .into_iter()
            .find(|x| style_key(*x) == name)?;
        let on = on?;
        s.auto.styles.retain(|x| *x != style);
        if on {
            s.auto.styles.push(style);
            s.auto
                .styles
                .sort_by_key(|x| LyricsStyle::ALL.iter().position(|y| y == x));
        }
    } else if key.starts_with(MONITOR) {
        let m = monitors.iter().find(|m| id_key(MONITOR, &m.id) == key)?;
        let mode = pick(i18n, &MONITOR_MODES, value)?;
        // Keep the default implicit while nothing changes.
        if s.monitor_mode(&m.id, m.primary) != mode {
            s.monitors.insert(m.id.clone(), mode);
        }
    } else if key.starts_with(GOVEE) {
        let d = govee.iter().find(|d| id_key(GOVEE, &d.id) == key)?;
        let role = pick(i18n, &GOVEE_ROLES, value)?;
        s.govee.roles.insert(d.id.clone(), role);
    } else {
        match key {
            "style" => {
                s.lyrics.style = LyricsStyle::ALL
                    .into_iter()
                    .find(|x| i18n.t(x.label_key()) == value)?;
            }
            "language" => s.language = Some(pick(i18n, &LANGUAGES, value)?),
            "main_monitor" => {
                let i = (0..monitors.len()).find(|i| monitor_name(i18n, *i) == value)?;
                s.main_monitor = Some(monitors[i].id.clone());
            }
            "background" => s.background.mode = pick(i18n, &BACKGROUNDS, value)?,
            "frame_color_mode" => s.frame.color_mode = pick(i18n, &COLOR_MODES, value)?,
            "frame_palette" => s.frame.palette = pick(i18n, &PALETTES, value)?,
            "word_colors" => s.lyrics.word_colors = pick(i18n, &WORD_COLORS, value)?,
            _ => return None,
        }
    }
    Some(Effect::Settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn monitors() -> Vec<MonitorInfo> {
        [(1, true), (2, false)]
            .map(|(n, primary)| MonitorInfo {
                id: format!(r"\\.\DISPLAY{n}"),
                label: "3840×2160".into(),
                primary,
            })
            .to_vec()
    }

    fn inputs(settings: Settings) -> Inputs {
        Inputs {
            settings,
            language: Language::De,
            monitors: monitors(),
            govee: vec![GoveeDevice {
                id: "1F:80:C5:32:32:36:72:4E".into(),
                ip: std::net::Ipv4Addr::new(192, 168, 1, 23),
                sku: "H6159".into(),
                answered: true,
            }],
            show: false,
            colors: None,
            song: None,
            latest: None,
            installing: false,
        }
    }

    fn state(list: &[Entity], key: &str) -> String {
        let e = list.iter().find(|e| e.key == key).expect(key);
        e.state.clone().unwrap_or_default()
    }

    /// Every controllable setting: a command changes it, the new state
    /// reports the value, and only this entity (or its color twin) changes.
    #[test]
    fn every_setting_round_trips() {
        for lang in [Language::De, Language::En] {
            let i18n = I18n::new(lang);
            let base = Inputs {
                language: lang,
                ..inputs(Settings::default())
            };
            let before = build(&base, &i18n);
            let mut tested = 0;
            for e in before.iter().filter(|e| e.command) {
                let old = e.state.clone().unwrap_or_default();
                let new = match e.component {
                    "switch" => if old == "ON" { "OFF" } else { "ON" }.to_string(),
                    "number" => e.config["max"].to_string(),
                    "select" => e.config["options"]
                        .as_array()
                        .and_then(|o| o.iter().filter_map(Value::as_str).find(|o| *o != old))
                        .expect("a second option")
                        .to_string(),
                    "text" if e.key != "hotkey" => "#123456".into(),
                    "light" => {
                        r#"{"state":"ON","brightness":255,"color":{"r":0,"g":255,"b":0}}"#.into()
                    }
                    _ => continue,
                };
                let mut s = base.settings.clone();
                let effect = command(&mut s, &base.monitors, &base.govee, &i18n, &e.key, &new);
                let effect = effect.unwrap_or_else(|| panic!("{} rejected {new}", e.key));
                if effect != Effect::Settings {
                    continue;
                }
                tested += 1;
                assert_ne!(s, base.settings, "{} changes nothing", e.key);
                let mut clean = s.clone();
                clean.sanitize();
                assert_eq!(clean, s, "{} out of range", e.key);
                let after = build(
                    &Inputs {
                        settings: s,
                        ..base.clone()
                    },
                    &i18n,
                );
                if !matches!(e.key.as_str(), "language") && e.component != "light" {
                    assert_eq!(state(&after, &e.key), new, "{}", e.key);
                }
                let twin = e.key.trim_end_matches(LIGHT);
                for (a, b) in before.iter().zip(&after) {
                    if a.key.trim_end_matches(LIGHT) != twin {
                        assert_eq!(a, b, "{} changed {}", e.key, a.key);
                    }
                }
                // Garbage never changes anything.
                let mut s = base.settings.clone();
                assert_eq!(
                    command(
                        &mut s,
                        &base.monitors,
                        &base.govee,
                        &i18n,
                        &e.key,
                        "garbage"
                    ),
                    None
                );
                assert_eq!(s, base.settings);
            }
            assert!(tested > 40, "{tested}");
        }
    }

    #[test]
    fn list_is_consistent_and_leaks_no_secrets() {
        let i18n = I18n::new(Language::De);
        let mut s = Settings::default();
        s.remote.web_token = "SECRETTOKEN".into();
        s.remote.mqtt_password = "SECRETPW".into();
        s.remote.mqtt_user = "SECRETUSER".into();
        s.remote.mqtt_host = "SECRETHOST".into();
        let list = build(&inputs(s), &i18n);
        let keys: HashSet<_> = list.iter().map(|e| &e.key).collect();
        assert_eq!(keys.len(), list.len());
        assert!(!format!("{list:?}").contains("SECRET"));
        for e in &list {
            let name = e.config["name"].as_str().unwrap_or_default();
            assert!(
                !name.is_empty() && !name.contains("ha."),
                "{}: {name}",
                e.key
            );
            assert!(!name.contains('{'), "{}: {name}", e.key);
        }
        // Entities of earlier versions keep their keys and types.
        for (key, component) in [
            ("style", "select"),
            ("show", "switch"),
            ("auto", "switch"),
            ("color_main", "sensor"),
            ("color_second", "sensor"),
        ] {
            assert!(
                list.iter()
                    .any(|e| e.key == key && e.component == component)
            );
        }
        // The connection itself is not controllable.
        assert!(!list.iter().any(|e| e.key.contains("mqtt")));
    }

    #[test]
    fn song_states() {
        let i18n = I18n::new(Language::En);
        let list = build(&inputs(Settings::default()), &i18n);
        for key in ["playing", "shuffle", "repeat", "title"] {
            assert_eq!(state(&list, key), "None");
        }
        let mut i = inputs(Settings::default());
        i.song = Some(Song {
            title: "ä".repeat(300),
            artist: "B".into(),
            album: " ".into(),
            playing: true,
            shuffle: Some(false),
            repeat: Some(RepeatMode::One),
        });
        let list = build(&i, &i18n);
        assert_eq!(state(&list, "title").chars().count(), MAX_STATE);
        assert_eq!(state(&list, "album"), "None");
        assert_eq!(state(&list, "playing"), "ON");
        assert_eq!(state(&list, "shuffle"), "OFF");
        assert_eq!(state(&list, "repeat"), "Track");
    }

    #[test]
    fn actions() {
        let i18n = I18n::new(Language::De);
        let mut s = Settings::default();
        let mut run = |k: &str, v: &str| command(&mut s, &[], &[], &i18n, k, v);
        assert_eq!(run("show", "ON"), Some(Effect::Show(true)));
        assert_eq!(
            run("playing", "OFF"),
            Some(Effect::Media(Command::SetPlaying(false)))
        );
        assert_eq!(
            run("repeat", "Alle"),
            Some(Effect::Media(Command::SetRepeat(RepeatMode::All)))
        );
        assert_eq!(run("next", "PRESS"), Some(Effect::Media(Command::Next)));
        assert_eq!(run("update", "INSTALL"), Some(Effect::InstallUpdate));
        assert_eq!(run("update", "x"), None);
        assert_eq!(run("mqtt_host", "x"), None);
        assert_eq!(run("monitor_display9", "Schwarz"), None);
        assert_eq!(s, Settings::default());
    }

    #[test]
    fn hotkeys_need_a_modifier() {
        assert_eq!(parse_hotkey("strg + alt+k").as_deref(), Some("Ctrl+Alt+K"));
        assert_eq!(
            parse_hotkey("Ctrl+Shift+F5").as_deref(),
            Some("Ctrl+Shift+F5")
        );
        assert_eq!(parse_hotkey("alt+f9").as_deref(), Some("Alt+F9"));
        assert_eq!(parse_hotkey("Ctrl+ä"), None);
        assert_eq!(parse_hotkey("Ctrl+äb"), None);
        assert_eq!(parse_hotkey("Shift+A"), None);
        assert_eq!(parse_hotkey("L"), None);
        assert_eq!(parse_hotkey("Ctrl+"), None);
        assert_eq!(parse_hotkey(""), None);
    }

    #[test]
    fn lights() {
        let old = Rgb(128, 0, 0);
        let run = |old, p: &str| light_command(old, p);
        assert_eq!(run(old, r#"{"state":"OFF"}"#), None);
        assert_eq!(run(old, r#"{"state":"ON"}"#), None);
        // Color keeps the brightness, brightness keeps the color.
        assert_eq!(
            run(old, r#"{"state":"ON","color":{"r":0,"g":0,"b":255}}"#),
            Some(Rgb(0, 0, 128))
        );
        assert_eq!(
            run(old, r#"{"state":"ON","brightness":255}"#),
            Some(Rgb(255, 0, 0))
        );
        // From black.
        assert_eq!(
            run(
                Rgb(0, 0, 0),
                r#"{"state":"ON","color":{"r":9,"g":255,"b":0}}"#
            ),
            Some(Rgb(9, 255, 0))
        );
        let v: Value = serde_json::from_str(&light_state(old)).unwrap();
        assert_eq!(v["brightness"], 128);
        assert_eq!(v["color"]["r"], 255);
    }

    #[test]
    fn color_payloads() {
        let v: Value = serde_json::from_str(&color_payload(Some([255, 0, 10]))).unwrap();
        assert_eq!(v["hex"], "#FF000A");
        assert_eq!(v["rgb_color"], json!([255, 0, 10]));
        assert_eq!(v["lamp_rgb_color"][0], 255);
        let v: Value = serde_json::from_str(&color_payload(None)).unwrap();
        assert!(v["hex"].is_null() && v["lamp_rgb_color"].is_null());
    }
}
