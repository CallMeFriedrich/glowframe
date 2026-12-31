//! Govee lamps over the official LAN API (SPEC §6.8): a thread that owns
//! the UDP socket. It sleeps without a socket unless the show runs or a
//! search is going on; `engine` decides what is sent.

mod engine;

use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::os::windows::io::AsRawSocket;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub use engine::Target;
use engine::{COMMAND_PORT, Engine, Out, SCAN_PORT, scan_request};

const MULTICAST: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
/// Devices always answer to this port.
const LISTEN_PORT: u16 = 4002;
const TICK: Duration = Duration::from_millis(50);
/// Limit for giving the lamps back when the program ends.
const STOP_TIME: Duration = Duration::from_millis(1500);

/// A device as shown in the settings and in Home Assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoveeDevice {
    pub id: String,
    pub ip: Ipv4Addr,
    /// Model, empty while a typed address has not answered.
    pub sku: String,
    pub answered: bool,
}

impl GoveeDevice {
    /// `Govee H6159 724E`: the model plus the end of the id.
    pub fn name(&self) -> String {
        if self.sku.is_empty() {
            return format!("Govee {}", self.ip);
        }
        let id: Vec<char> = self
            .id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let tail: String = id[id.len().saturating_sub(4)..].iter().collect();
        format!("Govee {} {tail}", self.sku)
    }
}

/// What the settings window shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GoveeView {
    pub devices: Vec<GoveeDevice>,
    pub searching: bool,
    /// The answer port is taken by another program.
    pub port_error: Option<String>,
}

enum Msg {
    Target(Box<Target>),
    Beat(Instant),
    Search,
    Stop,
}

pub struct GoveeClient {
    tx: Sender<Msg>,
    thread: Option<JoinHandle<()>>,
    view: Arc<Mutex<GoveeView>>,
    last: Option<Target>,
    last_beat: Option<Instant>,
}

impl GoveeClient {
    /// `on_change` is called when the view changed.
    pub fn start(on_change: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let view = Arc::new(Mutex::new(GoveeView::default()));
        let shared = view.clone();
        let thread = std::thread::Builder::new()
            .name("govee".into())
            .spawn(move || run(&rx, &shared, &on_change))?;
        Ok(Self {
            tx,
            thread: Some(thread),
            view,
            last: None,
            last_beat: None,
        })
    }

    pub fn view(&self) -> GoveeView {
        match self.view.lock() {
            Ok(v) => v.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }

    /// Passes the wishes on if they changed.
    pub fn update(&mut self, target: Target) {
        if self.last.as_ref() != Some(&target) {
            let _ = self.tx.send(Msg::Target(Box::new(target.clone())));
            self.last = Some(target);
        }
    }

    /// Reports the time of the last beat (called every frame).
    pub fn beat(&mut self, at: Instant) {
        let new = self
            .last_beat
            .is_none_or(|old| at.saturating_duration_since(old) > Duration::from_millis(80));
        if new {
            self.last_beat = Some(at);
            let _ = self.tx.send(Msg::Beat(at));
        }
    }

    pub fn search(&self) {
        let _ = self.tx.send(Msg::Search);
    }
}

impl Drop for GoveeClient {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Typed addresses, separated by commas or spaces. Only local ones, so
/// nothing is ever sent to the internet.
pub fn parse_ips(text: &str) -> Vec<Ipv4Addr> {
    let mut list: Vec<Ipv4Addr> = text
        .split([',', ';', ' '])
        .filter_map(|p| p.trim().parse().ok())
        .filter(|ip: &Ipv4Addr| ip.is_private() || ip.is_loopback() || ip.is_link_local())
        .take(16)
        .collect();
    list.sort_unstable();
    list.dedup();
    list
}

fn run(rx: &Receiver<Msg>, view: &Mutex<GoveeView>, on_change: &impl Fn()) {
    let mut engine = Engine::new(Instant::now());
    let mut net: Option<Net> = None;
    let mut port_error = None;
    let mut stop_at: Option<Instant> = None;
    loop {
        // Sleep without any wakeups while there is nothing to do.
        let msg = if engine.busy() {
            rx.recv_timeout(TICK)
        } else {
            net = None;
            if stop_at.is_some() {
                return;
            }
            rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        let now = Instant::now();
        // Take everything that is waiting, then tick once.
        let mut next = match msg {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        while let Some(m) = next {
            match m {
                Msg::Target(t) => engine.set_target(*t, now),
                Msg::Beat(at) => engine.beat(at),
                Msg::Search => engine.start_search(now),
                Msg::Stop => {
                    // Give the lamps back first.
                    engine.stop(now);
                    stop_at = Some(now + STOP_TIME);
                }
            }
            next = rx.try_recv().ok();
        }
        if stop_at.is_some_and(|t| now >= t) {
            return;
        }
        if engine.busy() {
            if net.is_none() {
                match Net::open() {
                    Ok((n, error)) => {
                        net = Some(n);
                        port_error = error;
                    }
                    Err(e) => port_error = Some(e.to_string()),
                }
            }
            if let Some(n) = &net {
                n.receive(|ip, bytes| engine.on_packet(ip, bytes, now));
            }
            for out in engine.tick(now) {
                if let Some(n) = &net {
                    n.send(&out);
                }
            }
        }
        let new = GoveeView {
            devices: engine.devices(),
            searching: engine.searching(),
            port_error: port_error.clone(),
        };
        let changed = {
            let mut v = match view.lock() {
                Ok(v) => v,
                Err(p) => p.into_inner(),
            };
            if *v == new {
                false
            } else {
                if v.devices != new.devices {
                    tracing::info!(devices = ?new.devices, "Govee devices");
                }
                *v = new;
                true
            }
        };
        if changed && stop_at.is_none() {
            on_change();
        }
    }
}

struct Net {
    socket: UdpSocket,
    /// Local addresses: the scan goes out on every network adapter.
    locals: Vec<Ipv4Addr>,
}

impl Net {
    /// Opens the answer port. If it is taken, another port still allows
    /// controlling typed addresses; the error is returned as well.
    fn open() -> std::io::Result<(Self, Option<String>)> {
        let bind = |port| UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port));
        let (socket, error) = match bind(LISTEN_PORT) {
            Ok(s) => (s, None),
            Err(e) => {
                tracing::warn!(error = %e, "Govee answer port unavailable");
                (bind(0)?, Some(e.to_string()))
            }
        };
        socket.set_nonblocking(true)?;
        let _ = socket.set_broadcast(true);
        let locals = local_addresses();
        // As the official guide asks for; the answers are unicast.
        for local in &locals {
            let _ = socket.join_multicast_v4(&MULTICAST, local);
        }
        tracing::info!(?locals, "Govee socket open");
        Ok((Self { socket, locals }, error))
    }

    fn send(&self, out: &Out) {
        let to = |ip: Ipv4Addr, port: u16, bytes: &[u8]| {
            if let Err(e) = self.socket.send_to(bytes, SocketAddrV4::new(ip, port)) {
                tracing::debug!(error = %e, %ip, "Govee packet not sent");
            }
        };
        match out {
            Out::Scan => {
                let scan = scan_request().to_string();
                for local in &self.locals {
                    if set_multicast_adapter(&self.socket, *local) {
                        to(MULTICAST, SCAN_PORT, scan.as_bytes());
                    }
                }
                if self.locals.is_empty() {
                    to(MULTICAST, SCAN_PORT, scan.as_bytes());
                }
                // Some routers drop multicast but pass broadcasts.
                to(Ipv4Addr::BROADCAST, SCAN_PORT, scan.as_bytes());
            }
            Out::ScanTo(ip) => to(*ip, SCAN_PORT, scan_request().to_string().as_bytes()),
            Out::Command(ip, v) => {
                tracing::debug!(%ip, %v, "Govee command");
                to(*ip, COMMAND_PORT, v.to_string().as_bytes());
            }
        }
    }

    /// Hands all waiting packets to `f`.
    fn receive(&self, mut f: impl FnMut(Ipv4Addr, &[u8])) {
        let mut buf = [0u8; 2048];
        // Bounded, so a flood cannot block the thread.
        for _ in 0..200 {
            match self.socket.recv_from(&mut buf) {
                Ok((n, SocketAddr::V4(from))) => f(*from.ip(), &buf[..n]),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => return,
                // Windows reports unreachable devices here; keep reading.
                Err(_) => {}
            }
        }
    }
}

/// IPv4 addresses of all network adapters of this PC.
fn local_addresses() -> Vec<Ipv4Addr> {
    let Some(name) = std::env::var_os("COMPUTERNAME") else {
        return Vec::new();
    };
    let mut list: Vec<Ipv4Addr> = (name.to_string_lossy().as_ref(), 0)
        .to_socket_addrs()
        .into_iter()
        .flatten()
        .filter_map(|a| match a.ip() {
            IpAddr::V4(ip) if !ip.is_loopback() => Some(ip),
            _ => None,
        })
        .collect();
    list.sort_unstable();
    list.dedup();
    list
}

/// Sends the next multicast packets through the adapter with `local`.
fn set_multicast_adapter(socket: &UdpSocket, local: Ipv4Addr) -> bool {
    use windows::Win32::Networking::WinSock::{IP_MULTICAST_IF, IPPROTO_IP, SOCKET, setsockopt};
    let address = local.octets();
    // SAFETY: the socket is open for the whole call and the option value
    // is an IPv4 address in network byte order, as documented.
    let r = unsafe {
        setsockopt(
            SOCKET(socket.as_raw_socket() as usize),
            IPPROTO_IP.0,
            IP_MULTICAST_IF,
            Some(&address),
        )
    };
    r == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_addresses() {
        let ip = |s: &str| s.parse::<Ipv4Addr>().unwrap();
        assert_eq!(
            parse_ips("192.168.1.9, 10.0.0.2;192.168.1.9 x 8.8.8.8 239.255.255.250"),
            [ip("10.0.0.2"), ip("192.168.1.9")]
        );
        assert!(parse_ips("").is_empty());
    }

    #[test]
    fn device_names() {
        let mut d = GoveeDevice {
            id: "1F:80:C5:32:32:36:72:4E".into(),
            ip: Ipv4Addr::new(192, 168, 1, 23),
            sku: "H6159".into(),
            answered: true,
        };
        assert_eq!(d.name(), "Govee H6159 724E");
        d.sku.clear();
        assert_eq!(d.name(), "Govee 192.168.1.23");
    }

    #[test]
    fn multicast_adapter_can_be_chosen() {
        let s = UdpSocket::bind("0.0.0.0:0").unwrap();
        assert!(set_multicast_adapter(&s, Ipv4Addr::LOCALHOST));
    }
}
