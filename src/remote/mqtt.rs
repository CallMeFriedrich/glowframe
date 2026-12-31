//! Home Assistant via MQTT (SPEC §6.6): a minimal MQTT 3.1.1 client
//! (QoS 0, keepalive, last will, reconnect) that announces Glowframe with
//! MQTT discovery as one device. Which entities exist and what commands do
//! is decided in `entities`.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::entities::Entity;
use super::{RemoteCommand, SharedState, read};

const KEEPALIVE: u16 = 60;
const PING_EVERY: Duration = Duration::from_secs(30);
const DISCOVERY: &str = "homeassistant";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MqttStatus {
    #[default]
    Connecting,
    Connected,
    Failed(String),
}

/// Connection settings.
#[derive(Debug, Clone)]
pub struct MqttConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub device_id: String,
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

    let topics = [format!("{b}/+/set"), format!("{DISCOVERY}/status")];
    write(&mut stream, &subscribe_packet(1, &topics))?;
    let mut entities = read(state).entities;
    let mut sent = Sent::new();
    publish(&mut stream, cfg, &entities, &mut sent)?;
    write(&mut stream, &publish_packet(&avail, b"online", true))?;
    let mut last_sent = Instant::now();
    let mut last_heard = Instant::now();

    loop {
        if stop.load(Ordering::Relaxed) {
            let _ = write(&mut stream, &publish_packet(&avail, b"offline", true));
            let _ = write(&mut stream, &[0xE0, 0x00]);
            return Ok(());
        }
        let now = read(state).entities;
        if now != entities {
            entities = now;
            publish(&mut stream, cfg, &entities, &mut sent)?;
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
        loop {
            let retained = buf.first().is_some_and(|b| b & 1 != 0);
            let Some((kind, body)) = take_packet(&mut buf) else {
                break;
            };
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
                    sent.clear();
                    publish(&mut stream, cfg, &entities, &mut sent)?;
                    write(&mut stream, &publish_packet(&avail, b"online", true))?;
                }
                continue;
            }
            // A stored command would run again on every connection.
            if retained {
                continue;
            }
            if let Some(cmd) = command_from(&b, &topic, &payload) {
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

/// Last sent discovery payload and state per entity key.
type Sent = HashMap<String, (String, Option<String>)>;

/// Sends discovery and state of everything that changed since `sent`.
/// Entities that disappear (monitor unplugged) stay in Home Assistant, so
/// automations with them keep working when they return.
fn publish(
    stream: &mut TcpStream,
    cfg: &MqttConfig,
    entities: &[Entity],
    sent: &mut Sent,
) -> Result<(), String> {
    let b = base(cfg);
    for e in entities {
        let (topic, config) = discovery(cfg, e);
        let old = sent.get(&e.key);
        let new_config = old.is_none_or(|(c, _)| *c != config);
        if new_config {
            write(stream, &publish_packet(&topic, config.as_bytes(), true))?;
        }
        if let Some(state) = &e.state
            && (new_config || old.is_none_or(|(_, s)| s.as_ref() != Some(state)))
        {
            write(
                stream,
                &publish_packet(&format!("{b}/{}", e.key), state.as_bytes(), true),
            )?;
        }
        sent.insert(e.key.clone(), (config, e.state.clone()));
    }
    Ok(())
}

/// Discovery topic and payload of an entity (pure, for tests).
pub fn discovery(cfg: &MqttConfig, e: &Entity) -> (String, String) {
    let b = base(cfg);
    let id = &cfg.device_id;
    let (component, key) = (e.component, &e.key);
    let topic = format!("{b}/{key}");
    let mut c = e.config.clone();
    c["unique_id"] = format!("glowframe_{id}_{key}").into();
    // Older Home Assistant versions read `object_id`, newer ones
    // `default_entity_id`.
    c["object_id"] = format!("glowframe_{key}").into();
    c["default_entity_id"] = format!("{component}.glowframe_{key}").into();
    c["availability_topic"] = format!("{b}/availability").into();
    if e.command {
        c["command_topic"] = format!("{topic}/set").into();
    }
    if e.attributes {
        c["json_attributes_topic"] = topic.clone().into();
    }
    if e.state.is_some() {
        c["state_topic"] = topic.into();
    }
    c["device"] = serde_json::json!({
        "identifiers": [format!("glowframe_{id}")],
        "name": "Glowframe",
        "manufacturer": "Glowframe",
        "model": "Glowframe",
        "sw_version": env!("CARGO_PKG_VERSION"),
    });
    (
        format!("{DISCOVERY}/{component}/glowframe_{id}/{key}/config"),
        c.to_string(),
    )
}

/// Command for a message on one of our `/set` topics.
pub fn command_from(base: &str, topic: &str, payload: &[u8]) -> Option<RemoteCommand> {
    let key = topic
        .strip_prefix(base)?
        .strip_prefix('/')?
        .strip_suffix("/set")?;
    Some(RemoteCommand::Set {
        key: key.into(),
        value: std::str::from_utf8(payload).ok()?.into(),
    })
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
    use crate::remote::RemoteState;
    use serde_json::json;

    fn cfg() -> MqttConfig {
        MqttConfig {
            host: "localhost".into(),
            port: 1883,
            user: String::new(),
            password: String::new(),
            device_id: "abcd".into(),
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

    fn entity(component: &'static str, key: &str, state: Option<&str>) -> Entity {
        Entity {
            component,
            key: key.into(),
            config: json!({ "name": key }),
            state: state.map(Into::into),
            command: component != "sensor",
            attributes: component == "sensor",
        }
    }

    #[test]
    fn commands_from_topics() {
        let b = "glowframe/abcd";
        assert_eq!(
            command_from(b, "glowframe/abcd/frame_width/set", b"40"),
            Some(RemoteCommand::Set {
                key: "frame_width".into(),
                value: "40".into()
            })
        );
        assert_eq!(command_from(b, "glowframe/other/show/set", b"ON"), None);
        assert_eq!(command_from(b, "glowframe/abcd/show", b"ON"), None);
        assert_eq!(command_from(b, "glowframe/abcd/show/set", &[0xFF]), None);
    }

    #[test]
    fn discovery_payloads() {
        let (topic, payload) = discovery(&cfg(), &entity("select", "style", Some("A")));
        assert_eq!(topic, "homeassistant/select/glowframe_abcd/style/config");
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["command_topic"], "glowframe/abcd/style/set");
        assert_eq!(v["state_topic"], "glowframe/abcd/style");
        assert_eq!(v["unique_id"], "glowframe_abcd_style");
        assert_eq!(v["default_entity_id"], "select.glowframe_style");
        assert_eq!(v["device"]["identifiers"][0], "glowframe_abcd");
        let (_, payload) = discovery(&cfg(), &entity("sensor", "color_main", Some("{}")));
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["json_attributes_topic"], "glowframe/abcd/color_main");
        assert!(v.get("command_topic").is_none());
        let (_, payload) = discovery(&cfg(), &entity("button", "next", None));
        let v: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert!(v.get("state_topic").is_none());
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
                            // A stored command (ignored), then a real one.
                            for (value, retain) in [(b"A", true), (b"B", false)] {
                                s.write_all(&publish_packet(
                                    "glowframe/abcd/style/set",
                                    value,
                                    retain,
                                ))
                                .unwrap();
                            }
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

        let list = |style| {
            Arc::new(vec![
                entity("select", "style", Some(style)),
                entity("switch", "show", Some("ON")),
                entity("button", "next", None),
            ])
        };
        let state: SharedState = Arc::new(Mutex::new(RemoteState {
            entities: list("A"),
            ..Default::default()
        }));
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let mut c = cfg();
        c.host = "127.0.0.1".into();
        c.port = port;
        let client = MqttClient::start(c, state.clone(), move |cmd| {
            let _ = cmd_tx.send(cmd);
        })
        .unwrap();

        let cmd = cmd_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            cmd,
            RemoteCommand::Set {
                key: "style".into(),
                value: "B".into()
            }
        );
        // The app applies it: only the changed state is sent again.
        state.lock().unwrap().entities = list("B");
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
        let count = |m: &str| seen.iter().filter(|x| *x == m).count();
        assert_eq!(count("glowframe/abcd/style=A"), 1);
        assert_eq!(count("glowframe/abcd/style=B"), 1);
        assert_eq!(count("glowframe/abcd/show=ON"), 1);
        drop(client);
        let _ = broker.join();
    }
}
