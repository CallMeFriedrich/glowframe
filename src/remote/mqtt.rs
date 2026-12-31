//! Home Assistant via MQTT (SPEC §6.6): a minimal MQTT 3.1.1 client
//! (QoS 0, keepalive, last will, reconnect) that announces Glowframe with
//! MQTT discovery as a device with a style select, two switches and two
//! color sensors.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::{RemoteCommand, RemoteState, SharedState, lamp_color, read, style_index};
use crate::settings::model::LyricsStyle;

const KEEPALIVE: u16 = 60;
const PING_EVERY: Duration = Duration::from_secs(30);
const DISCOVERY: &str = "homeassistant";
/// Topics of the main and secondary color.
const COLOR_KEYS: [&str; 2] = ["color_main", "color_second"];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MqttStatus {
    #[default]
    Connecting,
    Connected,
    Failed(String),
}

/// Connection settings and the localized entity names.
#[derive(Debug, Clone)]
pub struct MqttConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub device_id: String,
    pub name_style: String,
    pub name_show: String,
    pub name_auto: String,
    pub name_color_main: String,
    pub name_color_second: String,
}

pub struct MqttClient {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    status: Arc<Mutex<MqttStatus>>,
}

impl MqttClient {
    pub fn start(
        cfg: MqttConfig,
        state: SharedState,
        send: impl Fn(RemoteCommand) + Send + 'static,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let status = Arc::new(Mutex::new(MqttStatus::Connecting));
        let (flag, st) = (stop.clone(), status.clone());
        let thread = std::thread::Builder::new()
            .name("remote-mqtt".into())
            .spawn(move || run(&cfg, &state, &send, &flag, &st))?;
        Ok(Self {
            stop,
            thread: Some(thread),
            status,
        })
    }

    pub fn status(&self) -> MqttStatus {
        match self.status.lock() {
            Ok(s) => s.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }
}

impl Drop for MqttClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn set_status(status: &Mutex<MqttStatus>, s: MqttStatus) {
    match status.lock() {
        Ok(mut g) => *g = s,
        Err(p) => *p.into_inner() = s,
    }
}

fn run(
    cfg: &MqttConfig,
    state: &SharedState,
    send: &impl Fn(RemoteCommand),
    stop: &AtomicBool,
    status: &Mutex<MqttStatus>,
) {
    let mut backoff = Duration::from_secs(2);
    while !stop.load(Ordering::Relaxed) {
        set_status(status, MqttStatus::Connecting);
        match session(cfg, state, send, stop, status, &mut backoff) {
            Ok(()) => break,
            Err(e) => {
                tracing::warn!(error = %e, "MQTT connection failed");
                set_status(status, MqttStatus::Failed(e));
            }
        }
        // Wait, but stay responsive to a stop.
        let until = Instant::now() + backoff;
        while Instant::now() < until && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(100));
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

fn base(cfg: &MqttConfig) -> String {
    format!("glowframe/{}", cfg.device_id)
}

/// One connection from CONNECT to disconnect or error. `Ok` = stopped.
fn session(
    cfg: &MqttConfig,
    state: &SharedState,
    send: &impl Fn(RemoteCommand),
    stop: &AtomicBool,
    status: &Mutex<MqttStatus>,
    backoff: &mut Duration,
) -> Result<(), String> {
    let addr = (cfg.host.as_str(), cfg.port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("no address")?;
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .map_err(|e| e.to_string())?;
    let _ = stream.set_nodelay(true);
    let b = base(cfg);
    let avail = format!("{b}/availability");
    let client_id = format!("glowframe-{}", cfg.device_id);
    write(
        &mut stream,
        &connect_packet(&client_id, &cfg.user, &cfg.password, &avail, "offline"),
    )?;

    // CONNACK within 5 s.
    let mut buf = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        fill(&mut stream, &mut buf)?;
        if let Some((kind, body)) = take_packet(&mut buf) {
            if kind != 2 {
                return Err(format!("unexpected packet {kind}"));
            }
            match body.get(1).copied() {
                Some(0) => break,
                Some(4) => return Err("bad user name or password".into()),
                Some(5) => return Err("not authorized".into()),
                Some(rc) => return Err(format!("refused ({rc})")),
                None => return Err("short CONNACK".into()),
            }
        }
        if Instant::now() > deadline {
            return Err("no answer from the broker".into());
        }
    }
    set_status(status, MqttStatus::Connected);
    *backoff = Duration::from_secs(2);
    tracing::info!(host = %cfg.host, "MQTT connected");

    let topics = [
        format!("{b}/style/set"),
        format!("{b}/show/set"),
        format!("{b}/auto/set"),
        format!("{DISCOVERY}/status"),
    ];
    write(&mut stream, &subscribe_packet(1, &topics))?;
    let mut last: Option<RemoteState> = None;
    announce(&mut stream, cfg, &read(state))?;
    write(&mut stream, &publish_packet(&avail, b"online", true))?;
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();

    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = write(&mut stream, &publish_packet(&avail, b"offline", true));
            let _ = write(&mut stream, &[0xE0, 0x00]);
            return Ok(());
        }
        let now_state = read(state);
        if last.as_ref() != Some(&now_state) {
            // Options changed (language): announce again.
            if last
                .as_ref()
                .is_some_and(|l| l.style_names != now_state.style_names)
            {
                announce(&mut stream, cfg, &now_state)?;
            }
            publish_state(&mut stream, &b, &now_state)?;
            last = Some(now_state.clone());
            last_sent = Instant::now();
        }
        if last_sent.elapsed() >= PING_EVERY {
            write(&mut stream, &[0xC0, 0x00])?;
            last_sent = Instant::now();
        }
        if last_heard.elapsed() > Duration::from_secs(u64::from(KEEPALIVE) * 3 / 2) {
            return Err("broker stopped answering".into());
        }
        fill(&mut stream, &mut buf)?;
        while let Some((kind, body)) = take_packet(&mut buf) {
            last_heard = Instant::now();
            if kind != 3 {
                continue;
            }
            let Some((topic, payload)) = parse_publish(&body) else {
                continue;
            };
            if topic == format!("{DISCOVERY}/status") {
                // Home Assistant restarted: announce again.
                if payload == b"online" {
                    announce(&mut stream, cfg, &now_state)?;
                    publish_state(&mut stream, &b, &now_state)?;
                    write(&mut stream, &publish_packet(&avail, b"online", true))?;
                }
                continue;
            }
            if let Some(cmd) = command_from(&b, &topic, &payload, &now_state.style_names) {
                tracing::info!(?cmd, "MQTT command");
                send(cmd);
            }
        }
    }
}

fn write(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    stream.write_all(bytes).map_err(|e| e.to_string())
}

/// Reads what is available (up to the read timeout) into `buf`.
fn fill(stream: &mut TcpStream, buf: &mut Vec<u8>) -> Result<(), String> {
    let mut chunk = [0u8; 2048];
    match stream.read(&mut chunk) {
        Ok(0) => Err("connection closed".into()),
        Ok(n) => {
            buf.extend_from_slice(&chunk[..n]);
            Ok(())
        }
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn publish_state(stream: &mut TcpStream, b: &str, s: &RemoteState) -> Result<(), String> {
    let style = s
        .style_names
        .get(style_index(s.style))
        .cloned()
        .unwrap_or_default();
    let on = |v: bool| if v { &b"ON"[..] } else { &b"OFF"[..] };
    write(
        stream,
        &publish_packet(&format!("{b}/style"), style.as_bytes(), true),
    )?;
    write(
        stream,
        &publish_packet(&format!("{b}/show"), on(s.show), true),
    )?;
    write(
        stream,
        &publish_packet(&format!("{b}/auto"), on(s.auto), true),
    )?;
    for (i, key) in COLOR_KEYS.iter().enumerate() {
        let payload = color_payload(s.colors.map(|c| c[i]));
        write(
            stream,
            &publish_packet(&format!("{b}/{key}"), payload.as_bytes(), true),
        )?;
    }
    Ok(())
}

/// JSON of a color sensor: the state (`hex`) and its attributes. `null`
/// makes the sensor "unknown" in Home Assistant.
fn color_payload(color: Option<[u8; 3]>) -> String {
    serde_json::json!({
        "hex": color.map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}")),
        "rgb_color": color,
        "lamp_rgb_color": color.map(lamp_color),
    })
    .to_string()
}

/// MQTT discovery: one select, two switches and two sensors on one device.
fn announce(stream: &mut TcpStream, cfg: &MqttConfig, s: &RemoteState) -> Result<(), String> {
    for (topic, payload) in discovery(cfg, &s.style_names) {
        write(stream, &publish_packet(&topic, payload.as_bytes(), true))?;
    }
    Ok(())
}

/// Discovery topics and payloads (pure, for tests).
pub fn discovery(cfg: &MqttConfig, style_names: &[String]) -> Vec<(String, String)> {
    let b = base(cfg);
    let id = &cfg.device_id;
    let device = serde_json::json!({
        "identifiers": [format!("glowframe_{id}")],
        "name": "Glowframe",
        "manufacturer": "Glowframe",
        "model": "Glowframe",
        "sw_version": env!("CARGO_PKG_VERSION"),
    });
    let common = |key: &str, name: &str, icon: &str| {
        serde_json::json!({
            "name": name,
            "unique_id": format!("glowframe_{id}_{key}"),
            "object_id": format!("glowframe_{key}"),
            "icon": icon,
            "command_topic": format!("{b}/{key}/set"),
            "state_topic": format!("{b}/{key}"),
            "availability_topic": format!("{b}/availability"),
            "device": device,
        })
    };
    let mut style = common("style", &cfg.name_style, "mdi:music-note");
    style["options"] = serde_json::json!(style_names);
    let show = common("show", &cfg.name_show, "mdi:television-play");
    let auto = common("auto", &cfg.name_auto, "mdi:shuffle-variant");
    let sensor = |key: &str, name: &str| {
        let payload = serde_json::json!({
            "name": name,
            "unique_id": format!("glowframe_{id}_{key}"),
            // Older Home Assistant versions read `object_id`, newer ones
            // `default_entity_id`.
            "object_id": format!("glowframe_{key}"),
            "default_entity_id": format!("sensor.glowframe_{key}"),
            "icon": "mdi:palette",
            "state_topic": format!("{b}/{key}"),
            "value_template": "{{ value_json.hex }}",
            "json_attributes_topic": format!("{b}/{key}"),
            "availability_topic": format!("{b}/availability"),
            "device": device,
        });
        (
            format!("{DISCOVERY}/sensor/glowframe_{id}/{key}/config"),
            payload.to_string(),
        )
    };
    vec![
        (
            format!("{DISCOVERY}/select/glowframe_{id}/style/config"),
            style.to_string(),
        ),
        (
            format!("{DISCOVERY}/switch/glowframe_{id}/show/config"),
            show.to_string(),
        ),
        (
            format!("{DISCOVERY}/switch/glowframe_{id}/auto/config"),
            auto.to_string(),
        ),
        sensor(COLOR_KEYS[0], &cfg.name_color_main),
        sensor(COLOR_KEYS[1], &cfg.name_color_second),
    ]
}

/// Command for a message on one of our `/set` topics.
pub fn command_from(
    base: &str,
    topic: &str,
    payload: &[u8],
    style_names: &[String],
) -> Option<RemoteCommand> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    let rest = topic.strip_prefix(base)?;
    let on = match text {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    };
    match rest {
        "/style/set" => {
            let i = style_names.iter().position(|n| n == text)?;
            LyricsStyle::ALL.get(i).copied().map(RemoteCommand::Style)
        }
        "/show/set" => on.map(RemoteCommand::Show),
        "/auto/set" => on.map(RemoteCommand::Auto),
        _ => None,
    }
}

// ----- packet encoding / decoding (MQTT 3.1.1) -----

fn remaining_length(mut n: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = (n % 128) as u8;
        n /= 128;
        if n > 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
}

fn string(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&(s.len() as u16).to_be_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn packet(header: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![header];
    remaining_length(body.len(), &mut out);
    out.extend_from_slice(body);
    out
}

pub fn connect_packet(
    client_id: &str,
    user: &str,
    password: &str,
    will_topic: &str,
    will: &str,
) -> Vec<u8> {
    let mut body = Vec::new();
    string("MQTT", &mut body);
    body.push(4); // protocol level 3.1.1
    let mut flags = 0x02 | 0x04 | 0x20; // clean session, will, will retain
    if !user.is_empty() {
        flags |= 0x80;
        if !password.is_empty() {
            flags |= 0x40;
        }
    }
    body.push(flags);
    body.extend_from_slice(&KEEPALIVE.to_be_bytes());
    string(client_id, &mut body);
    string(will_topic, &mut body);
    string(will, &mut body);
    if !user.is_empty() {
        string(user, &mut body);
        if !password.is_empty() {
            string(password, &mut body);
        }
    }
    packet(0x10, &body)
}

pub fn publish_packet(topic: &str, payload: &[u8], retain: bool) -> Vec<u8> {
    let mut body = Vec::new();
    string(topic, &mut body);
    body.extend_from_slice(payload);
    packet(0x30 | u8::from(retain), &body)
}

pub fn subscribe_packet(id: u16, topics: &[String]) -> Vec<u8> {
    let mut body = id.to_be_bytes().to_vec();
    for t in topics {
        string(t, &mut body);
        body.push(0); // QoS 0
    }
    packet(0x82, &body)
}

/// Removes one complete packet from the front of `buf`: (type, body).
pub fn take_packet(buf: &mut Vec<u8>) -> Option<(u8, Vec<u8>)> {
    let first = *buf.first()?;
    let mut len = 0usize;
    let mut mult = 1usize;
    let mut i = 1;
    loop {
        let byte = *buf.get(i)?;
        len += usize::from(byte & 0x7F) * mult;
        i += 1;
        if byte & 0x80 == 0 {
            break;
        }
        mult *= 128;
        if i > 4 {
            // Malformed length: drop everything.
            buf.clear();
            return None;
        }
    }
    if buf.len() < i + len {
        return None;
    }
    let body = buf[i..i + len].to_vec();
    buf.drain(..i + len);
    Some((first >> 4, body))
}

/// Topic and payload of a PUBLISH body (packet id skipped for QoS > 0).
pub fn parse_publish(body: &[u8]) -> Option<(String, Vec<u8>)> {
    let n = usize::from(u16::from_be_bytes([*body.first()?, *body.get(1)?]));
    let topic = std::str::from_utf8(body.get(2..2 + n)?).ok()?.to_string();
    Some((topic, body.get(2 + n..)?.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> MqttConfig {
        MqttConfig {
            host: "localhost".into(),
            port: 1883,
            user: String::new(),
            password: String::new(),
            device_id: "abcd".into(),
            name_style: "Lyrics style".into(),
            name_show: "Show".into(),
            name_auto: "Auto mode".into(),
            name_color_main: "Main color".into(),
            name_color_second: "Secondary color".into(),
        }
    }

    #[test]
    fn remaining_length_encoding() {
        let enc = |n| {
            let mut v = Vec::new();
            remaining_length(n, &mut v);
            v
        };
        assert_eq!(enc(0), [0x00]);
        assert_eq!(enc(127), [0x7F]);
        assert_eq!(enc(128), [0x80, 0x01]);
        assert_eq!(enc(16_383), [0xFF, 0x7F]);
        assert_eq!(enc(16_384), [0x80, 0x80, 0x01]);
    }

    #[test]
    fn connect_without_credentials() {
        let p = connect_packet("id", "", "", "w", "x");
        assert_eq!(p[0], 0x10);
        // "MQTT", level 4, flags: clean + will + will retain.
        assert_eq!(&p[2..10], &[0, 4, b'M', b'Q', b'T', b'T', 4, 0x26]);
        let with_user = connect_packet("id", "u", "p", "w", "x");
        assert_eq!(with_user[9], 0x26 | 0xC0);
    }

    #[test]
    fn publish_round_trip() {
        let p = publish_packet("a/b", b"hello", true);
        assert_eq!(p[0], 0x31);
        let mut buf = p.clone();
        let (kind, body) = take_packet(&mut buf).unwrap();
        assert_eq!(kind, 3);
        assert!(buf.is_empty());
        let (topic, payload) = parse_publish(&body).unwrap();
        assert_eq!((topic.as_str(), payload.as_slice()), ("a/b", &b"hello"[..]));
    }

    #[test]
    fn partial_packets_wait() {
        let p = publish_packet("t", &[7u8; 300], false);
        let mut buf = p[..100].to_vec();
        assert!(take_packet(&mut buf).is_none());
        assert_eq!(buf.len(), 100);
        buf.extend_from_slice(&p[100..]);
        buf.extend_from_slice(&[0xD0, 0x00]); // PINGRESP behind it
        assert_eq!(take_packet(&mut buf).map(|p| p.0), Some(3));
        assert_eq!(take_packet(&mut buf), Some((13, Vec::new())));
    }

    #[test]
    fn commands_from_topics() {
        let names: Vec<String> = ["A", "B", "C", "D", "E", "F"].map(String::from).to_vec();
        let b = "glowframe/abcd";
        assert_eq!(
            command_from(b, "glowframe/abcd/style/set", b"C", &names),
            Some(RemoteCommand::Style(LyricsStyle::Constellation))
        );
        assert_eq!(
            command_from(b, "glowframe/abcd/show/set", b"ON", &names),
            Some(RemoteCommand::Show(true))
        );
        assert_eq!(
            command_from(b, "glowframe/abcd/auto/set", b"OFF", &names),
            Some(RemoteCommand::Auto(false))
        );
        assert_eq!(
            command_from(b, "glowframe/other/show/set", b"ON", &names),
            None
        );
        assert_eq!(
            command_from(b, "glowframe/abcd/style/set", b"Z", &names),
            None
        );
    }

    #[test]
    fn discovery_payloads() {
        let names: Vec<String> = ["A", "B"].map(String::from).to_vec();
        let d = discovery(&cfg(), &names);
        assert_eq!(d.len(), 5);
        assert_eq!(d[0].0, "homeassistant/select/glowframe_abcd/style/config");
        let v: serde_json::Value = serde_json::from_str(&d[0].1).unwrap();
        assert_eq!(v["options"][1], "B");
        assert_eq!(v["command_topic"], "glowframe/abcd/style/set");
        assert_eq!(v["device"]["identifiers"][0], "glowframe_abcd");
        assert_eq!(
            d[3].0,
            "homeassistant/sensor/glowframe_abcd/color_main/config"
        );
        let v: serde_json::Value = serde_json::from_str(&d[3].1).unwrap();
        assert_eq!(v["state_topic"], "glowframe/abcd/color_main");
        assert!(v.get("command_topic").is_none());
    }

    #[test]
    fn color_payloads() {
        let v: serde_json::Value =
            serde_json::from_str(&color_payload(Some([255, 0, 10]))).unwrap();
        assert_eq!(v["hex"], "#FF000A");
        assert_eq!(v["rgb_color"], serde_json::json!([255, 0, 10]));
        assert_eq!(v["lamp_rgb_color"][0], 255);
        let v: serde_json::Value = serde_json::from_str(&color_payload(None)).unwrap();
        assert!(v["hex"].is_null() && v["lamp_rgb_color"].is_null());
    }

    /// End to end against a fake broker: connect, discovery and state are
    /// published, and a command from "Home Assistant" reaches the app.
    #[test]
    fn session_against_fake_broker() {
        use std::net::TcpListener;
        use std::sync::mpsc;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen_tx, seen_rx) = mpsc::channel::<String>();
        let broker = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut answered = false;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let n = s.read(&mut chunk).unwrap_or(0);
                buf.extend_from_slice(&chunk[..n]);
                while let Some((kind, body)) = take_packet(&mut buf) {
                    match kind {
                        1 => s.write_all(&[0x20, 0x02, 0x00, 0x00]).unwrap(),
                        8 => {
                            s.write_all(&[0x90, 0x03, body[0], body[1], 0x00]).unwrap();
                            // Home Assistant switches the style.
                            s.write_all(&publish_packet("glowframe/abcd/style/set", b"B", false))
                                .unwrap();
                            answered = true;
                        }
                        3 => {
                            let (topic, payload) = parse_publish(&body).unwrap();
                            let _ = seen_tx
                                .send(format!("{topic}={}", String::from_utf8_lossy(&payload)));
                        }
                        _ => {}
                    }
                }
                if answered && n == 0 {
                    break;
                }
            }
        });

        let state: SharedState = Arc::new(Mutex::new(RemoteState {
            style: LyricsStyle::Classic,
            show: true,
            colors: Some([[255, 0, 0], [0, 0, 255]]),
            style_names: ["A", "B", "C", "D", "E", "F"].map(String::from).to_vec(),
            ..Default::default()
        }));
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut c = cfg();
        c.host = "127.0.0.1".into();
        c.port = port;
        let client = MqttClient::start(c, state, move |cmd| {
            let _ = cmd_tx.send(cmd);
        })
        .unwrap();

        let cmd = cmd_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(cmd, RemoteCommand::Style(LyricsStyle::Messages));
        assert_eq!(client.status(), MqttStatus::Connected);
        let mut seen = Vec::new();
        while let Ok(m) = seen_rx.recv_timeout(Duration::from_millis(500)) {
            seen.push(m);
        }
        assert!(
            seen.iter()
                .any(|m| m.starts_with("homeassistant/select/glowframe_abcd/style/config="))
        );
        assert!(seen.contains(&"glowframe/abcd/availability=online".to_string()));
        assert!(seen.contains(&"glowframe/abcd/style=A".to_string()));
        assert!(seen.contains(&"glowframe/abcd/show=ON".to_string()));
        assert!(
            seen.iter()
                .any(|m| m.starts_with("glowframe/abcd/color_second=") && m.contains("#0000FF"))
        );
        drop(client);
        let _ = broker.join();
    }
}
