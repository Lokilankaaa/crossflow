//! Symmetric N-device Full Mesh runtime:
//! - Encrypted (`Noise_NNpsk0` + ChaCha20-Poly1305) non-blocking TCP transport per peer pair
//! - Concurrent inbound accept + background outbound dial (zero blocking on the 1000Hz loop)
//! - Deterministic simultaneous-dial tie-breaking (`local_id < remote_id`)
//! - 2D screen graph (`MeshLayoutBook`) supporting arbitrary N devices, multi-edge contacts & cycles,
//!   remembered screen positions per device, and Lamport revision gossip
//! - Direct 1-hop input routing (`A -> B -> C` without relay)

use crate::{
    arrangement::{Layout, Screen},
    pair_wire::Display,
    protocol::{FRAME_LEN, Frame},
    screen_runtime::{Binding, NativeRect, RuntimeLayout},
    security::{self, SecureChannel},
    session_metadata::{SharedLayout, SharedScreen},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs,
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    time::{Duration, Instant},
};

pub const MESH_MAX_RECORD_CIPHERTEXT: usize = 64 * 1024;
const TAG_FRAME: u8 = 1;
const TAG_CONTROL: u8 = 2;
const MAX_OUT_QUEUE: usize = 1024;
const MAX_MOTION_BACKPRESSURE_QUEUE: usize = 8;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);
pub const PEER_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(2);
pub const PEER_SILENCE_TIMEOUT: Duration = Duration::from_secs(18);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LayoutScaleMode {
    #[default]
    PhysicalSize,
    Logical,
    Native,
}

impl LayoutScaleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PhysicalSize => "physical_size",
            Self::Logical => "logical",
            Self::Native => "native",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "logical" | "dpi" => Self::Logical,
            "native" | "pixel" | "pixels" => Self::Native,
            _ => Self::PhysicalSize,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MeshControl {
    Hello {
        name: String,
        platform: String,
        displays: Vec<Display>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        display_scales: Vec<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        display_physical_mm: Vec<Option<(f64, f64)>>,
        layout_revision: u64,
        #[serde(default)]
        layout_screens: Vec<SharedScreen>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_scale_mode: Option<String>,
        #[serde(default)]
        aux_port: Option<u16>,
        #[serde(default)]
        supports_lock_control: bool,
        #[serde(default)]
        aux_follows_main_initiator: bool,
    },
    LayoutSync {
        revision: u64,
        screens: Vec<SharedScreen>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_scale_mode: Option<String>,
    },
    DisplaysUpdate {
        displays: Vec<Display>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        display_scales: Vec<f64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        display_physical_mm: Vec<Option<(f64, f64)>>,
    },
    FocusState {
        focus_device_id: Option<String>,
        focus_screen_id: Option<String>,
    },
    RevokeControl,
    KeepAlive,
    LockWorkstation,
    #[serde(other)]
    Unknown,
}

#[derive(Debug)]
pub enum MeshPacket {
    Input(Frame),
    Control(MeshControl),
}

pub struct HandshakedMeshPeer {
    pub conn: MeshPeerConn,
    pub remote_device_id: String,
    pub peer_addr: SocketAddr,
    pub initiator: bool,
    pub name: String,
    pub platform: String,
    pub displays: Vec<Display>,
    pub display_scales: Vec<f64>,
    pub display_physical_mm: Vec<Option<(f64, f64)>>,
    pub layout_revision: u64,
    pub layout_screens: Vec<SharedScreen>,
    pub layout_scale_mode: Option<String>,
    pub aux_port: Option<u16>,
    pub supports_lock_control: bool,
    pub aux_follows_main_initiator: bool,
}

/// Returns true ONLY for real Noise AEAD decryption / passphrase mismatch errors,
/// NEVER for TCP connect failures, busy timeouts, or connection resets.
pub fn is_passphrase_mismatch_error(error: &anyhow::Error) -> bool {
    let msg = format!("{error:#}");
    let lower = msg.to_ascii_lowercase();
    if lower.contains("timed out")
        || lower.contains("wouldblock")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("unexpected eof")
        || lower.contains("broken pipe")
        || lower.contains("aborted")
    {
        return false;
    }
    lower.contains("passphrase")
        || lower.contains("authenticate")
        || lower.contains("decrypt")
}

/// Deterministic tie-breaker when two peers dial each other simultaneously:
/// keep the connection initiated by the lexicographically smaller device ID.
pub fn preferred_initiator(local_id: &str, remote_id: &str) -> bool {
    local_id < remote_id
}

fn write_encrypted_blocking(
    stream: &mut TcpStream,
    ch: &mut SecureChannel,
    plaintext: &[u8],
) -> Result<()> {
    let ct = ch.encrypt(plaintext)?;
    ensure!(
        ct.len() <= MESH_MAX_RECORD_CIPHERTEXT,
        "mesh record exceeds ciphertext limit"
    );
    let len = (ct.len() as u32).to_be_bytes();
    stream.write_all(&len)?;
    stream.write_all(&ct)?;
    stream.flush()?;
    Ok(())
}

fn read_encrypted_blocking(stream: &mut TcpStream, ch: &mut SecureChannel) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    ensure!(
        (16..=MESH_MAX_RECORD_CIPHERTEXT).contains(&len),
        "invalid mesh record length"
    );
    let mut ct = vec![0u8; len];
    stream.read_exact(&mut ct)?;
    ch.decrypt(&ct)
}

fn encode_control_plaintext(ctrl: &MeshControl) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(ctrl)?;
    let mut plain = Vec::with_capacity(1 + body.len());
    plain.push(TAG_CONTROL);
    plain.extend_from_slice(&body);
    Ok(plain)
}

fn decode_packet(plain: &[u8]) -> Result<MeshPacket> {
    let (&tag, body) = plain
        .split_first()
        .context("empty mesh plaintext record")?;
    match tag {
        TAG_FRAME => {
            ensure!(body.len() == FRAME_LEN, "invalid mesh input frame length");
            let mut raw = [0u8; FRAME_LEN];
            raw.copy_from_slice(body);
            Ok(MeshPacket::Input(Frame::decode(&raw)?))
        }
        TAG_CONTROL => {
            let ctrl: MeshControl = serde_json::from_slice(body)?;
            Ok(MeshPacket::Control(ctrl))
        }
        _ => bail!("unknown mesh packet tag"),
    }
}

/// Perform Noise_NNpsk0 handshake and exchange `MeshControl::Hello` on a newly
/// accepted or dialed TCP stream, returning a ready non-blocking `HandshakedMeshPeer`.
#[allow(clippy::too_many_arguments)]
pub fn establish_mesh_peer(
    stream: TcpStream,
    peer_addr: SocketAddr,
    initiator: bool,
    local_device_id: &str,
    local_name: &str,
    local_displays: Vec<Display>,
    passphrase: Option<&str>,
    layout_revision: u64,
    layout_screens: Vec<SharedScreen>,
    local_aux_port: Option<u16>,
) -> Result<HandshakedMeshPeer> {
    establish_mesh_peer_with_metrics(
        stream,
        peer_addr,
        initiator,
        local_device_id,
        local_name,
        local_displays,
        Vec::new(),
        Vec::new(),
        None,
        passphrase,
        layout_revision,
        layout_screens,
        local_aux_port,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn establish_mesh_peer_with_metrics(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    initiator: bool,
    local_device_id: &str,
    local_name: &str,
    local_displays: Vec<Display>,
    local_display_scales: Vec<f64>,
    local_display_physical_mm: Vec<Option<(f64, f64)>>,
    local_layout_scale_mode: Option<String>,
    passphrase: Option<&str>,
    layout_revision: u64,
    layout_screens: Vec<SharedScreen>,
    local_aux_port: Option<u16>,
) -> Result<HandshakedMeshPeer> {
    stream.set_nonblocking(false)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;

    let (mut ch, remote_device_id) =
        security::handshake_lan_psk(&mut stream, local_device_id, passphrase, initiator)?;
    ensure!(
        remote_device_id != local_device_id,
        "mesh loopback self-connection rejected"
    );

    let local_hello = encode_control_plaintext(&MeshControl::Hello {
        name: local_name.to_string(),
        platform: std::env::consts::OS.to_string(),
        displays: local_displays,
        display_scales: local_display_scales,
        display_physical_mm: local_display_physical_mm,
        layout_revision,
        layout_screens,
        layout_scale_mode: local_layout_scale_mode,
        aux_port: local_aux_port,
        supports_lock_control: true,
        aux_follows_main_initiator: true,
    })?;

    let peer_plain = if initiator {
        write_encrypted_blocking(&mut stream, &mut ch, &local_hello)?;
        read_encrypted_blocking(&mut stream, &mut ch)?
    } else {
        let p = read_encrypted_blocking(&mut stream, &mut ch)?;
        write_encrypted_blocking(&mut stream, &mut ch, &local_hello)?;
        p
    };

    let MeshPacket::Control(MeshControl::Hello {
        name,
        platform,
        displays,
        display_scales,
        display_physical_mm,
        layout_revision: peer_rev,
        layout_screens: peer_screens,
        layout_scale_mode: peer_scale_mode,
        aux_port: peer_aux_port,
        supports_lock_control: peer_supports_lock,
        aux_follows_main_initiator: peer_aux_follows_main,
    }) = decode_packet(&peer_plain)?
    else {
        bail!("expected MeshControl::Hello after handshake");
    };
    crate::pair_wire::validate_inventory(&displays)?;

    stream.set_nonblocking(true)?;
    let conn = MeshPeerConn::new(stream, ch);
    Ok(HandshakedMeshPeer {
        conn,
        remote_device_id,
        peer_addr,
        initiator,
        name: if name.trim().is_empty() {
            "局域网设备".into()
        } else {
            name.trim().chars().take(48).collect()
        },
        platform,
        displays,
        display_scales,
        display_physical_mm,
        layout_revision: peer_rev,
        layout_screens: peer_screens,
        layout_scale_mode: peer_scale_mode,
        aux_port: peer_aux_port,
        supports_lock_control: peer_supports_lock,
        aux_follows_main_initiator: peer_aux_follows_main,
    })
}

/// Non-blocking encrypted framed TCP peer connection.
pub struct MeshPeerConn {
    stream: TcpStream,
    ch: SecureChannel,
    out_queue: VecDeque<Vec<u8>>,
    out_offset: usize,
    in_buf: Vec<u8>,
    last_rx: Instant,
    last_tx: Instant,
}

impl MeshPeerConn {
    fn new(stream: TcpStream, ch: SecureChannel) -> Self {
        let now = Instant::now();
        Self {
            stream,
            ch,
            out_queue: VecDeque::with_capacity(64),
            out_offset: 0,
            in_buf: Vec::with_capacity(4096),
            last_rx: now,
            last_tx: now,
        }
    }

    pub fn last_rx_elapsed(&self) -> Duration {
        self.last_rx.elapsed()
    }

    pub fn last_tx_elapsed(&self) -> Duration {
        self.last_tx.elapsed()
    }

    pub fn out_queue_len(&self) -> usize {
        self.out_queue.len()
    }

    /// Returns false when TCP has queued unsent records so callers can hold
    /// relative/absolute motion in `SharedSource` (lossless coalescing) while
    /// still sending discrete clicks, keys, scrolls, and control packets.
    pub fn can_queue_motion(&self) -> bool {
        self.out_queue.len() < MAX_MOTION_BACKPRESSURE_QUEUE
    }

    fn queue_plaintext(&mut self, plaintext: &[u8]) -> Result<()> {
        ensure!(
            self.out_queue.len() < MAX_OUT_QUEUE,
            "mesh peer outbound queue overflow"
        );
        let ct = self.ch.encrypt(plaintext)?;
        ensure!(
            ct.len() <= MESH_MAX_RECORD_CIPHERTEXT,
            "mesh record exceeds ciphertext limit"
        );
        let mut record = Vec::with_capacity(4 + ct.len());
        record.extend_from_slice(&(ct.len() as u32).to_be_bytes());
        record.extend_from_slice(&ct);
        self.out_queue.push_back(record);
        Ok(())
    }

    pub fn queue_frame(&mut self, frame: &Frame) -> Result<()> {
        let encoded = frame.encode()?;
        let mut plain = [0u8; 1 + FRAME_LEN];
        plain[0] = TAG_FRAME;
        plain[1..].copy_from_slice(&encoded);
        self.queue_plaintext(&plain)
    }

    pub fn queue_control(&mut self, ctrl: &MeshControl) -> Result<()> {
        let plain = encode_control_plaintext(ctrl)?;
        self.queue_plaintext(&plain)
    }

    pub fn flush(&mut self) -> Result<()> {
        while let Some(front) = self.out_queue.front() {
            match self.stream.write(&front[self.out_offset..]) {
                Ok(0) => bail!("mesh peer closed during write"),
                Ok(n) => {
                    self.out_offset += n;
                    self.last_tx = Instant::now();
                    if self.out_offset >= front.len() {
                        self.out_queue.pop_front();
                        self.out_offset = 0;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Flush pending outbound bytes and read all complete inbound decrypted packets.
    pub fn pump(&mut self) -> Result<Vec<MeshPacket>> {
        self.flush()?;
        let mut tmp = [0u8; 8192];
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => bail!("mesh peer disconnected"),
                Ok(n) => {
                    self.last_rx = Instant::now();
                    self.in_buf.extend_from_slice(&tmp[..n]);
                    if self.in_buf.len() > MESH_MAX_RECORD_CIPHERTEXT * 4 {
                        bail!("mesh inbound buffer exceeded safety limit");
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e.into()),
            }
        }

        let mut packets = Vec::new();
        while self.in_buf.len() >= 4 {
            let len = u32::from_be_bytes([
                self.in_buf[0],
                self.in_buf[1],
                self.in_buf[2],
                self.in_buf[3],
            ]) as usize;
            ensure!(
                (16..=MESH_MAX_RECORD_CIPHERTEXT).contains(&len),
                "invalid inbound mesh record length"
            );
            if self.in_buf.len() < 4 + len {
                break;
            }
            let ct = self.in_buf[4..4 + len].to_vec();
            self.in_buf.drain(..4 + len);
            let plain = self.ch.decrypt(&ct)?;
            packets.push(decode_packet(&plain)?);
        }
        Ok(packets)
    }
}

// ---------------------------------------------------------------------------
// MeshLayoutBook: N-device 2D screen graph with cycle support & Lamport gossip
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SavedMeshLayoutDisk {
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    saved_positions: HashMap<String, (f64, f64)>,
    #[serde(default)]
    saved_positions_by_mode: HashMap<String, HashMap<String, (f64, f64)>>,
}

pub fn validate_mesh_screens(screens: &[SharedScreen]) -> Result<()> {
    ensure!(
        !screens.is_empty() && screens.len() <= 64,
        "mesh layout must contain 1..64 screens"
    );
    let mut native = HashSet::new();
    for s in screens {
        ensure!(
            !s.id.is_empty()
                && s.id.len() <= 128
                && !s.device_id.is_empty()
                && !s.native_id.is_empty()
                && s.native_id.len() <= 256
                && !s.id.chars().any(char::is_control)
                && !s.native_id.chars().any(char::is_control),
            "invalid mesh screen identity"
        );
        ensure!(
            s.width >= 1.0
                && s.height >= 1.0
                && [s.x, s.y, s.width, s.height]
                    .iter()
                    .all(|v| v.is_finite() && v.abs() <= 1_000_000.0),
            "invalid mesh screen geometry"
        );
        ensure!(
            native.insert((&s.device_id, &s.native_id)),
            "duplicate device display in mesh layout"
        );
    }
    Layout::new(
        screens
            .iter()
            .map(|s| Screen {
                id: s.id.clone(),
                device_id: s.device_id.clone(),
                x: s.x,
                y: s.y,
                width: s.width,
                height: s.height,
            })
            .collect(),
    )?;
    Ok(())
}

fn pos_key(device_id: &str, native_id: &str) -> String {
    format!("{device_id}:{native_id}")
}

pub fn canonical_screen_id(device_id: &str, wire_id: u32) -> String {
    let prefix = &device_id[..device_id.len().min(12)];
    format!("dev-{prefix}-d{wire_id}")
}

/// Deterministic global screen numbering order across all nodes in the mesh:
/// groups screens into horizontal rows (360px vertical buckets relative to `min_y`)
/// so side-by-side monitors with small vertical offsets stay left-to-right on the
/// same row, then sorts top-to-bottom, left-to-right, and finally by canonical `id`.
///
/// Every device in the mesh computes the exact same `#1, #2, #3...` numbering for
/// the same 2D layout regardless of which device is local.
pub fn ordered_screens(screens: &[SharedScreen]) -> Vec<SharedScreen> {
    let mut sorted = screens.to_vec();
    let min_y = sorted
        .iter()
        .map(|s| s.y)
        .filter(|y| y.is_finite())
        .fold(f64::INFINITY, f64::min);
    let min_h = sorted
        .iter()
        .map(|s| s.height)
        .filter(|h| h.is_finite() && *h >= 1.0)
        .fold(f64::INFINITY, f64::min);
    let base_y = if min_y.is_finite() { min_y } else { 0.0 };
    let row_band = if min_h.is_finite() {
        (min_h * 0.45).clamp(60.0, 360.0)
    } else {
        360.0
    };
    sorted.sort_by(|a, b| {
        let row_a = ((a.y - base_y) / row_band).floor() as i64;
        let row_b = ((b.y - base_y) / row_band).floor() as i64;
        row_a
            .cmp(&row_b)
            .then_with(|| (a.x.round() as i64).cmp(&(b.x.round() as i64)))
            .then_with(|| (a.y.round() as i64).cmp(&(b.y.round() as i64)))
            .then_with(|| a.id.cmp(&b.id))
    });
    sorted
}

fn screens_touch(a: &SharedScreen, b: &SharedScreen) -> bool {
    const EPS: f64 = 1e-3;
    let a_r = a.x + a.width;
    let a_b = a.y + a.height;
    let b_r = b.x + b.width;
    let b_b = b.y + b.height;
    let horiz_touch = ((a_r - b.x).abs() <= EPS || (b_r - a.x).abs() <= EPS)
        && a.y.max(b.y) + EPS < a_b.min(b_b);
    let vert_touch = ((a_b - b.y).abs() <= EPS || (b_b - a.y).abs() <= EPS)
        && a.x.max(b.x) + EPS < a_r.min(b_r);
    horiz_touch || vert_touch
}

fn all_screens_connected(screens: &[SharedScreen]) -> bool {
    if screens.len() <= 1 {
        return true;
    }
    let mut visited = vec![false; screens.len()];
    let mut stack = vec![0usize];
    visited[0] = true;
    let mut count = 1usize;
    while let Some(i) = stack.pop() {
        for j in 0..screens.len() {
            if !visited[j] && screens_touch(&screens[i], &screens[j]) {
                visited[j] = true;
                count += 1;
                stack.push(j);
            }
        }
    }
    count == screens.len()
}

pub struct MeshLayoutBook {
    revision: u64,
    saved_positions: HashMap<String, (f64, f64)>,
    saved_positions_by_mode: HashMap<String, HashMap<String, (f64, f64)>>,
    active_mode: LayoutScaleMode,
    active_screens: Vec<SharedScreen>,
}

impl MeshLayoutBook {
    pub fn load(path: &Path) -> Self {
        let disk = fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<SavedMeshLayoutDisk>(&b).ok())
            .unwrap_or_default();
        let mut by_mode = disk.saved_positions_by_mode;
        if !disk.saved_positions.is_empty() && !by_mode.contains_key("native") {
            by_mode.insert("native".into(), disk.saved_positions.clone());
        }
        Self {
            revision: disk.revision.max(1),
            saved_positions: disk.saved_positions,
            saved_positions_by_mode: by_mode,
            active_mode: LayoutScaleMode::Native,
            active_screens: Vec::new(),
        }
    }

    pub fn save(&self, path: &Path) {
        let mut by_mode = self.saved_positions_by_mode.clone();
        by_mode.insert(
            self.active_mode.as_str().into(),
            self.saved_positions.clone(),
        );
        let disk = SavedMeshLayoutDisk {
            revision: self.revision,
            saved_positions: self.saved_positions.clone(),
            saved_positions_by_mode: by_mode,
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&disk) {
            let _ = fs::write(path, bytes);
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn active_screens(&self) -> &[SharedScreen] {
        &self.active_screens
    }

    pub fn to_shared_layout(&self, local_device_id: &str, first_peer_id: &str) -> Option<SharedLayout> {
        if self.active_screens.is_empty() {
            return None;
        }
        Some(SharedLayout {
            schema: 1,
            source_device_id: local_device_id.to_string(),
            receiver_device_id: first_peer_id.to_string(),
            screens: self.active_screens.clone(),
        })
    }

    pub fn set_mode(&mut self, mode: LayoutScaleMode) {
        if self.active_mode == mode {
            return;
        }
        self.saved_positions_by_mode.insert(
            self.active_mode.as_str().into(),
            std::mem::take(&mut self.saved_positions),
        );
        self.active_mode = mode;
        self.saved_positions = self
            .saved_positions_by_mode
            .get(mode.as_str())
            .cloned()
            .unwrap_or_default();
    }

    pub fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }
}

fn normalize_display_scale(scale: Option<f64>) -> f64 {
    match scale {
        Some(s) if s.is_finite() && (0.5..=8.0).contains(&s) => s,
        _ => 1.0,
    }
}

fn rects_overlap(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

/// Convert a single device's physical monitor rectangles into logical (DPI-scaled)
/// arrangement rectangles `(x, y, width, height)` normalized to `(0, 0)` origin,
/// while preserving exact edge adjacency across both uniform-DPI and mixed-DPI setups.
/// `Binding::native` always keeps the untouched physical coordinates for input routing.
pub fn compute_logical_device_rects(
    displays: &[Display],
    scales: &[f64],
) -> Vec<(f64, f64, f64, f64)> {
    compute_device_layout_rects(displays, scales, &[], LayoutScaleMode::Logical)
}

/// Convert a single device's physical monitor rectangles into layout rectangles
/// `(x, y, width, height)` normalized to `(0, 0)` origin according to `mode`:
/// - `PhysicalSize`: real-world monitor dimensions in millimeters (from EDID),
///   falling back to ~96 DPI logical mm when EDID physical size is unavailable.
/// - `Logical`: DPI-scaled logical resolution (`physical / scale`).
/// - `Native`: untouched OS display coordinates (`Display.width x Display.height`).
/// `Binding::native` always keeps the untouched OS coordinates for input routing.
pub fn compute_device_layout_rects(
    displays: &[Display],
    scales: &[f64],
    physical_mm: &[Option<(f64, f64)>],
    mode: LayoutScaleMode,
) -> Vec<(f64, f64, f64, f64)> {
    if displays.is_empty() {
        return Vec::new();
    }
    if mode == LayoutScaleMode::Native {
        let min_x = displays.iter().map(|d| d.x).fold(f64::INFINITY, f64::min);
        let min_y = displays.iter().map(|d| d.y).fold(f64::INFINITY, f64::min);
        return displays
            .iter()
            .map(|d| (d.x - min_x, d.y - min_y, d.width, d.height))
            .collect();
    }

    let norm_scales: Vec<f64> = (0..displays.len())
        .map(|i| normalize_display_scale(scales.get(i).copied()))
        .collect();
    let dims: Vec<(f64, f64)> = displays
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let s = norm_scales[i];
            match mode {
                LayoutScaleMode::Native => (d.width, d.height),
                LayoutScaleMode::Logical => {
                    if (s - 1.0).abs() < 1e-6 {
                        (d.width, d.height)
                    } else {
                        ((d.width / s).round().max(1.0), (d.height / s).round().max(1.0))
                    }
                }
                LayoutScaleMode::PhysicalSize => {
                    if let Some(Some((w_mm, h_mm))) = physical_mm.get(i)
                        && w_mm.is_finite()
                        && h_mm.is_finite()
                        && (50.0..=3000.0).contains(w_mm)
                        && (50.0..=3000.0).contains(h_mm)
                    {
                        (w_mm.round().max(1.0), h_mm.round().max(1.0))
                    } else {
                        // Fallback (~96 logical DPI = 3.78 px/mm) when EDID size is missing
                        let lw = d.width / s;
                        let lh = d.height / s;
                        ((lw / 3.78).round().max(50.0), (lh / 3.78).round().max(50.0))
                    }
                }
            }
        })
        .collect();

    if displays.len() == 1 {
        return vec![(0.0, 0.0, dims[0].0, dims[0].1)];
    }

    let first_scale = norm_scales[0];
    let uniform_scale =
        mode == LayoutScaleMode::Logical && norm_scales.iter().all(|&s| (s - first_scale).abs() < 1e-6);
    if uniform_scale {
        let min_x = displays.iter().map(|d| d.x).fold(f64::INFINITY, f64::min);
        let min_y = displays.iter().map(|d| d.y).fold(f64::INFINITY, f64::min);
        let rects: Vec<(f64, f64, f64, f64)> = displays
            .iter()
            .zip(&dims)
            .map(|(d, &(lw, lh))| {
                if (first_scale - 1.0).abs() < 1e-6 {
                    (d.x - min_x, d.y - min_y, lw, lh)
                } else {
                    (
                        ((d.x - min_x) / first_scale).round(),
                        ((d.y - min_y) / first_scale).round(),
                        lw,
                        lh,
                    )
                }
            })
            .collect();
        let any_overlap = (0..rects.len())
            .any(|i| ((i + 1)..rects.len()).any(|j| rects_overlap(rects[i], rects[j])));
        if !any_overlap {
            return rects;
        }
    }

    // Multi-monitor placement: start from the primary (or leftmost) monitor
    // and snap each touching monitor flush onto its neighbor's logical/physical edge.
    let root = displays
        .iter()
        .position(|d| d.x.abs() < 1e-6 && d.y.abs() < 1e-6)
        .unwrap_or_else(|| {
            displays
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)))
                .map(|(i, _)| i)
                .unwrap_or(0)
        });
    let mut placed: Vec<Option<(f64, f64, f64, f64)>> = vec![None; displays.len()];
    placed[root] = Some((0.0, 0.0, dims[root].0, dims[root].1));

    while placed.iter().any(Option::is_none) {
        let mut best: Option<(usize, f64, (f64, f64, f64, f64))> = None;
        for (i, d) in displays.iter().enumerate() {
            if placed[i].is_some() {
                continue;
            }
            let (lw, lh) = dims[i];
            for (j, dj) in displays.iter().enumerate() {
                let Some(pj) = placed[j] else {
                    continue;
                };
                // Check physical edge contacts (right, left, bottom, top)
                let v_ov = (d.y + d.height).min(dj.y + dj.height) - d.y.max(dj.y);
                let h_ov = (d.x + d.width).min(dj.x + dj.width) - d.x.max(dj.x);
                let mut candidates: Vec<(f64, (f64, f64, f64, f64))> = Vec::new();
                if v_ov > 0.0 && (d.x - (dj.x + dj.width)).abs() <= 2.0 {
                    let ly = (pj.1 + ((d.y - dj.y) / dj.height) * pj.3).round();
                    candidates.push((v_ov, (pj.0 + pj.2, ly, lw, lh)));
                }
                if v_ov > 0.0 && ((d.x + d.width) - dj.x).abs() <= 2.0 {
                    let ly = (pj.1 + ((d.y - dj.y) / dj.height) * pj.3).round();
                    candidates.push((v_ov, (pj.0 - lw, ly, lw, lh)));
                }
                if h_ov > 0.0 && (d.y - (dj.y + dj.height)).abs() <= 2.0 {
                    let lx = (pj.0 + ((d.x - dj.x) / dj.width) * pj.2).round();
                    candidates.push((h_ov, (lx, pj.1 + pj.3, lw, lh)));
                }
                if h_ov > 0.0 && ((d.y + d.height) - dj.y).abs() <= 2.0 {
                    let lx = (pj.0 + ((d.x - dj.x) / dj.width) * pj.2).round();
                    candidates.push((h_ov, (lx, pj.1 - lh, lw, lh)));
                }
                for (score, cand) in candidates {
                    let collides = placed
                        .iter()
                        .flatten()
                        .any(|&other| rects_overlap(cand, other));
                    if !collides && best.is_none_or(|(_, s, _)| score > s) {
                        best = Some((i, score, cand));
                    }
                }
            }
        }
        if let Some((idx, _, rect)) = best {
            placed[idx] = Some(rect);
        } else {
            let next_idx = placed.iter().position(Option::is_none).unwrap();
            let (lw, lh) = dims[next_idx];
            let max_r = placed
                .iter()
                .flatten()
                .map(|r| r.0 + r.2)
                .fold(0.0f64, f64::max);
            placed[next_idx] = Some((max_r, 0.0, lw, lh));
        }
    }

    let mut out: Vec<(f64, f64, f64, f64)> = placed.into_iter().map(Option::unwrap).collect();
    let min_x = out.iter().map(|r| r.0).fold(f64::INFINITY, f64::min);
    let min_y = out.iter().map(|r| r.1).fold(f64::INFINITY, f64::min);
    for r in &mut out {
        r.0 -= min_x;
        r.1 -= min_y;
    }
    out
}

/// Produce UI-friendly `Display` copies for local preview before peers connect.
pub fn displays_for_ui_mode(
    displays: &[Display],
    scales: &[f64],
    physical_mm: &[Option<(f64, f64)>],
    mode: LayoutScaleMode,
) -> Vec<Display> {
    let rects = compute_device_layout_rects(displays, scales, physical_mm, mode);
    displays
        .iter()
        .zip(rects)
        .map(|(d, (x, y, width, height))| Display {
            native_id: d.native_id.clone(),
            wire_id: d.wire_id,
            x,
            y,
            width,
            height,
        })
        .collect()
}

/// Compute per-screen `(mx, my)` multipliers so cursor speed on every remote screen
/// stays 100% invariant regardless of whether the layout uses millimeters (`PhysicalSize`),
/// DPI-scaled logical coordinates (`Logical`), or raw pixels (`Native`).
pub fn compute_screen_motion_scales(
    runtime: &RuntimeLayout,
    mode: LayoutScaleMode,
    local_device_id: &str,
    local_displays: &[Display],
    local_scales: &[f64],
    remote_displays: &BTreeMap<String, Vec<Display>>,
    remote_scales: &BTreeMap<String, Vec<f64>>,
) -> HashMap<String, (f64, f64)> {
    let mut dpi_by_screen: HashMap<String, f64> = HashMap::new();
    for (i, d) in local_displays.iter().enumerate() {
        dpi_by_screen.insert(
            canonical_screen_id(local_device_id, d.wire_id),
            normalize_display_scale(local_scales.get(i).copied()),
        );
    }
    for (peer_id, displays) in remote_displays {
        let scales = remote_scales.get(peer_id).map(Vec::as_slice).unwrap_or(&[]);
        for (i, d) in displays.iter().enumerate() {
            dpi_by_screen.insert(
                canonical_screen_id(peer_id, d.wire_id),
                normalize_display_scale(scales.get(i).copied()),
            );
        }
    }

    let mut out = HashMap::with_capacity(runtime.bindings.len());
    for b in &runtime.bindings {
        let Ok(s) = runtime.screen(&b.screen_id) else {
            continue;
        };
        let dpi = dpi_by_screen.get(&b.screen_id).copied().unwrap_or(1.0);
        let (ref_w, ref_h) = match mode {
            LayoutScaleMode::Native => (b.native.width.max(1.0), b.native.height.max(1.0)),
            LayoutScaleMode::Logical | LayoutScaleMode::PhysicalSize => (
                (b.native.width / dpi).max(1.0),
                (b.native.height / dpi).max(1.0),
            ),
        };
        out.insert(b.screen_id.clone(), (s.width / ref_w, s.height / ref_h));
    }
    out
}

impl MeshLayoutBook {
    pub fn rebuild(
        &mut self,
        local_device_id: &str,
        local_displays: &[Display],
        remote_peers: &BTreeMap<String, Vec<Display>>,
    ) -> Result<RuntimeLayout> {
        let empty_scales = BTreeMap::new();
        let empty_mm = BTreeMap::new();
        self.rebuild_with_metrics(
            local_device_id,
            local_displays,
            &[],
            &[],
            remote_peers,
            &empty_scales,
            &empty_mm,
            LayoutScaleMode::Native,
        )
    }

    pub fn rebuild_with_scales(
        &mut self,
        local_device_id: &str,
        local_displays: &[Display],
        local_scales: &[f64],
        remote_peers: &BTreeMap<String, Vec<Display>>,
        remote_scales: &BTreeMap<String, Vec<f64>>,
    ) -> Result<RuntimeLayout> {
        let empty_mm = BTreeMap::new();
        self.rebuild_with_metrics(
            local_device_id,
            local_displays,
            local_scales,
            &[],
            remote_peers,
            remote_scales,
            &empty_mm,
            LayoutScaleMode::Logical,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rebuild_with_metrics(
        &mut self,
        local_device_id: &str,
        local_displays: &[Display],
        local_scales: &[f64],
        local_mm: &[Option<(f64, f64)>],
        remote_peers: &BTreeMap<String, Vec<Display>>,
        remote_scales: &BTreeMap<String, Vec<f64>>,
        remote_mm: &BTreeMap<String, Vec<Option<(f64, f64)>>>,
        mode: LayoutScaleMode,
    ) -> Result<RuntimeLayout> {
        self.set_mode(mode);
        let mut device_groups: Vec<(&str, &[Display], &[f64], &[Option<(f64, f64)>])> =
            Vec::with_capacity(1 + remote_peers.len());
        device_groups.push((local_device_id, local_displays, local_scales, local_mm));
        for (peer_id, displays) in remote_peers {
            let scales = remote_scales
                .get(peer_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mm = remote_mm.get(peer_id).map(Vec::as_slice).unwrap_or(&[]);
            device_groups.push((peer_id.as_str(), displays.as_slice(), scales, mm));
        }
        // Sort deterministically by device_id so every peer in the mesh computes the
        // exact same initial 2D arrangement on cold start regardless of which node is local.
        device_groups.sort_by(|a, b| a.0.cmp(b.0));

        let mut placed: Vec<SharedScreen> = Vec::new();
        let mut bindings: Vec<Binding> = Vec::new();

        for &(dev_id, displays, scales, mm) in &device_groups {
            if displays.is_empty() {
                continue;
            }
            let logical = compute_device_layout_rects(displays, scales, mm, mode);
            // 1. Try placing all of this device's monitors at their remembered positions.
            let all_saved = displays
                .iter()
                .all(|d| self.saved_positions.contains_key(&pos_key(dev_id, &d.native_id)));
            let mut candidate_screens = Vec::with_capacity(displays.len());
            let mut candidate_bindings = Vec::with_capacity(displays.len());

            if all_saved {
                for (d, &(_, _, lw, lh)) in displays.iter().zip(&logical) {
                    let (sx, sy) = self.saved_positions[&pos_key(dev_id, &d.native_id)];
                    let sid = canonical_screen_id(dev_id, d.wire_id);
                    candidate_screens.push(SharedScreen {
                        id: sid.clone(),
                        device_id: dev_id.to_string(),
                        native_id: d.native_id.clone(),
                        x: sx,
                        y: sy,
                        width: lw,
                        height: lh,
                    });
                    candidate_bindings.push(Binding {
                        screen_id: sid,
                        native_id: d.wire_id.to_string(),
                        native: NativeRect {
                            x: d.x,
                            y: d.y,
                            width: d.width,
                            height: d.height,
                        },
                    });
                }
            }

            let mut trial = placed.clone();
            trial.extend(candidate_screens.iter().cloned());
            let saved_ok = all_saved && validate_mesh_screens(&trial).is_ok();

            if !saved_ok {
                candidate_screens.clear();
                candidate_bindings.clear();
                let rightmost = placed.iter().max_by(|a, b| {
                    (a.x + a.width)
                        .total_cmp(&(b.x + b.width))
                        .then_with(|| a.y.total_cmp(&b.y))
                        .then_with(|| a.id.cmp(&b.id))
                });
                let (base_x, base_y) = match rightmost {
                    Some(anchor) => (anchor.x + anchor.width, anchor.y),
                    None => (0.0, 0.0),
                };
                for (d, &(lx, ly, lw, lh)) in displays.iter().zip(&logical) {
                    let sid = canonical_screen_id(dev_id, d.wire_id);
                    let sx = base_x + lx;
                    let sy = base_y + ly;
                    candidate_screens.push(SharedScreen {
                        id: sid.clone(),
                        device_id: dev_id.to_string(),
                        native_id: d.native_id.clone(),
                        x: sx,
                        y: sy,
                        width: lw,
                        height: lh,
                    });
                    candidate_bindings.push(Binding {
                        screen_id: sid,
                        native_id: d.wire_id.to_string(),
                        native: NativeRect {
                            x: d.x,
                            y: d.y,
                            width: d.width,
                            height: d.height,
                        },
                    });
                }
            }

            if !all_saved {
                for s in &candidate_screens {
                    self.saved_positions
                        .entry(pos_key(&s.device_id, &s.native_id))
                        .or_insert((s.x, s.y));
                }
            }
            placed.extend(candidate_screens);
            bindings.extend(candidate_bindings);
        }

        // If an intermediate bridge device in a 3+ device chain is temporarily offline
        // (e.g. A — B — C while B reconnects), or a display rotated/resized/rescaled leaving
        // a dead gap, compute a temporary edge-to-edge placement for the active screens
        // WITHOUT overwriting `saved_positions`. As soon as the bridge device returns,
        // the user's saved multi-device layout restores automatically!
        if !all_screens_connected(&placed) {
            let mut resnapped: Vec<SharedScreen> = Vec::with_capacity(placed.len());
            let mut resnapped_bindings: Vec<Binding> = Vec::with_capacity(bindings.len());
            for &(dev_id, displays, scales, mm) in &device_groups {
                if displays.is_empty() {
                    continue;
                }
                let logical = compute_device_layout_rects(displays, scales, mm, mode);
                let anchor_x = resnapped
                    .iter()
                    .map(|s| s.x + s.width)
                    .fold(f64::NEG_INFINITY, f64::max);
                let base_x = if anchor_x.is_finite() { anchor_x } else { 0.0 };
                let base_y = 0.0;
                for (d, &(lx, ly, lw, lh)) in displays.iter().zip(&logical) {
                    let sid = canonical_screen_id(dev_id, d.wire_id);
                    let sx = base_x + lx;
                    let sy = base_y + ly;
                    resnapped.push(SharedScreen {
                        id: sid.clone(),
                        device_id: dev_id.to_string(),
                        native_id: d.native_id.clone(),
                        x: sx,
                        y: sy,
                        width: lw,
                        height: lh,
                    });
                    resnapped_bindings.push(Binding {
                        screen_id: sid,
                        native_id: d.wire_id.to_string(),
                        native: NativeRect {
                            x: d.x,
                            y: d.y,
                            width: d.width,
                            height: d.height,
                        },
                    });
                }
            }
            placed = resnapped;
            bindings = resnapped_bindings;
        }

        validate_mesh_screens(&placed)?;
        self.active_screens = placed.clone();
        let layout = Layout::new(
            placed
                .iter()
                .map(|s| Screen {
                    id: s.id.clone(),
                    device_id: s.device_id.clone(),
                    x: s.x,
                    y: s.y,
                    width: s.width,
                    height: s.height,
                })
                .collect(),
        )?;
        let runtime = RuntimeLayout {
            layout,
            local_device_id: local_device_id.to_string(),
            remote_device_id: "*".into(),
            bindings,
        };
        runtime.validate()?;
        Ok(runtime)
    }

    /// Apply a user-dragged layout from the UI: validates non-overlap (allowing cycles!),
    /// remembers every screen's new position, increments Lamport revision, and rebuilds RuntimeLayout.
    pub fn apply_user_layout(
        &mut self,
        screens: &[SharedScreen],
        local_device_id: &str,
        local_displays: &[Display],
        remote_peers: &BTreeMap<String, Vec<Display>>,
    ) -> Result<RuntimeLayout> {
        let empty = BTreeMap::new();
        let empty_mm = BTreeMap::new();
        self.apply_user_layout_with_metrics(
            screens,
            local_device_id,
            local_displays,
            &[],
            &[],
            remote_peers,
            &empty,
            &empty_mm,
            LayoutScaleMode::Native,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply_user_layout_with_metrics(
        &mut self,
        screens: &[SharedScreen],
        local_device_id: &str,
        local_displays: &[Display],
        local_scales: &[f64],
        local_mm: &[Option<(f64, f64)>],
        remote_peers: &BTreeMap<String, Vec<Display>>,
        remote_scales: &BTreeMap<String, Vec<f64>>,
        remote_mm: &BTreeMap<String, Vec<Option<(f64, f64)>>>,
        mode: LayoutScaleMode,
    ) -> Result<RuntimeLayout> {
        self.set_mode(mode);
        validate_mesh_screens(screens)?;
        for s in screens {
            self.saved_positions
                .insert(pos_key(&s.device_id, &s.native_id), (s.x, s.y));
        }
        self.revision = self.revision.saturating_add(1);
        self.rebuild_with_metrics(
            local_device_id,
            local_displays,
            local_scales,
            local_mm,
            remote_peers,
            remote_scales,
            remote_mm,
            mode,
        )
    }

    /// Merge a remote peer's Lamport-versioned layout update if `remote_revision > self.revision`,
    /// or fill in previously-unknown screen positions when `remote_revision == self.revision`
    /// so a newly joined 3rd peer converges without a revision storm.
    pub fn merge_remote_layout(
        &mut self,
        remote_revision: u64,
        remote_screens: &[SharedScreen],
        local_device_id: &str,
        local_displays: &[Display],
        remote_peers: &BTreeMap<String, Vec<Display>>,
    ) -> Result<Option<RuntimeLayout>> {
        let empty = BTreeMap::new();
        let empty_mm = BTreeMap::new();
        self.merge_remote_layout_with_metrics(
            "",
            remote_revision,
            remote_screens,
            local_device_id,
            local_displays,
            &[],
            &[],
            remote_peers,
            &empty,
            &empty_mm,
            LayoutScaleMode::Native,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn merge_remote_layout_with_metrics(
        &mut self,
        remote_device_id: &str,
        remote_revision: u64,
        remote_screens: &[SharedScreen],
        local_device_id: &str,
        local_displays: &[Display],
        local_scales: &[f64],
        local_mm: &[Option<(f64, f64)>],
        remote_peers: &BTreeMap<String, Vec<Display>>,
        remote_scales: &BTreeMap<String, Vec<f64>>,
        remote_mm: &BTreeMap<String, Vec<Option<(f64, f64)>>>,
        mode: LayoutScaleMode,
    ) -> Result<Option<RuntimeLayout>> {
        self.set_mode(mode);
        if remote_revision < self.revision || remote_screens.is_empty() {
            return Ok(None);
        }
        if validate_mesh_screens(remote_screens).is_err() {
            return Ok(None);
        }
        if remote_revision == self.revision {
            // Deterministic canonical-leader tie-breaker (`remote_device_id < local_device_id`,
            // matching `preferred_initiator`): if two peers start with the same Lamport revision
            // but divergent saved positions, both immediately converge without a revision storm.
            let prefer_remote =
                !remote_device_id.is_empty() && preferred_initiator(remote_device_id, local_device_id);
            let mut changed = false;
            for s in remote_screens {
                let key = pos_key(&s.device_id, &s.native_id);
                match self.saved_positions.get(&key) {
                    None => {
                        self.saved_positions.insert(key, (s.x, s.y));
                        changed = true;
                    }
                    Some(&(ox, oy))
                        if prefer_remote && ((ox - s.x).abs() > 1e-6 || (oy - s.y).abs() > 1e-6) =>
                    {
                        self.saved_positions.insert(key, (s.x, s.y));
                        changed = true;
                    }
                    _ => {}
                }
            }
            if !changed {
                return Ok(None);
            }
            return Ok(Some(self.rebuild_with_metrics(
                local_device_id,
                local_displays,
                local_scales,
                local_mm,
                remote_peers,
                remote_scales,
                remote_mm,
                mode,
            )?));
        }
        for s in remote_screens {
            self.saved_positions
                .insert(pos_key(&s.device_id, &s.native_id), (s.x, s.y));
        }
        self.revision = remote_revision;
        Ok(Some(self.rebuild_with_metrics(
            local_device_id,
            local_displays,
            local_scales,
            local_mm,
            remote_peers,
            remote_scales,
            remote_mm,
            mode,
        )?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arrangement::Point;
    use crate::routed_desktop::RoutedInput;
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;
    use std::thread;

    fn disp(native_id: &str, wire_id: u32, x: f64, y: f64, width: f64, height: f64) -> Display {
        Display {
            native_id: native_id.into(),
            wire_id,
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn passphrase_mismatch_classifier_ignores_timeouts_and_catches_decrypt_failures() {
        assert!(!is_passphrase_mismatch_error(&anyhow::anyhow!(
            "Read handshake: timed out"
        )));
        assert!(!is_passphrase_mismatch_error(&anyhow::anyhow!(
            "Connection refused"
        )));
        assert!(!is_passphrase_mismatch_error(&anyhow::anyhow!(
            "unexpected eof"
        )));
        assert!(is_passphrase_mismatch_error(&anyhow::anyhow!(
            "Authenticate LAN peer: Decrypt"
        )));
        assert!(is_passphrase_mismatch_error(&anyhow::anyhow!(
            "passphrase mismatch"
        )));
    }

    #[test]
    fn three_device_cycle_topology_routes_directly_a_to_b_to_c_to_a() {
        let win1 = "1".repeat(64);
        let mac = "2".repeat(64);
        let win2 = "3".repeat(64);

        let local_displays = vec![
            disp("WIN1-L", 1, 0., 0., 1920., 1080.),
            disp("WIN1-R", 2, 1920., 0., 1920., 1080.),
        ];
        let mut remotes = BTreeMap::new();
        remotes.insert(mac.clone(), vec![disp("MAC-1", 10, 0., 0., 1470., 956.)]);
        remotes.insert(win2.clone(), vec![disp("WIN2-1", 20, 0., 0., 1920., 1080.)]);

        let mut book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::Native,
            active_screens: Vec::new(),
        };
        let _initial = book.rebuild(&win1, &local_displays, &remotes).unwrap();

        // Arrange into a TRUE CYCLE:
        // - Mac sits directly above BOTH Win1-L and Win1-R (x: 1200..2670, y: -956..0)
        // - Win2 sits to the right of Mac AND above Win1-R (x: 2670..4590, y: -1080..0)
        // So: Win1-L <-> Mac <-> Win2 <-> Win1-R <-> Win1-L!
        let cycle_screens = vec![
            SharedScreen {
                id: canonical_screen_id(&win1, 1),
                device_id: win1.clone(),
                native_id: "WIN1-L".into(),
                x: 0.,
                y: 0.,
                width: 1920.,
                height: 1080.,
            },
            SharedScreen {
                id: canonical_screen_id(&win1, 2),
                device_id: win1.clone(),
                native_id: "WIN1-R".into(),
                x: 1920.,
                y: 0.,
                width: 1920.,
                height: 1080.,
            },
            SharedScreen {
                id: canonical_screen_id(&mac, 10),
                device_id: mac.clone(),
                native_id: "MAC-1".into(),
                x: 1200.,
                y: -956.,
                width: 1470.,
                height: 956.,
            },
            SharedScreen {
                id: canonical_screen_id(&win2, 20),
                device_id: win2.clone(),
                native_id: "WIN2-1".into(),
                x: 2670.,
                y: -1080.,
                width: 1920.,
                height: 1080.,
            },
        ];

        let runtime = book
            .apply_user_layout(&cycle_screens, &win1, &local_displays, &remotes)
            .unwrap();
        assert_eq!(book.revision(), 2);

        let mut routed = RoutedInput::new(runtime).unwrap();
        {
            let mut q = routed.input.lock().unwrap();
            q.seed_physical_held([], []).unwrap();
            q.begin_session();
        }
        routed.sync();
        assert!(routed.enable(routed.generation));

        // 1. Move up from Win1-L top edge (x=1500, y=0) -> crosses into Mac!
        routed.movement(Point { x: 1500., y: 0. }, 0., 0., 1).unwrap();
        routed.movement(Point { x: 1500., y: 0. }, 0., -50., 2).unwrap();
        assert!(routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id().as_deref(), Some(mac.as_str()));

        // 2. From Mac, move right across x=2670 directly into Win2 (1-hop direct switch!)
        let epoch_on_mac = routed.input.lock().unwrap().control_epoch();
        routed.movement(Point { x: 1500., y: 0. }, 1300., 0., 3).unwrap();
        assert!(routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id().as_deref(), Some(win2.as_str()));
        // Control epoch bumped so MeshRouter knows to Pause Mac and Arm Win2!
        assert_ne!(routed.input.lock().unwrap().control_epoch(), epoch_on_mac);

        // 3. From Win2 (x=2800, y=-50), move down past y=0 back onto Win1-R (completing the cycle!)
        let warp = routed.movement(Point { x: 1500., y: 0. }, 0., 100., 4).unwrap();
        assert!(warp.is_some());
        assert!(!routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id(), None);
        assert_eq!(
            routed.focus_identity(),
            (Some(win1.clone()), Some(canonical_screen_id(&win1, 2)))
        );
    }

    #[test]
    fn three_node_encrypted_mesh_handshake_and_layout_gossip_over_localhost() {
        let id_a = "a".repeat(64);
        let id_b = "b".repeat(64);
        let id_c = "c".repeat(64);
        let pass = Some("mesh-secret-123");

        let disp_a = vec![disp("A1", 1, 0., 0., 1920., 1080.)];
        let disp_b = vec![disp("B1", 2, 0., 0., 1470., 956.)];
        let disp_c = vec![disp("C1", 3, 0., 0., 2560., 1440.)];

        let listener_a = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_a = listener_a.local_addr().unwrap();

        // Spawn Node A accepting BOTH Node B and Node C concurrently!
        let a_id = id_a.clone();
        let a_disp = disp_a.clone();
        let server = thread::spawn(move || {
            let mut peers = Vec::new();
            for _ in 0..2 {
                let (stream, addr) = listener_a.accept().unwrap();
                let p = establish_mesh_peer(
                    stream,
                    addr,
                    false,
                    &a_id,
                    "Node-A",
                    a_disp.clone(),
                    pass,
                    1,
                    vec![],
                    Some(24801),
                )
                .unwrap();
                peers.push(p);
            }
            peers
        });

        let sb = TcpStream::connect(addr_a).unwrap();
        let mut peer_b = establish_mesh_peer(
            sb,
            addr_a,
            true,
            &id_b,
            "Node-B",
            disp_b.clone(),
            pass,
            1,
            vec![],
            Some(24801),
        )
        .unwrap();

        let sc = TcpStream::connect(addr_a).unwrap();
        let mut peer_c = establish_mesh_peer(
            sc,
            addr_a,
            true,
            &id_c,
            "Node-C",
            disp_c.clone(),
            pass,
            1,
            vec![],
            Some(24801),
        )
        .unwrap();

        let mut a_peers = server.join().unwrap();
        assert_eq!(a_peers.len(), 2);
        assert_eq!(peer_b.remote_device_id, id_a);
        assert_eq!(peer_b.aux_port, Some(24801));
        assert_eq!(peer_c.remote_device_id, id_a);
        assert_eq!(a_peers[0].aux_port, Some(24801));

        // Node B pushes a LayoutSync revision=5 to Node A; Node A gossips to Node C!
        let updated_screens = vec![
            SharedScreen {
                id: canonical_screen_id(&id_a, 1),
                device_id: id_a.clone(),
                native_id: "A1".into(),
                x: 0.,
                y: 0.,
                width: 1920.,
                height: 1080.,
            },
            SharedScreen {
                id: canonical_screen_id(&id_b, 2),
                device_id: id_b.clone(),
                native_id: "B1".into(),
                x: 1920.,
                y: 0.,
                width: 1470.,
                height: 956.,
            },
            SharedScreen {
                id: canonical_screen_id(&id_c, 3),
                device_id: id_c.clone(),
                native_id: "C1".into(),
                x: -2560.,
                y: 0.,
                width: 2560.,
                height: 1440.,
            },
        ];
        peer_b
            .conn
            .queue_control(&MeshControl::LayoutSync {
                revision: 5,
                screens: updated_screens.clone(),
                layout_scale_mode: None,
            })
            .unwrap();
        peer_b.conn.flush().unwrap();

        // A receives from B and relays LayoutSync to C
        let mut got_on_a = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !got_on_a && Instant::now() < deadline {
            for p in &mut a_peers {
                for pkt in p.conn.pump().unwrap() {
                    if let MeshPacket::Control(MeshControl::LayoutSync {
                        revision,
                        screens,
                        ..
                    }) = pkt
                    {
                        assert_eq!(revision, 5);
                        assert_eq!(screens.len(), 3);
                        got_on_a = true;
                    }
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(got_on_a);

        // Forward to C
        for p in &mut a_peers {
            if p.remote_device_id == id_c {
                p.conn
                    .queue_control(&MeshControl::LayoutSync {
                        revision: 5,
                        screens: updated_screens.clone(),
                        layout_scale_mode: None,
                    })
                    .unwrap();
                p.conn.flush().unwrap();
            }
        }
        let mut got_on_c = false;
        let deadline = Instant::now() + Duration::from_secs(2);
        while !got_on_c && Instant::now() < deadline {
            for pkt in peer_c.conn.pump().unwrap() {
                if let MeshPacket::Control(MeshControl::LayoutSync {
                    revision,
                    screens,
                    ..
                }) = pkt
                {
                    assert_eq!(revision, 5);
                    assert_eq!(screens.len(), 3);
                    got_on_c = true;
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert!(got_on_c);

        // Verify wrong passphrase is classified as auth mismatch
        let listener_bad = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_bad = listener_bad.local_addr().unwrap();
        let a_id2 = id_a.clone();
        let a_disp2 = disp_a.clone();
        let srv2 = thread::spawn(move || {
            let (s, a) = listener_bad.accept().unwrap();
            establish_mesh_peer(s, a, false, &a_id2, "Node-A", a_disp2, Some("right-pass"), 1, vec![], None)
        });
        let s_bad = TcpStream::connect(addr_bad).unwrap();
        let err_client = establish_mesh_peer(
            s_bad,
            addr_bad,
            true,
            &id_b,
            "Node-B",
            disp_b,
            Some("wrong-pass"),
            1,
            vec![],
            None,
        )
        .err();
        let err_server = srv2.join().unwrap().err();
        assert!(
            err_client.as_ref().is_some_and(is_passphrase_mismatch_error)
                || err_server.as_ref().is_some_and(is_passphrase_mismatch_error)
        );
    }

    #[test]
    fn ordered_screens_and_quick_jump_to_screen_cover_local_and_remote_displays() {
        let win1 = "1".repeat(64);
        let mac = "2".repeat(64);
        let win2 = "3".repeat(64);

        let local_displays = vec![
            disp("DISPLAY6", 1, 0., 0., 1440., 2560.),
            disp("DISPLAY5", 2, 1440., 120., 2560., 1440.), // slight 120px vertical offset, same row!
        ];
        let mut remotes = BTreeMap::new();
        remotes.insert(mac.clone(), vec![disp("MAC-1", 10, 0., 0., 1470., 956.)]);
        remotes.insert(win2.clone(), vec![disp("WIN2-1", 20, 0., 0., 1920., 1080.)]);

        let s1 = SharedScreen {
            id: canonical_screen_id(&win1, 1),
            device_id: win1.clone(),
            native_id: "DISPLAY6".into(),
            x: 0.,
            y: 0.,
            width: 1440.,
            height: 2560.,
        };
        let s2 = SharedScreen {
            id: canonical_screen_id(&win1, 2),
            device_id: win1.clone(),
            native_id: "DISPLAY5".into(),
            x: 1440.,
            y: 120.,
            width: 2560.,
            height: 1440.,
        };
        let s3 = SharedScreen {
            id: canonical_screen_id(&mac, 10),
            device_id: mac.clone(),
            native_id: "MAC-1".into(),
            x: 1500.,
            y: 1560.,
            width: 1470.,
            height: 956.,
        };
        let s4 = SharedScreen {
            id: canonical_screen_id(&win2, 20),
            device_id: win2.clone(),
            native_id: "WIN2-1".into(),
            x: 1500.,
            y: 2516.,
            width: 1920.,
            height: 1080.,
        };

        // Regardless of input permutation, global numbering is identical (#1=DISPLAY6, #2=DISPLAY5, #3=Mac, #4=Win2)
        let ordered_a = ordered_screens(&[s4.clone(), s2.clone(), s3.clone(), s1.clone()]);
        let ordered_b = ordered_screens(&[s1.clone(), s2.clone(), s3.clone(), s4.clone()]);
        let ids_a: Vec<&str> = ordered_a.iter().map(|s| s.id.as_str()).collect();
        let ids_b: Vec<&str> = ordered_b.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids_a, ids_b);
        assert_eq!(
            ids_a,
            vec![s1.id.as_str(), s2.id.as_str(), s3.id.as_str(), s4.id.as_str()]
        );

        let mut book = MeshLayoutBook::load(Path::new("nonexistent-qj-test.json"));
        let runtime = book
            .apply_user_layout(&ordered_a, &win1, &local_displays, &remotes)
            .unwrap();
        let mut routed = RoutedInput::new(runtime).unwrap();
        {
            let mut q = routed.input.lock().unwrap();
            q.seed_physical_held([], []).unwrap();
            q.begin_session();
        }
        routed.sync();
        assert!(routed.enable(routed.generation));

        // Jump local #1 -> local #2 (returns warp point centered on DISPLAY5, stays local)
        let warp_local2 = routed.quick_jump_to_screen(&s2.id, 10).unwrap().unwrap();
        assert!(!routed.remote_gate.load(Ordering::Acquire));
        assert!((warp_local2.x - (1440. + 1280.)).abs() < 1.0);
        assert!((warp_local2.y - (120. + 720.)).abs() < 1.0);

        // Jump local #2 -> remote #3 (Mac)
        assert!(routed.quick_jump_to_screen(&s3.id, 20).unwrap().is_none());
        assert!(routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id().as_deref(), Some(mac.as_str()));
        assert_eq!(routed.focus_identity(), (Some(mac.clone()), Some(s3.id.clone())));

        // Jump remote #3 (Mac) -> remote #4 (Win2)
        assert!(routed.quick_jump_to_screen(&s4.id, 30).unwrap().is_none());
        assert!(routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id().as_deref(), Some(win2.as_str()));
        assert_eq!(routed.focus_identity(), (Some(win2.clone()), Some(s4.id.clone())));

        // Jump remote #4 (Win2) -> local #1 (DISPLAY6)
        let warp_local1 = routed.quick_jump_to_screen(&s1.id, 40).unwrap().unwrap();
        assert!(!routed.remote_gate.load(Ordering::Acquire));
        assert_eq!(routed.active_remote_device_id(), None);
        assert!((warp_local1.x - 720.).abs() < 1.0);
        assert!((warp_local1.y - 1280.).abs() < 1.0);
    }

    #[test]
    fn display_rotation_resnaps_gap_and_keeps_screens_edge_connected() {
        let win1 = "a".repeat(64);
        let win2 = "b".repeat(64);
        let mut book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::Native,
            active_screens: Vec::new(),
        };

        // Initially two landscape 1920x1080 monitors side by side: [0..1920][1920..3840]
        let local_land = vec![disp("WIN1-1", 1, 0., 0., 1920., 1080.)];
        let mut remotes = BTreeMap::new();
        remotes.insert(win2.clone(), vec![disp("WIN2-1", 2, 0., 0., 1920., 1080.)]);
        book.rebuild(&win1, &local_land, &remotes).unwrap();
        assert_eq!(book.active_screens()[0].x, 0.0);
        assert_eq!(book.active_screens()[1].x, 1920.0);

        // Now Win1 rotates to portrait 1080x1920! Saved Win2 at x=1920 would leave an 840px dead gap.
        let local_port = vec![disp("WIN1-1", 1, 0., 0., 1080., 1920.)];
        let rt = book.rebuild(&win1, &local_port, &remotes).unwrap();
        assert_eq!(book.active_screens()[0].width, 1080.0);
        assert_eq!(book.active_screens()[0].height, 1920.0);
        // Must auto-resnap Win2 right against x=1080 so edge crossing works immediately!
        assert_eq!(book.active_screens()[1].x, 1080.0);
        assert!(all_screens_connected(book.active_screens()));
        assert!(rt.validate().is_ok());

        // Also test DisplayUpdate serialization roundtrip
        let ctrl = MeshControl::DisplaysUpdate {
            displays: local_port.clone(),
            display_scales: vec![2.0],
            display_physical_mm: vec![Some((336.0, 597.0))],
        };
        let encoded = encode_control_plaintext(&ctrl).unwrap();
        match decode_packet(&encoded).unwrap() {
            MeshPacket::Control(MeshControl::DisplaysUpdate {
                displays,
                display_scales,
                display_physical_mm,
            }) => {
                assert_eq!(displays, local_port);
                assert_eq!(display_scales, vec![2.0]);
                assert_eq!(display_physical_mm, vec![Some((336.0, 597.0))]);
            }
            other => panic!("expected DisplaysUpdate, got {other:?}"),
        }
    }

    #[test]
    fn three_device_chain_preserves_saved_layout_across_middle_peer_disconnect_and_reconnect() {
        let win1 = "a".repeat(64);
        let mac = "b".repeat(64);
        let win2 = "c".repeat(64);

        let d_win1 = vec![disp("WIN1-1", 1, 0., 0., 3840., 2160.)];
        let d_mac = vec![disp("MAC-1", 2, 0., 0., 1470., 956.)];
        let d_win2 = vec![disp("WIN2-1", 3, 0., 0., 1920., 1080.)];

        let mut all_remotes = BTreeMap::new();
        all_remotes.insert(mac.clone(), d_mac.clone());
        all_remotes.insert(win2.clone(), d_win2.clone());

        let mut book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::Native,
            active_screens: Vec::new(),
        };
        // Vertical 3-device chain: Win1 (y=0..2160) -> Mac (y=2160..3116) -> Win2 (y=3116..4196)
        let chain = vec![
            SharedScreen {
                id: canonical_screen_id(&win1, 1),
                device_id: win1.clone(),
                native_id: "WIN1-1".into(),
                x: 0.,
                y: 0.,
                width: 3840.,
                height: 2160.,
            },
            SharedScreen {
                id: canonical_screen_id(&mac, 2),
                device_id: mac.clone(),
                native_id: "MAC-1".into(),
                x: 1000.,
                y: 2160.,
                width: 1470.,
                height: 956.,
            },
            SharedScreen {
                id: canonical_screen_id(&win2, 3),
                device_id: win2.clone(),
                native_id: "WIN2-1".into(),
                x: 800.,
                y: 3116.,
                width: 1920.,
                height: 1080.,
            },
        ];
        book.apply_user_layout(&chain, &win1, &d_win1, &all_remotes)
            .unwrap();

        // Middle bridge device (Mac) temporarily drops -> Win1 + Win2 temporarily snap edge-to-edge
        let mut without_mac = BTreeMap::new();
        without_mac.insert(win2.clone(), d_win2.clone());
        book.rebuild(&win1, &d_win1, &without_mac).unwrap();
        assert!(all_screens_connected(book.active_screens()));

        // Mac reconnects -> exact 3-device vertical chain MUST restore automatically!
        book.rebuild(&win1, &d_win1, &all_remotes).unwrap();
        let by_native: HashMap<&str, (f64, f64)> = book
            .active_screens()
            .iter()
            .map(|s| (s.native_id.as_str(), (s.x, s.y)))
            .collect();
        assert_eq!(by_native["WIN1-1"], (0., 0.));
        assert_eq!(by_native["MAC-1"], (1000., 2160.));
        assert_eq!(by_native["WIN2-1"], (800., 3116.));
    }

    #[test]
    fn windows_200_percent_dpi_scales_layout_to_logical_while_preserving_physical_binding() {
        let win = "a".repeat(64);
        let mac = "b".repeat(64);
        let d_win = vec![disp("WIN-1", 1, 0., 0., 3300., 2200.)];
        let s_win = vec![2.0];
        let d_mac = vec![disp("MAC-1", 2, 0., 0., 1920., 1080.)];
        let mut remotes = BTreeMap::new();
        remotes.insert(mac.clone(), d_mac);
        let mut remote_scales = BTreeMap::new();
        remote_scales.insert(mac.clone(), vec![1.0]);

        let mut book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::Native,
            active_screens: Vec::new(),
        };
        let rt = book
            .rebuild_with_scales(&win, &d_win, &s_win, &remotes, &remote_scales)
            .unwrap();

        let win_scr = book
            .active_screens()
            .iter()
            .find(|s| s.device_id == win)
            .unwrap();
        let mac_scr = book
            .active_screens()
            .iter()
            .find(|s| s.device_id == mac)
            .unwrap();
        assert_eq!((win_scr.x, win_scr.y, win_scr.width, win_scr.height), (0., 0., 1650., 1100.));
        assert_eq!((mac_scr.x, mac_scr.y, mac_scr.width, mac_scr.height), (1650., 0., 1920., 1080.));

        // Physical NativeRect remains untouched (3300x2200) and maps logical center -> physical center.
        let win_binding = rt.bindings.iter().find(|b| b.screen_id == win_scr.id).unwrap();
        assert_eq!(win_binding.native.width, 3300.);
        assert_eq!(win_binding.native.height, 2200.);
        let native_center = rt
            .native_point(&crate::screen_runtime::Focus {
                screen_id: win_scr.id.clone(),
                point: Point { x: 825., y: 550. },
            })
            .unwrap();
        assert_eq!(native_center, Point { x: 1650., y: 1100. });
    }

    #[test]
    fn mixed_dpi_windows_dual_monitors_touch_without_gap_or_overlap() {
        let displays = vec![
            disp("WIN-LAPTOP", 1, 0., 0., 3300., 2200.),
            disp("WIN-EXT", 2, 3300., 0., 1920., 1080.),
        ];
        let scales = vec![2.0, 1.0];
        let rects = compute_logical_device_rects(&displays, &scales);
        assert_eq!(rects[0], (0., 0., 1650., 1100.));
        assert_eq!(rects[1], (1650., 0., 1920., 1080.));
    }

    #[test]
    fn physical_size_mode_uses_real_millimeters_and_preserves_partial_bottom_edge_crossing() {
        let win = "a".repeat(64);
        let mac = "b".repeat(64);
        // 27" 4K monitor (596x335 mm) + 13.6" MacBook Air (294x191 mm) centered underneath
        let d_win = vec![disp("WIN-27", 1, 0., 0., 3840., 2160.)];
        let s_win = vec![2.0];
        let mm_win = vec![Some((596.0, 335.0))];
        let d_mac = vec![disp("MAC-13", 2, 0., 0., 1470., 956.)];
        let mut remotes = BTreeMap::new();
        remotes.insert(mac.clone(), d_mac);
        let mut remote_scales = BTreeMap::new();
        remote_scales.insert(mac.clone(), vec![1.0]);
        let mut remote_mm = BTreeMap::new();
        remote_mm.insert(mac.clone(), vec![Some((294.0, 191.0))]);

        let mut book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::PhysicalSize,
            active_screens: Vec::new(),
        };
        let centered_mac = vec![
            SharedScreen {
                id: canonical_screen_id(&win, 1),
                device_id: win.clone(),
                native_id: "WIN-27".into(),
                x: 0.,
                y: 0.,
                width: 596.,
                height: 335.,
            },
            SharedScreen {
                id: canonical_screen_id(&mac, 2),
                device_id: mac.clone(),
                native_id: "MAC-13".into(),
                x: 151.,
                y: 335.,
                width: 294.,
                height: 191.,
            },
        ];
        let rt = book
            .apply_user_layout_with_metrics(
                &centered_mac,
                &win,
                &d_win,
                &s_win,
                &mm_win,
                &remotes,
                &remote_scales,
                &remote_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();

        // Far-left bottom edge of 27" monitor (x=200px -> ~31mm < 151mm) MUST NOT cross!
        assert!(
            rt.local_exit(Point { x: 200., y: 2159. }, 0., 10.)
                .unwrap()
                .is_none()
        );
        // Center bottom edge of 27" monitor (x=1920px -> 298mm inside 151..445mm) MUST cross into Mac!
        let crossed = rt
            .local_exit(Point { x: 1920., y: 2159. }, 0., 10.)
            .unwrap()
            .expect("centered span must cross into MacBook below");
        assert_eq!(crossed.screen_id, canonical_screen_id(&mac, 2));

        // Motion scale keeps MacBook cursor speed invariant (294 / 1470 = 0.2)
        let motion = compute_screen_motion_scales(
            &rt,
            LayoutScaleMode::PhysicalSize,
            &win,
            &d_win,
            &s_win,
            &remotes,
            &remote_scales,
        );
        let (mx, my) = motion[&canonical_screen_id(&mac, 2)];
        assert!((mx - 294.0 / 1470.0).abs() < 1e-6);
        assert!((my - 191.0 / 956.0).abs() < 1e-6);
    }

    #[test]
    fn cold_start_initial_layout_is_identical_on_both_peers() {
        let mac_id = "1c0e9879".repeat(8);
        let win_id = "506a6c2e".repeat(8);
        let d_win = vec![
            disp("DISPLAY6", 1, -1440., -154., 1440., 2560.),
            disp("DISPLAY5", 2, 0., 0., 3840., 2160.),
        ];
        let s_win = vec![1.25, 2.0];
        let mm_win = vec![Some((336.0, 597.0)), Some((596.0, 335.0))];
        let d_mac = vec![disp("1", 1, 0., 0., 1470., 956.)];
        let s_mac = vec![1.0];
        let mm_mac = vec![Some((294.0, 191.0))];

        let mut win_book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::PhysicalSize,
            active_screens: Vec::new(),
        };
        let mut mac_book = MeshLayoutBook {
            revision: 1,
            saved_positions: HashMap::new(),
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::PhysicalSize,
            active_screens: Vec::new(),
        };

        let mut win_rem = BTreeMap::new();
        win_rem.insert(mac_id.clone(), d_mac.clone());
        let mut win_rem_s = BTreeMap::new();
        win_rem_s.insert(mac_id.clone(), s_mac.clone());
        let mut win_rem_mm = BTreeMap::new();
        win_rem_mm.insert(mac_id.clone(), mm_mac.clone());

        let mut mac_rem = BTreeMap::new();
        mac_rem.insert(win_id.clone(), d_win.clone());
        let mut mac_rem_s = BTreeMap::new();
        mac_rem_s.insert(win_id.clone(), s_win.clone());
        let mut mac_rem_mm = BTreeMap::new();
        mac_rem_mm.insert(win_id.clone(), mm_win.clone());

        win_book
            .rebuild_with_metrics(
                &win_id,
                &d_win,
                &s_win,
                &mm_win,
                &win_rem,
                &win_rem_s,
                &win_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        mac_book
            .rebuild_with_metrics(
                &mac_id,
                &d_mac,
                &s_mac,
                &mm_mac,
                &mac_rem,
                &mac_rem_s,
                &mac_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();

        assert_eq!(win_book.active_screens(), mac_book.active_screens());
    }

    #[test]
    fn equal_revision_divergent_layouts_converge_to_canonical_leader() {
        let mac_id = "1c0e9879".repeat(8); // canonical leader (< win_id)
        let win_id = "506a6c2e".repeat(8);
        let d_win = vec![disp("DISPLAY5", 1, 0., 0., 3840., 2160.)];
        let s_win = vec![2.0];
        let mm_win = vec![Some((596.0, 335.0))];
        let d_mac = vec![disp("1", 1, 0., 0., 1470., 956.)];
        let s_mac = vec![1.0];
        let mm_mac = vec![Some((294.0, 191.0))];

        let mut win_rem = BTreeMap::new();
        win_rem.insert(mac_id.clone(), d_mac.clone());
        let mut win_rem_s = BTreeMap::new();
        win_rem_s.insert(mac_id.clone(), s_mac.clone());
        let mut win_rem_mm = BTreeMap::new();
        win_rem_mm.insert(mac_id.clone(), mm_mac.clone());

        let mut mac_rem = BTreeMap::new();
        mac_rem.insert(win_id.clone(), d_win.clone());
        let mut mac_rem_s = BTreeMap::new();
        mac_rem_s.insert(win_id.clone(), s_win.clone());
        let mut mac_rem_mm = BTreeMap::new();
        mac_rem_mm.insert(win_id.clone(), mm_win.clone());

        // Simulate two peers starting at identical revision 10 with divergent saved positions
        let mut mac_saved = HashMap::new();
        mac_saved.insert(pos_key(&win_id, "DISPLAY5"), (0.0, 0.0));
        mac_saved.insert(pos_key(&mac_id, "1"), (151.0, 335.0)); // Mac centered below
        let mut mac_book = MeshLayoutBook {
            revision: 10,
            saved_positions: mac_saved,
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::PhysicalSize,
            active_screens: Vec::new(),
        };

        let mut win_saved = HashMap::new();
        win_saved.insert(pos_key(&win_id, "DISPLAY5"), (0.0, 0.0));
        win_saved.insert(pos_key(&mac_id, "1"), (596.0, 0.0)); // Mac to the right (stale!)
        let mut win_book = MeshLayoutBook {
            revision: 10,
            saved_positions: win_saved,
            saved_positions_by_mode: HashMap::new(),
            active_mode: LayoutScaleMode::PhysicalSize,
            active_screens: Vec::new(),
        };

        mac_book
            .rebuild_with_metrics(
                &mac_id,
                &d_mac,
                &s_mac,
                &mm_mac,
                &mac_rem,
                &mac_rem_s,
                &mac_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        win_book
            .rebuild_with_metrics(
                &win_id,
                &d_win,
                &s_win,
                &mm_win,
                &win_rem,
                &win_rem_s,
                &win_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        assert_ne!(win_book.active_screens(), mac_book.active_screens());

        // Leader (Mac) ignores Follower (Win) at equal revision
        let mac_adopted = mac_book
            .merge_remote_layout_with_metrics(
                &win_id,
                win_book.revision(),
                win_book.active_screens(),
                &mac_id,
                &d_mac,
                &s_mac,
                &mm_mac,
                &mac_rem,
                &mac_rem_s,
                &mac_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        assert!(mac_adopted.is_none());

        // Follower (Win) adopts Leader (Mac) at equal revision and converges!
        let win_adopted = win_book
            .merge_remote_layout_with_metrics(
                &mac_id,
                mac_book.revision(),
                mac_book.active_screens(),
                &win_id,
                &d_win,
                &s_win,
                &mm_win,
                &win_rem,
                &win_rem_s,
                &win_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        assert!(win_adopted.is_some());
        assert_eq!(win_book.active_screens(), mac_book.active_screens());

        // Second sync is a no-op (zero broadcast storm)
        let win_second = win_book
            .merge_remote_layout_with_metrics(
                &mac_id,
                mac_book.revision(),
                mac_book.active_screens(),
                &win_id,
                &d_win,
                &s_win,
                &mm_win,
                &win_rem,
                &win_rem_s,
                &win_rem_mm,
                LayoutScaleMode::PhysicalSize,
            )
            .unwrap();
        assert!(win_second.is_none());
    }
}
