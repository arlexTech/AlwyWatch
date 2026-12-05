// SPDX-License-Identifier: AGPL-3.0-or-later
//! Play on the TV without the server, when the phone and the TV are on the same network
//! (protocol: `keep_service::remote::direct`). A press then takes a few milliseconds instead of
//! two trips over the internet; anything that fails falls back to the server, which stays the
//! TV's presence and the way in from elsewhere.
//!
//! TV side: a listener on a random port, started with the first `remote_listen`; its address
//! and a secret for this run go to the server, which gives them to the person's phones only.
//! Commands that arrive directly come out of `remote_listen` like the server's, and every
//! report also goes to the phones linked directly.
//!
//! Phone side: the devices list says how to reach each TV; the first command or state poll
//! opens the link, later ones use it. A TV that can't be reached (another network, a firewall)
//! is tried again after [`RETRY_AFTER`].

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keep_service::remote::direct::{self, ToPhone, ToTv};
use keep_service::remote::{
    RemoteCommand, RemoteDeviceEntry, RemoteDirect, RemoteReport, RemoteState, WAIT_SECS,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};

/// Reaching a TV on the same network takes a few ms; past this it is elsewhere.
const CONNECT: Duration = Duration::from_millis(400);
const HANDSHAKE: Duration = Duration::from_secs(2);
/// A command the TV hasn't acknowledged by then goes through the server.
const ACK: Duration = Duration::from_secs(1);
/// After a failed link, the server for this long before trying directly again.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// A link that brought no state yet: the server's state is asked after this.
const FIRST_STATE: Duration = Duration::from_secs(3);
/// Phones linked to one TV at once.
const MAX_PHONES: usize = 8;
/// Versions of direct states: far from the server's (below 2^53), so a phone switching between
/// the two never takes one for the other.
const VERSION_BASE: u64 = 1 << 60;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn local_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Default)]
pub(crate) struct Direct {
    tv: Mutex<Option<Tv>>,
    phone: Phone,
}

// ----- frames ----------------------------------------------------------------------------

async fn write_frame(w: &mut OwnedWriteHalf, bytes: &[u8]) -> std::io::Result<()> {
    let mut buf = Vec::with_capacity(4 + bytes.len());
    buf.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    buf.extend_from_slice(bytes);
    w.write_all(&buf).await
}

async fn read_frame(r: &mut OwnedReadHalf) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > direct::MAX_FRAME {
        return Err(std::io::Error::other("frame too big"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

// ----- TV --------------------------------------------------------------------------------

struct Tv {
    info: RemoteDirect,
    shared: Arc<TvShared>,
    /// What came directly, for `remote_listen`.
    commands: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<RemoteCommand>>>,
    stop: watch::Sender<bool>,
}

struct TvShared {
    key: [u8; 32],
    /// The phones linked now: what to send each.
    phones: Mutex<Vec<mpsc::UnboundedSender<ToPhone>>>,
    /// The last report and when it was made (server time).
    last: Mutex<Option<(RemoteReport, i64)>>,
    version: AtomicU64,
    /// Server time minus this device's (ms), from the last listen answer.
    offset_ms: AtomicI64,
    commands: mpsc::UnboundedSender<RemoteCommand>,
}

impl TvShared {
    fn server_ms(&self) -> i64 {
        local_ms() + self.offset_ms.load(Ordering::Relaxed)
    }

    fn state(&self) -> Option<ToPhone> {
        let (report, at_ms) = lock(&self.last).clone()?;
        Some(ToPhone::State(Box::new(RemoteState {
            version: VERSION_BASE + self.version.load(Ordering::Relaxed),
            at_ms,
            now_ms: self.server_ms(),
            report,
        })))
    }
}

/// `host` and port of a server URL ("https://watch.example.org" → ("watch.example.org", 443)).
fn host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let default = if scheme == "https" { 443 } else { 80 };
    let (host, port) = match authority.strip_prefix('[') {
        // [v6]:port
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            (host, after.strip_prefix(':'))
        }
        None => match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        },
    };
    let port = match port {
        Some(p) => p.parse().ok()?,
        None => default,
    };
    (!host.is_empty()).then(|| (host.to_owned(), port))
}

/// This device's address on the network it reaches `server` through (no packet is sent).
fn local_ip(server: &str) -> Option<IpAddr> {
    use std::net::ToSocketAddrs;
    let addr = host_port(server)?.to_socket_addrs().ok()?.next()?;
    let any: SocketAddr = if addr.is_ipv4() {
        "0.0.0.0:0".parse().ok()?
    } else {
        "[::]:0".parse().ok()?
    };
    let sock = std::net::UdpSocket::bind(any).ok()?;
    sock.connect(addr).ok()?;
    let ip = sock.local_addr().ok()?.ip();
    // Loopback only with a server on this machine too (development, tests).
    (!ip.is_unspecified() && (!ip.is_loopback() || addr.ip().is_loopback())).then_some(ip)
}

impl Direct {
    /// TV: starts listening (once) and says how phones reach it, and whether it just started
    /// (the server may still have an earlier run's); None when it can't (no network address,
    /// no port).
    pub(crate) async fn tv_start(&self, server: &str) -> Option<(RemoteDirect, bool)> {
        if let Some(tv) = lock(&self.tv).as_ref() {
            return Some((tv.info.clone(), false));
        }
        let server = server.to_owned();
        let ip = tokio::task::spawn_blocking(move || local_ip(&server))
            .await
            .ok()??;
        let bind: SocketAddr = if ip.is_ipv4() {
            "0.0.0.0:0".parse().ok()?
        } else {
            "[::]:0".parse().ok()?
        };
        let listener = TcpListener::bind(bind).await.ok()?;
        let port = listener.local_addr().ok()?.port();
        let key_hex = direct::new_key()?;
        let key = direct::key_from_hex(&key_hex)?;
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(TvShared {
            key,
            phones: Mutex::new(Vec::new()),
            last: Mutex::new(None),
            version: AtomicU64::new(1),
            offset_ms: AtomicI64::new(0),
            commands: tx,
        });
        let (stop, stopped) = watch::channel(false);
        let info = RemoteDirect {
            addrs: vec![ip.to_string()],
            port,
            key: key_hex,
        };
        let mut guard = lock(&self.tv);
        if let Some(tv) = guard.as_ref() {
            // Started meanwhile: that one stays.
            return Some((tv.info.clone(), false));
        }
        tokio::spawn(accept(listener, shared.clone(), stopped));
        *guard = Some(Tv {
            info: info.clone(),
            shared,
            commands: Arc::new(tokio::sync::Mutex::new(rx)),
            stop,
        });
        Some((info, true))
    }

    /// TV: no longer there: the listener and the links close.
    pub(crate) fn tv_stop(&self) {
        if let Some(tv) = lock(&self.tv).take() {
            let _ = tv.stop.send(true);
        }
    }

    /// TV: the server's time now (from a listen answer), to date the states phones get.
    pub(crate) fn tv_clock(&self, server_now_ms: i64) {
        if let Some(tv) = lock(&self.tv).as_ref() {
            tv.shared
                .offset_ms
                .store(server_now_ms - local_ms(), Ordering::Relaxed);
        }
    }

    /// TV: the commands that came directly, once there are some (never, when not listening).
    pub(crate) async fn tv_commands(&self) -> Vec<RemoteCommand> {
        let rx = lock(&self.tv).as_ref().map(|t| t.commands.clone());
        let Some(rx) = rx else {
            return std::future::pending().await;
        };
        let mut rx = rx.lock().await;
        let Some(first) = rx.recv().await else {
            return std::future::pending().await;
        };
        let mut out = vec![first];
        while let Ok(c) = rx.try_recv() {
            out.push(c);
        }
        out
    }

    /// TV: what it plays now, to the phones linked directly (at once, before the server).
    pub(crate) fn tv_report(&self, report: &RemoteReport) {
        let Some(shared) = lock(&self.tv).as_ref().map(|t| t.shared.clone()) else {
            return;
        };
        *lock(&shared.last) = Some((report.clone(), shared.server_ms()));
        shared.version.fetch_add(1, Ordering::Relaxed);
        if let Some(state) = shared.state() {
            lock(&shared.phones).retain(|p| p.send(state.clone()).is_ok());
        }
    }

    // ----- phone -------------------------------------------------------------------------

    /// Phone: how to reach each TV, from the devices list.
    pub(crate) fn phone_devices(&self, entries: &[RemoteDeviceEntry]) {
        let mut infos = lock(&self.phone.infos);
        infos.clear();
        for e in entries {
            if let Some(d) = e.direct.as_ref().filter(|d| d.valid()) {
                infos.insert(e.device.id.clone(), d.clone());
            }
        }
    }

    /// Phone: sends `command` to the TV directly; false when it has to go through the server.
    pub(crate) async fn phone_command(&self, device: &str, command: &RemoteCommand) -> bool {
        let Some(link) = self.phone.link(device).await else {
            return false;
        };
        let id = self.phone.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&link.acks).insert(id, tx);
        let sent = link.out.send(ToTv {
            id,
            command: command.clone(),
        });
        if sent.is_ok() && matches!(tokio::time::timeout(ACK, rx).await, Ok(Ok(()))) {
            return true;
        }
        self.phone.failed(device, &link);
        false
    }

    /// Phone: the TV's state once its version differs from `after` (or after the usual wait),
    /// directly; None when it has to come from the server.
    pub(crate) async fn phone_state(&self, device: &str, after: u64) -> Option<RemoteState> {
        let link = self.phone.link(device).await?;
        let mut rx = link.state.clone();
        let start = Instant::now();
        let fresh = |(mut s, at): (RemoteState, Instant)| {
            // Dated when it was sent: move "now" on by the time it waited here.
            s.now_ms += at.elapsed().as_millis() as i64;
            s
        };
        loop {
            let cur = rx.borrow_and_update().clone();
            match &cur {
                Some((s, _)) if s.version != after => return cur.map(fresh),
                _ => {}
            }
            let wait = if cur.is_none() {
                FIRST_STATE
            } else {
                Duration::from_secs(WAIT_SECS)
            };
            match tokio::time::timeout_at((start + wait).into(), rx.changed()).await {
                Ok(Ok(())) => {}
                // The link closed: the server knows whether the TV is still there.
                Ok(Err(_)) => return None,
                Err(_) => return rx.borrow().clone().map(fresh),
            }
        }
    }
}

async fn accept(listener: TcpListener, shared: Arc<TvShared>, mut stopped: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            _ = stopped.changed() => return,
            r = listener.accept() => {
                let Ok((stream, _)) = r else { continue };
                if lock(&shared.phones).len() >= MAX_PHONES {
                    continue;
                }
                tokio::spawn(tv_link(stream, shared.clone(), stopped.clone()));
            }
        }
    }
}

/// One phone linked to this TV: its commands in, the states out.
async fn tv_link(stream: TcpStream, shared: Arc<TvShared>, mut stopped: watch::Receiver<bool>) {
    let _ = stream.set_nodelay(true);
    let (mut rd, mut wr) = stream.into_split();
    let handshake = async {
        let tv = direct::new_nonce()?;
        write_frame(&mut wr, &tv).await.ok()?;
        let got = read_frame(&mut rd).await.ok()?;
        if got.len() != direct::NONCE_LEN + direct::MAC_LEN {
            return None;
        }
        let (phone, proof) = got.split_at(direct::NONCE_LEN);
        if !direct::proof_ok(&shared.key, "phone", &tv, phone, proof) {
            return None;
        }
        write_frame(&mut wr, &direct::tv_proof(&shared.key, &tv, phone))
            .await
            .ok()?;
        direct::session(&shared.key, &tv, phone)
    };
    let Ok(Some((mut inbound, mut outbound))) = tokio::time::timeout(HANDSHAKE, handshake).await
    else {
        return;
    };
    let (tx, mut out) = mpsc::unbounded_channel::<ToPhone>();
    if let Some(s) = shared.state() {
        let _ = tx.send(s);
    }
    lock(&shared.phones).push(tx.clone());
    let writer = tokio::spawn(async move {
        while let Some(msg) = out.recv().await {
            let Ok(json) = serde_json::to_vec(&msg) else {
                continue;
            };
            let Some(sealed) = outbound.seal(&json) else {
                return;
            };
            if write_frame(&mut wr, &sealed).await.is_err() {
                return;
            }
        }
    });
    loop {
        tokio::select! {
            _ = stopped.changed() => break,
            f = read_frame(&mut rd) => {
                let Ok(f) = f else { break };
                let Some(plain) = inbound.open(f) else { break };
                let Ok(msg) = serde_json::from_slice::<ToTv>(&plain) else { continue };
                let _ = shared.commands.send(msg.command);
                if tx.send(ToPhone::Ack(msg.id)).is_err() {
                    break;
                }
            }
        }
    }
    writer.abort();
    lock(&shared.phones).retain(|p| !p.same_channel(&tx));
}

// ----- phone -----------------------------------------------------------------------------

#[derive(Default)]
struct Phone {
    infos: Mutex<HashMap<String, RemoteDirect>>,
    links: Mutex<HashMap<String, Arc<Link>>>,
    /// TVs that couldn't be reached directly: when, and with which key.
    failed: Mutex<HashMap<String, (Instant, String)>>,
    /// One link opened at a time (a press and the state poll at once open one, not two).
    connecting: tokio::sync::Mutex<()>,
    next_id: AtomicU64,
}

struct Link {
    key: String,
    out: mpsc::UnboundedSender<ToTv>,
    acks: Mutex<HashMap<u64, oneshot::Sender<()>>>,
    state: watch::Receiver<Option<(RemoteState, Instant)>>,
    alive: AtomicBool,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl Link {
    fn close(&self) {
        self.alive.store(false, Ordering::Relaxed);
        for t in lock(&self.tasks).drain(..) {
            t.abort();
        }
    }
}

impl Phone {
    fn failed(&self, device: &str, link: &Link) {
        link.close();
        lock(&self.links).remove(device);
        lock(&self.failed).insert(device.to_owned(), (Instant::now(), link.key.clone()));
    }

    /// The open link to `device`, opening it when it can be reached directly.
    async fn link(&self, device: &str) -> Option<Arc<Link>> {
        let info = lock(&self.infos).get(device).cloned()?;
        let current = || {
            lock(&self.links)
                .get(device)
                .filter(|l| l.alive.load(Ordering::Relaxed) && l.key == info.key)
                .cloned()
        };
        if let Some(l) = current() {
            return Some(l);
        }
        if let Some((at, key)) = lock(&self.failed).get(device)
            && *key == info.key
            && at.elapsed() < RETRY_AFTER
        {
            return None;
        }
        let _one = self.connecting.lock().await;
        if let Some(l) = current() {
            return Some(l);
        }
        match connect(&info).await {
            Some(l) => {
                lock(&self.links).insert(device.to_owned(), l.clone());
                lock(&self.failed).remove(device);
                Some(l)
            }
            None => {
                lock(&self.failed).insert(device.to_owned(), (Instant::now(), info.key.clone()));
                None
            }
        }
    }
}

async fn connect(info: &RemoteDirect) -> Option<Arc<Link>> {
    let key = direct::key_from_hex(&info.key)?;
    for addr in &info.addrs {
        let Ok(ip) = addr.parse::<IpAddr>() else {
            continue;
        };
        let Ok(Ok(stream)) =
            tokio::time::timeout(CONNECT, TcpStream::connect((ip, info.port))).await
        else {
            continue;
        };
        if let Ok(Some(link)) = tokio::time::timeout(HANDSHAKE, open(stream, &key, info)).await {
            return Some(link);
        }
    }
    None
}

async fn open(stream: TcpStream, key: &[u8; 32], info: &RemoteDirect) -> Option<Arc<Link>> {
    let _ = stream.set_nodelay(true);
    let (mut rd, mut wr) = stream.into_split();
    let tv = read_frame(&mut rd).await.ok()?;
    if tv.len() != direct::NONCE_LEN {
        return None;
    }
    let phone = direct::new_nonce()?;
    let mut hello = phone.to_vec();
    hello.extend_from_slice(&direct::phone_proof(key, &tv, &phone));
    write_frame(&mut wr, &hello).await.ok()?;
    // The TV proves it has the key too: nobody else on the network can pose as it.
    let proof = read_frame(&mut rd).await.ok()?;
    if !direct::proof_ok(key, "tv", &tv, &phone, &proof) {
        return None;
    }
    let (mut outbound, mut inbound) = direct::session(key, &tv, &phone)?;
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ToTv>();
    let (state_tx, state_rx) = watch::channel(None);
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let Ok(json) = serde_json::to_vec(&msg) else {
                continue;
            };
            let Some(sealed) = outbound.seal(&json) else {
                return;
            };
            if write_frame(&mut wr, &sealed).await.is_err() {
                return;
            }
        }
    });
    let link = Arc::new(Link {
        key: info.key.clone(),
        out: out_tx,
        acks: Mutex::new(HashMap::new()),
        state: state_rx,
        alive: AtomicBool::new(true),
        tasks: Mutex::new(vec![writer]),
    });
    let weak = Arc::downgrade(&link);
    let reader = tokio::spawn(async move {
        loop {
            let Ok(f) = read_frame(&mut rd).await else {
                break;
            };
            let Some(plain) = inbound.open(f) else { break };
            match serde_json::from_slice::<ToPhone>(&plain) {
                Ok(ToPhone::Ack(id)) => {
                    if let Some(l) = weak.upgrade()
                        && let Some(tx) = lock(&l.acks).remove(&id)
                    {
                        let _ = tx.send(());
                    }
                }
                Ok(ToPhone::State(s)) => {
                    let _ = state_tx.send(Some((*s, Instant::now())));
                }
                Err(_) => {}
            }
        }
        // Dropping `state_tx` tells the state polls the link is gone.
        if let Some(l) = weak.upgrade() {
            l.close();
        }
    });
    lock(&link.tasks).push(reader);
    Some(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls_give_host_and_port() {
        assert_eq!(
            host_port("https://watch.example.org"),
            Some(("watch.example.org".into(), 443))
        );
        assert_eq!(
            host_port("http://10.0.0.2:8080/x"),
            Some(("10.0.0.2".into(), 8080))
        );
        assert_eq!(
            host_port("https://[fd00::1]"),
            Some(("fd00::1".into(), 443))
        );
        assert_eq!(
            host_port("https://[fd00::1]:9000/"),
            Some(("fd00::1".into(), 9000))
        );
        assert_eq!(host_port("watch.example.org"), None);
    }

    fn entry(id: &str, direct: RemoteDirect) -> RemoteDeviceEntry {
        RemoteDeviceEntry {
            device: keep_service::remote::RemoteDevice {
                id: id.into(),
                name: "TV".into(),
                title: String::new(),
            },
            direct: Some(direct),
        }
    }

    fn cmd(action: keep_service::remote::RemoteAction) -> RemoteCommand {
        serde_json::from_value(serde_json::json!({ "action": action })).unwrap()
    }

    #[tokio::test]
    async fn a_phone_controls_a_tv_directly_and_falls_back_when_it_cant() {
        use keep_service::remote::RemoteAction;
        let (tv, phone) = (Direct::default(), Direct::default());
        // Nothing known about the TV yet: the server it is.
        assert!(!phone.phone_command("tv1", &cmd(RemoteAction::Pause)).await);
        let (info, fresh) = tv.tv_start("http://127.0.0.1:9").await.expect("listening");
        assert!(fresh);
        assert_eq!(
            tv.tv_start("http://127.0.0.1:9").await,
            Some((info.clone(), false))
        );
        tv.tv_clock(local_ms() + 5_000);
        tv.tv_report(&RemoteReport {
            title: "Silo".into(),
            playing: true,
            position_ms: 60_000,
            ..Default::default()
        });
        phone.phone_devices(&[entry("tv1", info.clone())]);
        // The state as the TV reported it, dated in the server's time.
        let s = phone.phone_state("tv1", 0).await.expect("direct state");
        assert_eq!(s.report.title, "Silo");
        assert!(s.version >= VERSION_BASE);
        assert!((s.at_ms - (local_ms() + 5_000)).abs() < 1_000);
        // A press reaches the TV, acknowledged.
        assert!(phone.phone_command("tv1", &cmd(RemoteAction::Pause)).await);
        let got = tokio::time::timeout(Duration::from_secs(2), tv.tv_commands())
            .await
            .unwrap();
        assert_eq!(got[0].action, RemoteAction::Pause);
        // The next report comes at once.
        let after = s.version;
        tv.tv_report(&RemoteReport {
            title: "Silo".into(),
            playing: false,
            position_ms: 61_000,
            ..Default::default()
        });
        let s = phone.phone_state("tv1", after).await.expect("next state");
        assert!(!s.report.playing && s.version != after);

        // Someone with the wrong key is refused, and goes through the server.
        let other = Direct::default();
        let mut forged = info.clone();
        forged.key = direct::new_key().unwrap();
        other.phone_devices(&[entry("tv1", forged)]);
        assert!(!other.phone_command("tv1", &cmd(RemoteAction::Stop)).await);

        // The TV leaves: the link ends and the phone asks the server.
        tv.tv_stop();
        assert!(phone.phone_state("tv1", s.version).await.is_none());
    }
}
