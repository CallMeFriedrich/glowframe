//! Contents of the settings window (SPEC §7). Edits `Settings` in place; the
//! app applies and saves changes immediately.

use egui::{Color32, RichText, Ui};

use super::hotkey_rec::{self, RecordError};
use crate::i18n::I18n;
use crate::settings::model::{
    BackgroundMode, ColorMode, GoveeRole, Language, LyricsStyle, PalettePreset, Rgb, WordColorMode,
};
use crate::settings::{MonitorMode, Settings};

pub const ACCENT: Color32 = Color32::from_rgb(0xFF, 0x2E, 0xA6);
const MUTED: Color32 = Color32::from_rgb(0x9A, 0x98, 0xA6);
const WARN: Color32 = Color32::from_rgb(0xFF, 0xB0, 0x3B);

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub id: String,
    pub label: String,
    pub primary: bool,
}

pub struct PanelInfo<'a> {
    pub monitors: &'a [MonitorInfo],
    pub hotkey_error: Option<&'a str>,
    pub recording: bool,
    pub record_error: Option<RecordError>,
    pub update: &'a UpdateView,
    /// Problem with the picked background image, already localized.
    pub image_note: Option<&'a str>,
    pub remote: &'a RemoteView,
}

/// Remote control state for the settings (SPEC §6.6 v1.9).
#[derive(Debug, Clone, Default)]
pub struct RemoteView {
    /// Phone link while the server runs (shown as QR code).
    pub url: Option<String>,
    pub web_error: Option<String>,
    pub mqtt: Option<crate::remote::mqtt::MqttStatus>,
    /// Govee devices and search state (SPEC §6.8).
    pub govee: crate::govee::GoveeView,
    /// A password is stored (DPAPI).
    pub password_saved: bool,
}

/// Update state shown in the settings (SPEC §6.5 v1.5).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum UpdateView {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Newer version available (version text).
    Available(String),
    Installing,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEvent {
    StartRecording,
    Recorded(String),
    CancelRecording,
    RecordFailed(RecordError),
    CheckUpdates,
    InstallUpdate,
    PickBackground,
    /// New secret for the phone link (old links stop working).
    NewWebToken,
    /// New MQTT password to protect and store.
    MqttPassword(String),
    /// Look for Govee devices.
    SearchGovee,
}

pub fn show(ui: &mut Ui, s: &mut Settings, i18n: &I18n, info: &PanelInfo) -> Vec<PanelEvent> {
    let mut events = Vec::new();
    let german = i18n.language() == Language::De;
    if info.recording {
        record_keys(ui, &mut events);
    }

    // Header: title left, language switch right.
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("Glowframe · {}", i18n.t("settings.title")))
                .size(22.0)
                .strong(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for (lang, label) in [(Language::En, "EN"), (Language::De, "DE")] {
                let active = i18n.language() == lang;
                if ui
                    .selectable_label(active, RichText::new(label).strong())
                    .clicked()
                {
                    s.language = Some(lang);
                }
                if lang == Language::En {
                    ui.label(RichText::new("|").color(MUTED));
                }
            }
        });
    });
    ui.label(
        RichText::new(i18n.t("settings.autosave"))
            .color(MUTED)
            .size(13.0),
    );
    ui.add_space(8.0);

    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            section(ui, i18n.t("settings.general"), |ui| {
                grid(ui, "general", |ui| {
                    ui.label(i18n.t("settings.hotkey"));
                    ui.horizontal(|ui| {
                        if info.recording {
                            ui.label(
                                RichText::new(i18n.t("settings.hotkey_recording")).color(ACCENT),
                            );
                        } else {
                            ui.label(
                                RichText::new(hotkey_rec::display(&s.hotkey, german)).strong(),
                            );
                            if ui.button(i18n.t("settings.hotkey_change")).clicked() {
                                events.push(PanelEvent::StartRecording);
                            }
                        }
                    });
                    ui.end_row();
                });
                let note = match info.record_error {
                    Some(RecordError::NeedModifier) => {
                        Some(i18n.t("settings.hotkey_need_modifier"))
                    }
                    Some(RecordError::Unsupported) => Some(i18n.t("settings.hotkey_unsupported")),
                    None => info.hotkey_error.map(|_| i18n.t("settings.hotkey_taken")),
                };
                if let Some(note) = note {
                    ui.label(RichText::new(note).color(WARN));
                }
                ui.checkbox(&mut s.autostart, i18n.t("settings.autostart"));
                ui.add_space(4.0);
                update_row(ui, i18n, info.update, &mut events);
            });

            section(ui, i18n.t("settings.monitors"), |ui| {
                grid(ui, "monitors", |ui| {
                    for (i, m) in info.monitors.iter().enumerate() {
                        let mut label =
                            format!("{} {} · {}", i18n.t("settings.monitor"), i + 1, m.label);
                        if m.primary {
                            label.push_str(&format!(" ({})", i18n.t("settings.primary")));
                        }
                        ui.label(label);
                        let mut mode = s.monitor_mode(&m.id, m.primary);
                        let before = mode;
                        egui::ComboBox::from_id_salt(("monitor", &m.id))
                            .selected_text(mode_label(i18n, mode))
                            .show_ui(ui, |ui| {
                                for opt in [
                                    MonitorMode::Animation,
                                    MonitorMode::Black,
                                    MonitorMode::Free,
                                ] {
                                    ui.selectable_value(&mut mode, opt, mode_label(i18n, opt));
                                }
                            });
                        if mode != before {
                            s.monitors.insert(m.id.clone(), mode);
                        }
                        ui.end_row();
                    }
                });
                // Linked monitors (SPEC §5.1 v1.11).
                ui.add_space(6.0);
                ui.checkbox(&mut s.link_monitors, i18n.t("settings.link_monitors"));
                if s.link_monitors && info.monitors.len() > 1 {
                    ui.indent("main_monitor", |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(i18n.t("settings.main_monitor"));
                            for (i, m) in info.monitors.iter().enumerate() {
                                let is_main = match &s.main_monitor {
                                    Some(id) => *id == m.id,
                                    None => m.primary,
                                };
                                let text = format!("{} {}", i18n.t("settings.monitor"), i + 1);
                                if ui.radio(is_main, text).clicked() {
                                    s.main_monitor = Some(m.id.clone());
                                }
                            }
                        });
                    });
                }
            });

            section(ui, i18n.t("settings.view"), |ui| {
                grid(ui, "view", |ui| {
                    ui.label(i18n.t("settings.cover_delay"));
                    ui.add(egui::Slider::new(&mut s.cover_view_delay_s, 2..=60).suffix(" s"));
                    ui.end_row();
                });
                ui.checkbox(&mut s.show_clock, i18n.t("settings.show_clock"));
            });

            section(ui, i18n.t("settings.background"), |ui| {
                let b = &mut s.background;
                ui.horizontal_wrapped(|ui| {
                    for (mode, key) in [
                        (BackgroundMode::Black, "settings.bg_black"),
                        (BackgroundMode::Wallpaper, "settings.bg_wallpaper"),
                        (BackgroundMode::Image, "settings.bg_image"),
                        (BackgroundMode::Transparent, "settings.bg_transparent"),
                    ] {
                        ui.radio_value(&mut b.mode, mode, i18n.t(key));
                    }
                });
                if b.mode == BackgroundMode::Image {
                    ui.horizontal(|ui| {
                        if ui.button(i18n.t("settings.bg_pick")).clicked() {
                            events.push(PanelEvent::PickBackground);
                        }
                        if b.image_file.is_none() {
                            ui.label(RichText::new(i18n.t("settings.bg_no_image")).color(MUTED));
                        }
                    });
                }
                if let Some(note) = info.image_note {
                    ui.label(RichText::new(note).color(WARN));
                }
                ui.add_enabled_ui(b.mode != BackgroundMode::Black, |ui| {
                    grid(ui, "background", |ui| {
                        ui.label(i18n.t("settings.bg_dim"));
                        ui.add(egui::Slider::new(&mut b.dim, 0..=90).suffix(" %"));
                        ui.end_row();
                    });
                });
                ui.checkbox(&mut b.keep_taskbar, i18n.t("settings.bg_taskbar"));
            });

            section(ui, i18n.t("settings.frame"), |ui| {
                let f = &mut s.frame;
                grid(ui, "frame", |ui| {
                    for (key, value) in [
                        ("settings.brightness", &mut f.brightness),
                        ("settings.width", &mut f.width),
                        ("settings.speed", &mut f.speed),
                        ("settings.beat", &mut f.beat),
                    ] {
                        ui.label(i18n.t(key));
                        ui.add(egui::Slider::new(value, 0..=100).suffix(" %"));
                        ui.end_row();
                    }
                    ui.label(i18n.t("settings.color_mode"));
                    ui.horizontal(|ui| {
                        ui.radio_value(
                            &mut f.color_mode,
                            ColorMode::Cover,
                            i18n.t("settings.color_cover"),
                        );
                        ui.radio_value(
                            &mut f.color_mode,
                            ColorMode::Palette,
                            i18n.t("settings.color_palette"),
                        );
                    });
                    ui.end_row();
                    if f.color_mode == ColorMode::Palette {
                        ui.label(i18n.t("settings.palette"));
                        egui::ComboBox::from_id_salt("palette")
                            .selected_text(preset_label(i18n, f.palette))
                            .show_ui(ui, |ui| {
                                for p in [
                                    PalettePreset::NeonPink,
                                    PalettePreset::Ocean,
                                    PalettePreset::Sunset,
                                    PalettePreset::Mono,
                                    PalettePreset::Custom,
                                ] {
                                    ui.selectable_value(&mut f.palette, p, preset_label(i18n, p));
                                }
                            });
                        ui.end_row();
                        if f.palette == PalettePreset::Custom {
                            ui.label("");
                            ui.horizontal(|ui| {
                                for c in &mut f.custom_colors {
                                    let mut rgb = [c.0, c.1, c.2];
                                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                                        .changed()
                                    {
                                        *c = Rgb(rgb[0], rgb[1], rgb[2]);
                                    }
                                }
                            });
                            ui.end_row();
                        }
                    }
                });
            });

            section(ui, i18n.t("settings.lyrics"), |ui| {
                let l = &mut s.lyrics;
                ui.checkbox(&mut l.enabled, i18n.t("settings.lyrics_enabled"));
                ui.add_enabled_ui(l.enabled, |ui| {
                    ui.indent("lyrics_sub", |ui| {
                        ui.checkbox(&mut l.in_player, i18n.t("settings.lyrics_player"));
                        ui.checkbox(&mut l.in_cover, i18n.t("settings.lyrics_cover"));
                        ui.horizontal_wrapped(|ui| {
                            ui.label(i18n.t("settings.lyrics_style"));
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Classic,
                                i18n.t("settings.style_classic"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Messages,
                                i18n.t("settings.style_messages"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Constellation,
                                i18n.t("settings.style_constellation"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::ConstellationV2,
                                i18n.t("settings.style_constellation2"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Code,
                                i18n.t("settings.style_code"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::OneWord,
                                i18n.t("settings.style_word"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Cassette,
                                i18n.t("settings.style_cassette"),
                            );
                            ui.radio_value(
                                &mut l.style,
                                LyricsStyle::Karaoke,
                                i18n.t("settings.style_karaoke"),
                            );
                        });
                        // Constellation V2: words visible at once (5-40).
                        ui.horizontal(|ui| {
                            ui.label(i18n.t("settings.chain_words"));
                            ui.add(egui::Slider::new(&mut l.chain_words, 5..=40));
                        });
                        // One word: color mode (Tab cycles it in the view).
                        ui.horizontal_wrapped(|ui| {
                            ui.label(i18n.t("settings.word_colors"));
                            ui.radio_value(
                                &mut l.word_colors,
                                WordColorMode::Cover,
                                i18n.t("settings.word_cover"),
                            );
                            ui.radio_value(
                                &mut l.word_colors,
                                WordColorMode::Custom,
                                i18n.t("settings.word_custom"),
                            );
                            ui.add_enabled_ui(l.word_colors == WordColorMode::Custom, |ui| {
                                for c in [&mut l.word_a, &mut l.word_b] {
                                    let mut rgb = [c.0, c.1, c.2];
                                    if egui::color_picker::color_edit_button_srgb(ui, &mut rgb)
                                        .changed()
                                    {
                                        *c = Rgb(rgb[0], rgb[1], rgb[2]);
                                    }
                                }
                            });
                            ui.radio_value(
                                &mut l.word_colors,
                                WordColorMode::CoverPair,
                                i18n.t("settings.word_cover_pair"),
                            );
                        });
                        ui.label(
                            egui::RichText::new(i18n.t("settings.word_hint"))
                                .small()
                                .weak(),
                        );
                    });
                    egui::CollapsingHeader::new(i18n.t("settings.advanced"))
                        .id_salt("lyrics_advanced")
                        .show(ui, |ui| {
                            grid(ui, "lyrics_adv", |ui| {
                                ui.label(i18n.t("settings.offset"));
                                ui.add(
                                    egui::Slider::new(&mut l.offset_ms, -2000..=2000)
                                        .suffix(" ms")
                                        .step_by(50.0),
                                );
                                ui.end_row();
                            });
                        });
                });
            });

            section(ui, i18n.t("settings.cover"), |ui| {
                ui.checkbox(&mut s.hd_cover, i18n.t("settings.hd_cover"));
            });

            section(ui, i18n.t("settings.auto_title"), |ui| {
                ui.checkbox(&mut s.auto.enabled, i18n.t("settings.auto_enabled"));
                ui.add_enabled_ui(s.auto.enabled, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(i18n.t("settings.auto_styles"));
                        for (style, key) in [
                            (LyricsStyle::Classic, "settings.style_classic"),
                            (LyricsStyle::Messages, "settings.style_messages"),
                            (LyricsStyle::Constellation, "settings.style_constellation"),
                            (
                                LyricsStyle::ConstellationV2,
                                "settings.style_constellation2",
                            ),
                            (LyricsStyle::Code, "settings.style_code"),
                            (LyricsStyle::OneWord, "settings.style_word"),
                            (LyricsStyle::Cassette, "settings.style_cassette"),
                            (LyricsStyle::Karaoke, "settings.style_karaoke"),
                        ] {
                            let mut on = s.auto.styles.contains(&style);
                            if ui.checkbox(&mut on, i18n.t(key)).changed() {
                                if on {
                                    s.auto.styles.push(style);
                                    s.auto.styles.sort_by_key(|x| {
                                        LyricsStyle::ALL.iter().position(|y| y == x)
                                    });
                                } else {
                                    s.auto.styles.retain(|x| *x != style);
                                }
                            }
                        }
                    });
                });
            });

            section(ui, i18n.t("settings.remote"), |ui| {
                remote_section(ui, s, i18n, info.remote, &mut events);
            });

            section(ui, i18n.t("settings.govee"), |ui| {
                govee_section(ui, s, i18n, &info.remote.govee, &mut events);
            });
        });
    events
}

/// Captures the next key press while recording a hotkey.
fn record_keys(ui: &mut Ui, events: &mut Vec<PanelEvent>) {
    ui.input_mut(|input| {
        let mut done = None;
        input.events.retain(|e| match e {
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } => {
                if done.is_none() {
                    done = Some(if *key == egui::Key::Escape {
                        PanelEvent::CancelRecording
                    } else {
                        match hotkey_rec::combo_string(*modifiers, *key) {
                            Ok(s) => PanelEvent::Recorded(s),
                            Err(err) => PanelEvent::RecordFailed(err),
                        }
                    });
                }
                false
            }
            egui::Event::Key { .. } | egui::Event::Text(_) => false,
            _ => true,
        });
        if let Some(e) = done {
            events.push(e);
        }
    });
}

/// Phone page with QR code and Home Assistant via MQTT (SPEC §6.6 v1.9).
fn remote_section(
    ui: &mut Ui,
    s: &mut Settings,
    i18n: &I18n,
    view: &RemoteView,
    events: &mut Vec<PanelEvent>,
) {
    let r = &mut s.remote;
    ui.checkbox(&mut r.web_enabled, i18n.t("settings.web_enabled"));
    if r.web_enabled {
        ui.indent("web", |ui| {
            ui.horizontal(|ui| {
                ui.label(i18n.t("settings.web_port"));
                ui.add(egui::DragValue::new(&mut r.web_port).range(1024..=65535));
            });
            if let Some(e) = &view.web_error {
                ui.label(RichText::new(i18n.tf("settings.web_error", &[("error", e)])).color(WARN));
            }
            match &view.url {
                Some(url) => {
                    ui.label(i18n.t("settings.web_scan"));
                    qr(ui, url);
                    ui.add(
                        egui::Label::new(RichText::new(url).monospace().small()).selectable(true),
                    );
                    if ui.button(i18n.t("settings.web_new_token")).clicked() {
                        events.push(PanelEvent::NewWebToken);
                    }
                }
                None if view.web_error.is_none() => {
                    ui.label(RichText::new(i18n.t("settings.web_no_ip")).color(WARN));
                }
                None => {}
            }
            ui.label(
                RichText::new(i18n.t("settings.web_firewall"))
                    .small()
                    .color(MUTED),
            );
        });
    }
    ui.add_space(8.0);
    ui.checkbox(&mut r.mqtt_enabled, i18n.t("settings.mqtt_enabled"));
    if r.mqtt_enabled {
        ui.indent("mqtt", |ui| {
            grid(ui, "mqtt_grid", |ui| {
                ui.label(i18n.t("settings.mqtt_host"));
                ui.add(egui::TextEdit::singleline(&mut r.mqtt_host).hint_text("192.168.1.10"));
                ui.end_row();
                ui.label(i18n.t("settings.mqtt_port"));
                ui.add(egui::DragValue::new(&mut r.mqtt_port).range(1..=65535));
                ui.end_row();
                ui.label(i18n.t("settings.mqtt_user"));
                ui.text_edit_singleline(&mut r.mqtt_user);
                ui.end_row();
                ui.label(i18n.t("settings.mqtt_password"));
                ui.horizontal(|ui| {
                    // Typed text stays in egui memory until "save".
                    let id = egui::Id::unique("mqtt_pw_input");
                    let mut text: String = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
                    let hint = if view.password_saved {
                        i18n.t("settings.mqtt_pw_saved")
                    } else {
                        ""
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .password(true)
                            .hint_text(hint),
                    );
                    if ui
                        .add_enabled(
                            !text.is_empty(),
                            egui::Button::new(i18n.t("settings.mqtt_save_pw")),
                        )
                        .clicked()
                    {
                        events.push(PanelEvent::MqttPassword(std::mem::take(&mut text)));
                    }
                    ui.data_mut(|d| d.insert_temp(id, text));
                });
                ui.end_row();
            });
            if let Some(st) = &view.mqtt {
                use crate::remote::mqtt::MqttStatus;
                let (text, color) = match st {
                    MqttStatus::Connecting => {
                        (i18n.t("settings.mqtt_connecting").to_string(), MUTED)
                    }
                    MqttStatus::Connected => {
                        (i18n.t("settings.mqtt_connected").to_string(), ACCENT)
                    }
                    MqttStatus::Failed(e) => {
                        (i18n.tf("settings.mqtt_failed", &[("error", e)]), WARN)
                    }
                };
                ui.label(RichText::new(text).color(color));
                // Keep the status line current.
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
        });
    }
}

/// Govee lamps over the LAN API (SPEC §6.8 v1.14).
fn govee_section(
    ui: &mut Ui,
    s: &mut Settings,
    i18n: &I18n,
    view: &crate::govee::GoveeView,
    events: &mut Vec<PanelEvent>,
) {
    let note = |ui: &mut Ui, key: &str| {
        ui.label(RichText::new(i18n.t(key)).small().color(MUTED));
    };
    let g = &mut s.govee;
    ui.checkbox(&mut g.enabled, i18n.t("settings.govee_enabled"));
    note(ui, "settings.govee_hint");
    if !g.enabled {
        return;
    }
    ui.indent("govee", |ui| {
        grid(ui, "govee_grid", |ui| {
            ui.label(i18n.t("settings.brightness"));
            ui.add(egui::Slider::new(&mut g.brightness, 1..=100).suffix(" %"));
            ui.end_row();
            for d in &view.devices {
                ui.label(format!("{}\n{}", d.name(), d.ip));
                let mut role = g.roles.get(&d.id).copied().unwrap_or_default();
                let before = role;
                egui::ComboBox::from_id_salt(("govee", &d.id))
                    .selected_text(role_label(i18n, role))
                    .show_ui(ui, |ui| {
                        for r in [
                            GoveeRole::Auto,
                            GoveeRole::Main,
                            GoveeRole::Second,
                            GoveeRole::Off,
                        ] {
                            ui.selectable_value(&mut role, r, role_label(i18n, r));
                        }
                    });
                if role != before {
                    g.roles.insert(d.id.clone(), role);
                }
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            let button = egui::Button::new(i18n.t("settings.govee_search"));
            if ui.add_enabled(!view.searching, button).clicked() {
                events.push(PanelEvent::SearchGovee);
            }
            if view.searching {
                ui.label(RichText::new(i18n.t("settings.govee_searching")).color(MUTED));
            }
        });
        if let Some(e) = &view.port_error {
            ui.label(RichText::new(i18n.tf("settings.govee_port", &[("error", e)])).color(WARN));
        }
        if !view.searching && !view.devices.iter().any(|d| d.answered) {
            ui.label(RichText::new(i18n.t("settings.govee_none")).color(WARN));
        }
        if !view.devices.is_empty() {
            note(ui, "settings.govee_auto_hint");
        }
        ui.checkbox(&mut g.beat, i18n.t("settings.govee_beat"));
        ui.label(
            RichText::new(i18n.t("settings.govee_beat_hint"))
                .small()
                .color(if g.beat { WARN } else { MUTED }),
        );
        ui.horizontal(|ui| {
            ui.label(i18n.t("settings.govee_ips"));
            // Kept in egui memory until the field is left: half an address
            // is often a valid one of another device.
            let id = egui::Id::unique("govee_ips_input");
            let mut text = ui
                .data_mut(|d| d.get_temp(id))
                .unwrap_or_else(|| g.ips.clone());
            let r = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .id(id)
                    .hint_text("192.168.1.23"),
            );
            if r.has_focus() {
                ui.data_mut(|d| d.insert_temp(id, text));
            } else {
                if r.lost_focus() {
                    g.ips = text.trim().to_string();
                }
                ui.data_mut(|d| d.remove::<String>(id));
            }
        });
        note(ui, "settings.govee_ips_hint");
    });
}

fn role_label(i18n: &I18n, r: GoveeRole) -> &str {
    i18n.t(match r {
        GoveeRole::Auto => "settings.govee_auto",
        GoveeRole::Main => "settings.govee_main",
        GoveeRole::Second => "settings.govee_second",
        GoveeRole::Off => "settings.govee_off",
    })
}

/// QR code of `text`, drawn with dark modules on white (quiet zone 2).
fn qr(ui: &mut Ui, text: &str) {
    let Ok(code) = qrcode::QrCode::new(text.as_bytes()) else {
        return;
    };
    let n = code.width();
    let quiet = 2;
    let cell = 5.0;
    let size = (n + 2 * quiet) as f32 * cell;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 6.0, Color32::WHITE);
    for y in 0..n {
        for x in 0..n {
            if code[(x, y)] == qrcode::Color::Dark {
                let min =
                    rect.min + egui::vec2((x + quiet) as f32 * cell, (y + quiet) as f32 * cell);
                painter.rect_filled(
                    egui::Rect::from_min_size(min, egui::vec2(cell, cell)),
                    0.0,
                    Color32::BLACK,
                );
            }
        }
    }
}

/// Version, "check for updates" and install button (SPEC §6.5 v1.5).
fn update_row(ui: &mut Ui, i18n: &I18n, state: &UpdateView, events: &mut Vec<PanelEvent>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(i18n.tf(
                "settings.version",
                &[("version", env!("CARGO_PKG_VERSION"))],
            ))
            .color(MUTED),
        );
        let busy = matches!(state, UpdateView::Checking | UpdateView::Installing);
        if ui
            .add_enabled(!busy, egui::Button::new(i18n.t("settings.update_check")))
            .clicked()
        {
            events.push(PanelEvent::CheckUpdates);
        }
    });
    match state {
        UpdateView::Idle => {}
        UpdateView::Checking => {
            ui.label(RichText::new(i18n.t("settings.update_checking")).color(MUTED));
        }
        UpdateView::UpToDate => {
            ui.label(RichText::new(i18n.t("settings.update_uptodate")).color(MUTED));
        }
        UpdateView::Available(v) => {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(i18n.tf("settings.update_available", &[("version", v)]))
                        .color(ACCENT),
                );
                if ui.button(i18n.t("settings.update_install")).clicked() {
                    events.push(PanelEvent::InstallUpdate);
                }
            });
        }
        UpdateView::Installing => {
            ui.label(RichText::new(i18n.t("settings.update_installing")).color(ACCENT));
        }
        UpdateView::Failed(e) => {
            ui.label(RichText::new(i18n.tf("settings.update_failed", &[("error", e)])).color(WARN));
        }
    }
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).size(16.0).strong().color(ACCENT));
    egui::Frame::new()
        .fill(Color32::from_rgb(0x1C, 0x1B, 0x22))
        .corner_radius(10.0)
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

fn grid(ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
    egui::Grid::new(id)
        .num_columns(2)
        .spacing([24.0, 12.0])
        .min_col_width(170.0)
        .show(ui, add);
}

fn mode_label(i18n: &I18n, m: MonitorMode) -> &str {
    i18n.t(match m {
        MonitorMode::Animation => "settings.mode_animation",
        MonitorMode::Black => "settings.mode_black",
        MonitorMode::Free => "settings.mode_free",
    })
}

fn preset_label(i18n: &I18n, p: PalettePreset) -> &str {
    i18n.t(match p {
        PalettePreset::NeonPink => "settings.preset_neon_pink",
        PalettePreset::Ocean => "settings.preset_ocean",
        PalettePreset::Sunset => "settings.preset_sunset",
        PalettePreset::Mono => "settings.preset_mono",
        PalettePreset::Custom => "settings.preset_custom",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The typed Govee address is stored when the field is left, not while
    /// typing (half an address is often a valid one).
    #[test]
    fn govee_address_is_stored_on_leaving_the_field() {
        let i18n = I18n::new(Language::De);
        let ctx = egui::Context::default();
        let mut s = Settings::default();
        s.govee.enabled = true;
        let view = crate::govee::GoveeView {
            devices: ["A", "B"]
                .map(|id| crate::govee::GoveeDevice {
                    id: id.into(),
                    ip: std::net::Ipv4Addr::new(192, 168, 1, 23),
                    sku: "H6159".into(),
                    answered: true,
                })
                .to_vec(),
            ..Default::default()
        };
        let id = egui::Id::unique("govee_ips_input");
        let frame = |events: Vec<egui::Event>, s: &mut Settings| {
            let raw = egui::RawInput {
                events,
                focused: true,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                govee_section(ui, s, &i18n, &view, &mut Vec::new());
            });
            // Nothing is painted here.
            out.textures_delta.clear();
        };
        frame(Vec::new(), &mut s);
        ctx.memory_mut(|m| m.request_focus(id));
        frame(Vec::new(), &mut s);
        frame(vec![egui::Event::Text("192.168.1.5".into())], &mut s);
        frame(Vec::new(), &mut s);
        assert_eq!(s.govee.ips, "");
        ctx.memory_mut(|m| m.surrender_focus(id));
        frame(Vec::new(), &mut s);
        frame(Vec::new(), &mut s);
        assert_eq!(s.govee.ips, "192.168.1.5");
    }
}
