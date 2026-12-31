//! Decides what is sent to which Govee device and when (SPEC §6.8). Pure
//! logic on simulated time, so it can be tested without any lamp.

use std::collections::{BTreeMap, VecDeque};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::GoveeDevice;
use crate::color::{linear_to_srgb, srgb_to_linear};
use crate::remote::lamp_color;
use crate::settings::model::GoveeRole;

/// Scan requests go to this port, commands to `COMMAND_PORT`.
pub const SCAN_PORT: u16 = 4001;
pub const COMMAND_PORT: u16 = 4003;

/// Scans of one search (UDP packets get lost) and how long to listen.
const SCAN_TIMES: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(1000),
    Duration::from_millis(2500),
];
const SEARCH_TIME: Duration = Duration::from_millis(4000);
/// During the show new devices are looked for in this interval.
const RESCAN: Duration = Duration::from_secs(30);
/// Status queries before taking over without knowing the old state.
const STATUS_RETRY: Duration = Duration::from_millis(500);
const STATUS_TRIES: u32 = 4;
/// Two devices or more: hold the colors, then swap them with a fade.
const HOLD: Duration = Duration::from_secs(8);
const FADE: Duration = Duration::from_secs(4);
/// A single device: show one color, then the other.
const SINGLE_HOLD: Duration = Duration::from_secs(10);
/// Blend to the colors of a new song.
const SONG_FADE: Duration = Duration::from_secs(2);
/// Minimum time between two packets to one device. Govee documents no
/// limit, so this stays careful.
const COMMAND_GAP: Duration = Duration::from_millis(80);
const COLOR_GAP: Duration = Duration::from_millis(250);
const BEAT_GAP: Duration = Duration::from_millis(100);
/// The last color is sent once more, in case its packet was lost.
const REPEAT_AFTER: Duration = Duration::from_millis(1000);
const MAX_DEVICES: usize = 32;

type Rgb8 = [u8; 3];

/// Wishes of the app.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Target {
    /// The show runs.
    pub active: bool,
    /// Main and secondary color; `None` = keep the last ones.
    pub colors: Option<[Rgb8; 2]>,
    /// Percent 1..=100.
    pub brightness: u8,
    pub beat: bool,
    pub roles: BTreeMap<String, GoveeRole>,
    /// Addresses typed by the user, controlled even if the scan fails.
    pub manual: Vec<Ipv4Addr>,
}

/// State of a device before the show.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Status {
    on: bool,
    brightness: u8,
    color: Rgb8,
    kelvin: u16,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Phase {
    Idle,
    /// Asking for the state before taking over.
    Query {
        tries: u32,
        next: Instant,
    },
    Engaged,
    /// Queue holds the commands that bring the old state back.
    Restoring,
}

struct Device {
    ip: Ipv4Addr,
    sku: String,
    manual: bool,
    seen: Option<Instant>,
    phase: Phase,
    saved: Option<Status>,
    queue: VecDeque<Value>,
    last_send: Option<Instant>,
    /// Last color sent, when, and whether it was repeated.
    color: Option<(Rgb8, Instant, bool)>,
}

impl Device {
    fn new(ip: Ipv4Addr) -> Self {
        Self {
            ip,
            sku: String::new(),
            manual: false,
            seen: None,
            phase: Phase::Idle,
            saved: None,
            queue: VecDeque::new(),
            last_send: None,
            color: None,
        }
    }
}

/// A packet to send.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    /// Scan request by multicast.
    Scan,
    /// Scan request to one address.
    ScanTo(Ipv4Addr),
    Command(Ipv4Addr, Value),
}

pub struct Engine {
    target: Target,
    devices: BTreeMap<String, Device>,
    search: Option<(Instant, usize)>,
    next_rescan: Option<Instant>,
    /// Colors blend from `from` to `to` starting at `since`.
    palette: Option<(Pair, Pair, Instant)>,
    epoch: Instant,
    last_beat: Option<Instant>,
}

type Pair = [[f32; 3]; 2];

fn cmd(name: &str, data: Value) -> Value {
    json!({ "msg": { "cmd": name, "data": data } })
}

pub fn scan_request() -> Value {
    cmd("scan", json!({ "account_topic": "reserve" }))
}

fn turn(on: bool) -> Value {
    cmd("turn", json!({ "value": u8::from(on) }))
}

fn brightness(percent: u8) -> Value {
    cmd("brightness", json!({ "value": percent.clamp(1, 100) }))
}

fn color([r, g, b]: Rgb8, kelvin: u16) -> Value {
    cmd(
        "colorwc",
        json!({ "color": { "r": r, "g": g, "b": b }, "colorTemInKelvin": kelvin }),
    )
}

fn linear(c: Rgb8) -> [f32; 3] {
    c.map(|x| srgb_to_linear(f32::from(x) / 255.0))
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Share of the secondary color for device `index` of `count`.
fn second_share(index: usize, count: usize, elapsed: Duration) -> f32 {
    if count < 2 {
        let n = elapsed.as_millis() / SINGLE_HOLD.as_millis();
        return if n.is_multiple_of(2) { 0.0 } else { 1.0 };
    }
    let period = HOLD + FADE;
    let n = elapsed.as_millis() / period.as_millis();
    let within = (elapsed.as_millis() % period.as_millis()) as f32 / 1000.0;
    let t = smooth((within - HOLD.as_secs_f32()) / FADE.as_secs_f32());
    // Neighbours run in opposite directions.
    if n.is_multiple_of(2) == index.is_multiple_of(2) {
        t
    } else {
        1.0 - t
    }
}

/// Pulse of the beat option: a flash that decays; full again when the
/// beats stop.
fn beat_level(since: f32) -> f32 {
    let pulse = 0.5 + 0.5 * (-since / 0.18).exp();
    pulse.max(smooth(since - 1.5))
}

/// Keeps ids from the network short and harmless.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '.' | '-' | '_'))
        .take(max)
        .collect()
}

impl Engine {
    pub fn new(now: Instant) -> Self {
        Self {
            target: Target::default(),
            devices: BTreeMap::new(),
            search: None,
            next_rescan: None,
            palette: None,
            epoch: now,
            last_beat: None,
        }
    }

    pub fn set_target(&mut self, t: Target, now: Instant) {
        if t.manual != self.target.manual {
            // Removed addresses leave the list unless the scan found them.
            for d in self.devices.values_mut() {
                d.manual = false;
            }
            for ip in &t.manual {
                match self.devices.values_mut().find(|d| d.ip == *ip) {
                    Some(d) => d.manual = true,
                    None => {
                        let mut d = Device::new(*ip);
                        d.manual = true;
                        self.devices.insert(ip.to_string(), d);
                    }
                }
            }
            self.devices.retain(|_, d| {
                d.manual
                    || d.seen.is_some()
                    || !matches!(d.phase, Phase::Idle | Phase::Query { .. })
            });
        }
        if let Some(c) = t.colors
            && (self.target.colors != Some(c) || self.palette.is_none())
        {
            let to = c.map(|c| linear(lamp_color(c)));
            // No blend from colors of an earlier show.
            let from = if self.target.active {
                self.pair(now).unwrap_or(to)
            } else {
                to
            };
            self.palette = Some((from, to, now));
        }
        if t.brightness != self.target.brightness {
            for d in self.devices.values_mut() {
                if d.phase == Phase::Engaged {
                    d.queue.push_back(brightness(t.brightness));
                }
            }
        }
        if t.active && !self.target.active {
            self.epoch = now;
            self.last_beat = None;
            if t.colors.is_none() {
                self.palette = None;
            }
            self.next_rescan = Some(now + RESCAN);
            self.start_search(now);
        }
        let colors = t.colors.or(self.target.colors);
        self.target = t;
        self.target.colors = colors;
    }

    pub fn start_search(&mut self, now: Instant) {
        self.search = Some((now, 0));
    }

    /// Ends everything; the engine is no longer busy once the old states
    /// are back.
    pub fn stop(&mut self, now: Instant) {
        self.set_target(Target::default(), now);
        self.search = None;
    }

    pub fn beat(&mut self, at: Instant) {
        self.last_beat = Some(at);
    }

    pub fn searching(&self) -> bool {
        self.search.is_some()
    }

    /// Needs ticks and the socket; otherwise the thread sleeps.
    pub fn busy(&self) -> bool {
        self.target.active
            || self.search.is_some()
            || self.devices.values().any(|d| d.phase != Phase::Idle)
    }

    pub fn devices(&self) -> Vec<GoveeDevice> {
        self.devices
            .iter()
            .map(|(id, d)| GoveeDevice {
                id: id.clone(),
                ip: d.ip,
                sku: d.sku.clone(),
                answered: d.seen.is_some(),
            })
            .collect()
    }

    /// The current color pair (linear) including the blend to a new song.
    fn pair(&self, now: Instant) -> Option<Pair> {
        let (from, to, since) = self.palette?;
        let e = now.saturating_duration_since(since).as_secs_f32();
        let t = smooth(e / SONG_FADE.as_secs_f32());
        Some([mix(from[0], to[0], t), mix(from[1], to[1], t)])
    }

    fn role(&self, id: &str, ip: Ipv4Addr) -> GoveeRole {
        // A typed address may have got its role before the scan knew its id.
        self.target
            .roles
            .get(id)
            .or_else(|| self.target.roles.get(&ip.to_string()))
            .copied()
            .unwrap_or_default()
    }

    /// Handles a packet; unknown or broken ones are ignored. The sender's
    /// address counts, not the one written in the message.
    pub fn on_packet(&mut self, ip: Ipv4Addr, bytes: &[u8], now: Instant) {
        let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
            return;
        };
        let (name, data) = (&v["msg"]["cmd"], &v["msg"]["data"]);
        match name.as_str() {
            Some("scan") => {
                let id = clean(data["device"].as_str().unwrap_or_default(), 40);
                let sku = clean(data["sku"].as_str().unwrap_or_default(), 12);
                // Our own multicast request comes back without a device id.
                if id.is_empty() {
                    return;
                }
                // A typed address turns out to be this device.
                let known = self
                    .devices
                    .iter()
                    .find(|(k, d)| d.ip == ip && **k != id)
                    .map(|(k, _)| k.clone());
                if let Some(old) = known
                    && let Some(d) = self.devices.remove(&old)
                {
                    self.devices.entry(id.clone()).or_insert(d);
                }
                if !self.devices.contains_key(&id) && self.devices.len() >= MAX_DEVICES {
                    return;
                }
                let d = self.devices.entry(id).or_insert_with(|| Device::new(ip));
                d.ip = ip;
                d.sku = sku;
                d.seen = Some(now);
            }
            Some("devStatus") => {
                let Some(d) = self.devices.values_mut().find(|d| d.ip == ip) else {
                    return;
                };
                if !matches!(d.phase, Phase::Query { .. }) {
                    return;
                }
                let int = |v: &Value| v.as_f64().unwrap_or(0.0).round();
                let byte = |v: &Value| int(v).clamp(0.0, 255.0) as u8;
                let c = &data["color"];
                d.saved = Some(Status {
                    on: int(&data["onOff"]) != 0.0,
                    brightness: byte(&data["brightness"]),
                    color: [byte(&c["r"]), byte(&c["g"]), byte(&c["b"])],
                    kelvin: int(&data["colorTemInKelvin"]).clamp(0.0, 65535.0) as u16,
                });
                Self::engage(d, self.target.brightness);
            }
            _ => {}
        }
    }

    fn engage(d: &mut Device, percent: u8) {
        d.phase = Phase::Engaged;
        d.queue.clear();
        d.queue.push_back(turn(true));
        d.queue.push_back(brightness(percent));
        d.color = None;
    }

    fn restore(d: &mut Device) {
        d.queue.clear();
        d.color = None;
        d.phase = Phase::Restoring;
        // Without an answer the old state is unknown: keep the last color.
        let Some(s) = d.saved else { return };
        let mut commands = Vec::new();
        if s.brightness > 0 {
            commands.push(brightness(s.brightness));
        }
        // Black without a white value: the device reported no color.
        if s.kelvin > 0 || s.color != [0; 3] {
            commands.push(color(s.color, s.kelvin));
        }
        // Last, as a color command can switch a device on.
        commands.push(turn(s.on));
        // Twice, as UDP packets can get lost. A device that was off only
        // gets "off" again, or the color would make it flash.
        d.queue.extend(commands.iter().cloned());
        if s.on {
            d.queue.extend(commands);
        } else {
            d.queue.push_back(turn(false));
        }
    }

    /// Advances to `now` and returns the packets to send.
    pub fn tick(&mut self, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        self.tick_search(now, &mut out);

        // Who takes part, and in which order.
        let wanted: Vec<(String, GoveeRole)> = self
            .devices
            .iter()
            .map(|(id, d)| (id.clone(), self.role(id, d.ip)))
            .collect();
        let ready = self.target.active && self.palette.is_some();
        for (id, role) in &wanted {
            let Some(d) = self.devices.get_mut(id) else {
                continue;
            };
            let take = self.target.active && *role != GoveeRole::Off;
            match d.phase {
                Phase::Idle if take && ready => {
                    // Seen since the show started, or typed by the user.
                    if d.manual || d.seen.is_some_and(|t| t >= self.epoch) {
                        d.saved = None;
                        d.phase = Phase::Query {
                            tries: 0,
                            next: now,
                        };
                    }
                }
                Phase::Query { .. } if !take => d.phase = Phase::Idle,
                Phase::Engaged if !take => Self::restore(d),
                Phase::Restoring if take && ready => Self::engage(d, self.target.brightness),
                Phase::Restoring if d.queue.is_empty() => d.phase = Phase::Idle,
                _ => {}
            }
            if let Phase::Query { tries, next } = d.phase
                && now >= next
            {
                if tries >= STATUS_TRIES {
                    Self::engage(d, self.target.brightness);
                } else {
                    out.push(Out::Command(d.ip, cmd("devStatus", json!({}))));
                    d.last_send = Some(now);
                    d.phase = Phase::Query {
                        tries: tries + 1,
                        next: now + STATUS_RETRY,
                    };
                }
            }
        }

        let auto: Vec<&String> = wanted
            .iter()
            .filter(|(id, role)| {
                *role == GoveeRole::Auto
                    && self
                        .devices
                        .get(id)
                        .is_some_and(|d| d.phase == Phase::Engaged)
            })
            .map(|(id, _)| id)
            .collect();
        let pair = self.pair(now);
        let elapsed = now.saturating_duration_since(self.epoch);
        let level = match (self.target.beat, self.last_beat) {
            (true, Some(b)) => beat_level(now.saturating_duration_since(b).as_secs_f32()),
            _ => 1.0,
        };
        for (id, role) in &wanted {
            let Some(d) = self.devices.get_mut(id) else {
                continue;
            };
            let since = d.last_send.map(|t| now.saturating_duration_since(t));
            if since.is_some_and(|s| s < COMMAND_GAP) {
                continue;
            }
            if let Some(c) = d.queue.pop_front() {
                out.push(Out::Command(d.ip, c));
                d.last_send = Some(now);
                continue;
            }
            let (Phase::Engaged, Some(pair)) = (d.phase, pair) else {
                continue;
            };
            let share = match role {
                GoveeRole::Main | GoveeRole::Off => 0.0,
                GoveeRole::Second => 1.0,
                GoveeRole::Auto => {
                    let index = auto.iter().position(|a| *a == id).unwrap_or(0);
                    second_share(index, auto.len(), elapsed)
                }
            };
            let c = mix(pair[0], pair[1], share)
                .map(|x| (linear_to_srgb(x).clamp(0.0, 1.0) * level * 255.0).round() as u8);
            let gap = if self.target.beat {
                BEAT_GAP
            } else {
                COLOR_GAP
            };
            let send = match d.color {
                None => true,
                Some((old, at, repeated)) => {
                    let age = now.saturating_duration_since(at);
                    if old == c {
                        !repeated && age >= REPEAT_AFTER
                    } else {
                        age >= gap
                    }
                }
            };
            if send {
                let repeated = d.color.is_some_and(|(old, ..)| old == c);
                out.push(Out::Command(d.ip, color(c, 0)));
                d.color = Some((c, now, repeated));
                d.last_send = Some(now);
            }
        }
        out
    }

    fn tick_search(&mut self, now: Instant, out: &mut Vec<Out>) {
        let mut scan = false;
        if let Some((start, sent)) = self.search {
            let e = now.saturating_duration_since(start);
            if SCAN_TIMES.get(sent).is_some_and(|t| e >= *t) {
                scan = true;
                self.search = Some((start, sent + 1));
            } else if e >= SEARCH_TIME {
                self.search = None;
                // Forget devices that no longer answer.
                self.devices.retain(|_, d| {
                    d.manual || d.phase != Phase::Idle || d.seen.is_some_and(|t| t >= start)
                });
            }
        }
        if self.target.active && self.next_rescan.is_some_and(|t| now >= t) {
            self.next_rescan = Some(now + RESCAN);
            scan = true;
        }
        if scan {
            out.push(Out::Scan);
            out.extend(self.target.manual.iter().map(|ip| Out::ScanTo(*ip)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb8 = [255, 0, 0];
    const BLUE: Rgb8 = [0, 0, 255];

    /// A simulated strip following the documented protocol.
    struct Strip {
        ip: Ipv4Addr,
        id: &'static str,
        answers: bool,
        on: bool,
        brightness: u8,
        color: Rgb8,
        kelvin: u16,
        packets: Vec<Instant>,
        colors: Vec<(Duration, Rgb8)>,
    }

    impl Strip {
        fn new(n: u8, id: &'static str) -> Self {
            Self {
                ip: Ipv4Addr::new(192, 168, 1, n),
                id,
                answers: true,
                on: false,
                brightness: 35,
                color: [10, 20, 30],
                kelvin: 0,
                packets: Vec::new(),
                colors: Vec::new(),
            }
        }

        fn state(&self) -> (bool, u8, Rgb8, u16) {
            (self.on, self.brightness, self.color, self.kelvin)
        }

        fn receive(&mut self, v: &Value, now: Instant, start: Instant) -> Option<String> {
            self.packets.push(now);
            let data = &v["msg"]["data"];
            let n = |v: &Value| v.as_u64().unwrap();
            match v["msg"]["cmd"].as_str().unwrap() {
                "turn" => self.on = n(&data["value"]) == 1,
                "brightness" => {
                    let b = n(&data["value"]);
                    assert!((1..=100).contains(&b));
                    self.brightness = b as u8;
                }
                "colorwc" => {
                    let c = &data["color"];
                    self.color = ["r", "g", "b"].map(|k| u8::try_from(n(&c[k])).unwrap());
                    self.kelvin = n(&data["colorTemInKelvin"]) as u16;
                    self.colors.push((now - start, self.color));
                }
                "devStatus" => {
                    let [r, g, b] = self.color;
                    return self.answers.then(|| {
                        json!({"msg": {"cmd": "devStatus", "data": {
                            "onOff": u8::from(self.on), "brightness": self.brightness,
                            "color": {"r": r, "g": g, "b": b},
                            "colorTemInKelvin": self.kelvin}}})
                        .to_string()
                    });
                }
                other => panic!("unknown command {other}"),
            }
            None
        }

        fn scan_reply(&self) -> String {
            json!({"msg": {"cmd": "scan", "data": {
                "ip": self.ip.to_string(), "device": self.id, "sku": "H6159"}}})
            .to_string()
        }
    }

    struct World {
        engine: Engine,
        strips: Vec<Strip>,
        start: Instant,
        now: Instant,
        multicast: bool,
    }

    impl World {
        fn new(strips: Vec<Strip>) -> Self {
            let now = Instant::now();
            Self {
                engine: Engine::new(now),
                strips,
                start: now,
                now,
                multicast: true,
            }
        }

        fn run(&mut self, ms: u64) {
            for _ in 0..ms / 50 {
                self.now += Duration::from_millis(50);
                let mut replies = Vec::new();
                for o in self.engine.tick(self.now) {
                    for s in &mut self.strips {
                        let reply = match &o {
                            Out::Scan => (self.multicast && s.answers).then(|| s.scan_reply()),
                            Out::ScanTo(ip) => (*ip == s.ip && s.answers).then(|| s.scan_reply()),
                            Out::Command(ip, v) if *ip == s.ip => {
                                s.receive(v, self.now, self.start)
                            }
                            Out::Command(..) => None,
                        };
                        replies.extend(reply.map(|r| (s.ip, r)));
                    }
                }
                for (ip, r) in replies {
                    self.engine.on_packet(ip, r.as_bytes(), self.now);
                }
            }
        }

        fn set(&mut self, change: impl FnOnce(&mut Target)) {
            let mut t = self.engine.target.clone();
            change(&mut t);
            self.engine.set_target(t, self.now);
        }

        fn show(&mut self) {
            self.set(|t| {
                t.active = true;
                t.brightness = 80;
                t.colors = Some([RED, BLUE]);
            });
        }
    }

    #[test]
    fn requests_match_the_official_guide() {
        assert_eq!(
            scan_request().to_string(),
            r#"{"msg":{"cmd":"scan","data":{"account_topic":"reserve"}}}"#
        );
        assert_eq!(
            turn(false).to_string(),
            r#"{"msg":{"cmd":"turn","data":{"value":0}}}"#
        );
        assert_eq!(
            brightness(0).to_string(),
            r#"{"msg":{"cmd":"brightness","data":{"value":1}}}"#
        );
        let c = color([0, 12, 8], 0);
        assert_eq!(c["msg"]["cmd"], "colorwc");
        assert_eq!(c["msg"]["data"]["color"]["g"], 12);
        assert_eq!(c["msg"]["data"]["colorTemInKelvin"], 0);
    }

    #[test]
    fn single_strip_alternates_without_fade() {
        let mut w = World::new(vec![Strip::new(5, "A")]);
        w.show();
        w.run(35_000);
        let s = &w.strips[0];
        assert!(s.on);
        assert_eq!(s.brightness, 80);
        assert!(s.colors.iter().all(|(_, c)| *c == RED || *c == BLUE));
        let mut order: Vec<Rgb8> = s.colors.iter().map(|(_, c)| *c).collect();
        order.dedup();
        assert_eq!(order, [RED, BLUE, RED, BLUE]);
        // Only the changes and one repetition each, no stream of packets.
        assert!(s.colors.len() <= 8, "{}", s.colors.len());
    }

    #[test]
    fn two_strips_fade_in_opposite_directions() {
        let mut w = World::new(vec![Strip::new(5, "A"), Strip::new(6, "B")]);
        w.show();
        w.run(5_000);
        assert_eq!((w.strips[0].color, w.strips[1].color), (RED, BLUE));
        w.run(5_000);
        let mid = w.strips[0].color;
        assert!(mid[0] > 0 && mid[2] > 0, "{mid:?}");
        w.run(4_000);
        assert_eq!((w.strips[0].color, w.strips[1].color), (BLUE, RED));
        w.run(12_000);
        assert_eq!((w.strips[0].color, w.strips[1].color), (RED, BLUE));
    }

    #[test]
    fn end_of_show_restores_the_old_state() {
        let mut w = World::new(vec![Strip::new(5, "A"), Strip::new(6, "B")]);
        w.strips[1].on = true;
        w.strips[1].kelvin = 4000;
        let before: Vec<_> = w.strips.iter().map(Strip::state).collect();
        w.show();
        w.run(6_000);
        assert!(w.strips.iter().all(|s| s.on));
        w.set(|t| t.active = false);
        w.run(2_000);
        let after: Vec<_> = w.strips.iter().map(Strip::state).collect();
        assert_eq!(before, after);
        assert!(!w.engine.busy(), "the thread may sleep again");
        // A second show works the same way.
        w.show();
        w.run(3_000);
        w.set(|t| t.active = false);
        w.run(2_000);
        assert_eq!(
            before,
            w.strips.iter().map(Strip::state).collect::<Vec<_>>()
        );
    }

    #[test]
    fn quick_restart_keeps_the_original_state() {
        let mut w = World::new(vec![Strip::new(5, "A")]);
        let before = w.strips[0].state();
        w.show();
        w.run(3_000);
        w.set(|t| t.active = false);
        w.run(100);
        w.show();
        w.run(3_000);
        assert_eq!(w.strips[0].color, RED);
        w.set(|t| t.active = false);
        w.run(2_000);
        assert_eq!(w.strips[0].state(), before);
    }

    #[test]
    fn roles_and_switching_a_device_off() {
        let mut w = World::new(vec![Strip::new(5, "A"), Strip::new(6, "B")]);
        w.set(|t| {
            t.roles.insert("A".into(), GoveeRole::Second);
            t.roles.insert("B".into(), GoveeRole::Off);
        });
        let untouched = w.strips[1].state();
        w.show();
        w.run(30_000);
        assert_eq!(w.strips[0].color, BLUE);
        assert_eq!(w.strips[1].state(), untouched);
        assert!(w.strips[1].packets.is_empty());
        // Off during the show gives the device back.
        w.set(|t| {
            t.roles.insert("A".into(), GoveeRole::Off);
        });
        w.run(2_000);
        assert!(!w.strips[0].on);
    }

    #[test]
    fn typed_address_works_without_any_answer() {
        let mut s = Strip::new(9, "A");
        s.answers = false;
        let ip = s.ip;
        let mut w = World::new(vec![s]);
        w.set(|t| t.manual = vec![ip]);
        w.show();
        w.run(6_000);
        assert!(w.strips[0].on);
        assert_eq!(w.strips[0].color, RED);
        assert!(!w.engine.devices()[0].answered);
        // The old state is unknown: it keeps the last color.
        w.set(|t| t.active = false);
        w.run(2_000);
        assert!(w.strips[0].on);
        assert!(!w.engine.busy());
    }

    #[test]
    fn typed_address_gets_its_real_id() {
        let mut w = World::new(vec![Strip::new(9, "AA:BB")]);
        w.multicast = false;
        let ip = w.strips[0].ip;
        w.set(|t| {
            t.manual = vec![ip];
            t.roles.insert(ip.to_string(), GoveeRole::Second);
        });
        w.show();
        w.run(5_000);
        let list = w.engine.devices();
        assert_eq!(list.len(), 1);
        assert_eq!(
            (list[0].id.as_str(), list[0].sku.as_str()),
            ("AA:BB", "H6159")
        );
        // The role given to the address still counts.
        assert_eq!(w.strips[0].color, BLUE);
    }

    #[test]
    fn beat_pulses_within_the_packet_limit() {
        let mut w = World::new(vec![Strip::new(5, "A")]);
        w.set(|t| t.beat = true);
        w.show();
        w.run(2_000);
        for _ in 0..12 {
            w.engine.beat(w.now);
            w.run(500);
        }
        let reds: Vec<u8> = w.strips[0].colors.iter().map(|(_, c)| c[0]).collect();
        assert!(*reds.iter().min().unwrap() < 160 && *reds.iter().max().unwrap() > 230);
        // Beats stop: full brightness again.
        w.run(3_500);
        assert_eq!(w.strips[0].color.iter().max(), Some(&255));
        for p in w.strips[0].packets.windows(2) {
            assert!(p[1] - p[0] >= COMMAND_GAP);
        }
    }

    #[test]
    fn new_song_blends_and_missing_colors_keep_the_old_ones() {
        let mut w = World::new(vec![Strip::new(5, "A")]);
        w.show();
        w.run(3_000);
        w.set(|t| t.colors = None);
        w.run(1_000);
        assert_eq!(w.strips[0].color, RED);
        w.set(|t| t.colors = Some([[0, 255, 0], BLUE]));
        w.run(1_000);
        let mid = w.strips[0].color;
        assert!(mid[0] > 0 && mid[1] > 0, "{mid:?}");
        w.run(2_000);
        assert_eq!(w.strips[0].color, [0, 255, 0]);
    }

    #[test]
    fn nothing_is_touched_before_colors_are_known() {
        let mut w = World::new(vec![Strip::new(5, "A")]);
        w.set(|t| t.active = true);
        w.run(5_000);
        assert!(w.strips[0].packets.is_empty());
    }

    #[test]
    fn broken_packets_are_ignored() {
        let now = Instant::now();
        let mut e = Engine::new(now);
        let ip = Ipv4Addr::new(192, 168, 1, 7);
        for p in [
            &b"\xff\x00"[..],
            b"[]",
            b"{}",
            br#"{"msg":{"cmd":"scan","data":{"account_topic":"reserve"}}}"#,
            br#"{"msg":{"cmd":"scan","data":{"device":7}}}"#,
            br#"{"msg":{"cmd":"devStatus","data":null}}"#,
        ] {
            e.on_packet(ip, p, now);
        }
        assert!(e.devices().is_empty());
        for i in 0..200 {
            let p = format!(r#"{{"msg":{{"cmd":"scan","data":{{"device":"D{i}"}}}}}}"#);
            e.on_packet(Ipv4Addr::new(10, 0, 0, i), p.as_bytes(), now);
        }
        assert_eq!(e.devices().len(), MAX_DEVICES);
    }
}
