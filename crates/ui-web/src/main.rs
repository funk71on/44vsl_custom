#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod tray;

use std::sync::atomic::Ordering;

use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};
use shared_ipc::rt::qpc_now_ns;
use shared_ipc::{
    DEFAULT_BUFFER_SIZE, DEFAULT_SAMPLE_RATE, NUM_IN_CHANNELS, NUM_OUT_CHANNELS, SCOPE_LEN,
    SUPPORTED_BUFFER_SIZES, SUPPORTED_SAMPLE_RATES, SharedMemoryRegion,
};
use tiny_http::{Header, Method, Response, Server};

#[derive(RustEmbed)]
#[folder = "assets/"]
struct Assets;

const LOCAL_BIND_ADDR: &str = "127.0.0.1:4400";
const VSL_DB_NEG_INF: f64 = -144.0;
const UAC2_GAIN_SILENCE: i32 = i16::MIN as i32;
const VSL_GAIN_MIN_Q8: i32 = (i16::MIN + 1) as i32;

#[derive(Clone, Serialize, Deserialize, Default)]
struct UiNetworkConfig {
    /// Optional second bind address (e.g. NetBird IP "100.x.x.x:4400").
    /// Empty/None means localhost-only (`127.0.0.1:4400`).
    #[serde(default)]
    remote_bind: String,
    /// Optional PIN required in `X-VSL-Pin` header for remote requests.
    #[serde(default)]
    pin: String,
}

fn config_file_path() -> Option<std::path::PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        std::path::PathBuf::from(appdata)
            .join("AudioBox44VSL")
            .join("ui_config.json"),
    )
}

fn load_network_config() -> UiNetworkConfig {
    let Some(path) = config_file_path() else {
        return UiNetworkConfig::default();
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return UiNetworkConfig::default();
    };
    serde_json::from_str(&text).unwrap_or_default()
}

fn save_network_config(cfg: &UiNetworkConfig) -> Result<(), String> {
    let path = config_file_path().ok_or("APPDATA not set")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(path, json).map_err(|e| e.to_string())
}

/// Detects IPv4 addresses in the NetBird / CGNAT range (`100.64.0.0/10`).
fn detect_netbird_ips() -> Vec<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(out) = std::process::Command::new("ipconfig")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut ips = Vec::new();
    for line in text.lines() {
        if !line.contains("IPv4") {
            continue;
        }
        if let Some((_, rhs)) = line.rsplit_once(':') {
            let ip = rhs.trim();
            if let Ok(addr) = ip.parse::<std::net::Ipv4Addr>() {
                let oct = addr.octets();
                // 100.64.0.0/10 => oct[0] == 100 && (64..=127).contains(&oct[1])
                if oct[0] == 100 && (64..=127).contains(&oct[1]) {
                    ips.push(ip.to_string());
                }
            }
        }
    }
    ips
}

#[derive(Serialize)]
struct StateSnapshot {
    shm_attached: bool,
    daemon_ready: bool,
    stream_active: bool,
    sample_rate: u32,
    buffer_size: u32,
    sequence_number: u64,
    xrun_in_count: u64,
    xrun_out_count: u64,
    gain_in_q8: [i32; NUM_IN_CHANNELS],
    gain_out_q8: [i32; NUM_OUT_CHANNELS],
    gain_in_db: [f64; NUM_IN_CHANNELS],
    gain_out_db: [f64; NUM_OUT_CHANNELS],
    mute_in: [bool; NUM_IN_CHANNELS],
    mute_out: [bool; NUM_OUT_CHANNELS],
    main_gain_db: f64,
    phones_gain_db: f64,
    mixer_blend: i32,
    phantom_48v: bool,
    in_peak_db: [f32; NUM_IN_CHANNELS],
    in_peak_hold_db: [f32; NUM_IN_CHANNELS],
    in_rms_db: [f32; NUM_IN_CHANNELS],
    in_clip: [bool; NUM_IN_CHANNELS],
    out_peak_db: [f32; NUM_OUT_CHANNELS],
    out_peak_hold_db: [f32; NUM_OUT_CHANNELS],
    out_rms_db: [f32; NUM_OUT_CHANNELS],
    out_clip: [bool; NUM_OUT_CHANNELS],
    scope_channel: u32,
    scope_auto_trigger: bool,
    scope_trigger_level: f32,
    scope_samples: Vec<f32>,
    midi_in_count: u64,
    midi_out_count: u64,
    midi_in_active: bool,
    midi_out_active: bool,
    midi_in_last: String,
    midi_out_last: String,
    remote_bind: String,
    pin_enabled: bool,
    detected_netbird_ips: Vec<String>,
}

#[derive(Deserialize)]
struct GainUpdate {
    channel: usize,
    db: f64,
}

#[derive(Deserialize)]
struct MuteUpdate {
    channel: usize,
    muted: bool,
}

#[derive(Deserialize)]
struct ClearClip {
    is_input: Option<bool>,
    channel: Option<usize>,
}

#[derive(Deserialize)]
struct ControlRequest {
    gain_in_db: Option<GainUpdate>,
    gain_out_db: Option<GainUpdate>,
    mute_in: Option<MuteUpdate>,
    mute_out: Option<MuteUpdate>,
    main_gain_db: Option<f64>,
    phones_gain_db: Option<f64>,
    mixer_blend: Option<i32>,
    phantom_48v: Option<bool>,
    sample_rate: Option<u32>,
    buffer_size: Option<u32>,
    clear_clip: Option<ClearClip>,
    scope_channel: Option<u32>,
    scope_auto_trigger: Option<bool>,
    scope_trigger_level: Option<f32>,
}

#[inline]
fn decode_midi_msg(packed: u32) -> String {
    let b = packed.to_le_bytes();
    if b[3] == 0 {
        return "--".to_string();
    }
    let status = b[0];
    let d1 = b[1];
    let d2 = b[2];
    let kind = status & 0xF0;
    let ch = (status & 0x0F) + 1;
    match kind {
        0x90 if d2 > 0 => format!("NoteOn Ch{ch} #{d1} v{d2}"),
        0x80 | 0x90 => format!("NoteOff Ch{ch} #{d1}"),
        0xB0 => format!("CC Ch{ch} #{d1}={d2}"),
        0xC0 => format!("PC Ch{ch} #{d1}"),
        0xE0 => format!("Pitch Ch{ch}"),
        _ => format!("{status:02X} {d1:02X} {d2:02X}"),
    }
}

#[inline]
fn db_to_vsl_gain_q8(db: f64) -> i32 {
    if !db.is_finite() || db <= VSL_DB_NEG_INF {
        return UAC2_GAIN_SILENCE;
    }
    let scaled = (db * 256.0).round();
    scaled.clamp(VSL_GAIN_MIN_Q8 as f64, i16::MAX as f64) as i32
}

#[inline]
fn vsl_gain_q8_to_db(q8: i32) -> f64 {
    if q8 <= UAC2_GAIN_SILENCE {
        return VSL_DB_NEG_INF;
    }
    (q8 as f64) / 256.0
}

fn read_state(
    shm: Option<&SharedMemoryRegion>,
    net_cfg: &UiNetworkConfig,
    netbird_ips: &[String],
) -> StateSnapshot {
    let Some(shm) = shm else {
        return StateSnapshot {
            shm_attached: false,
            daemon_ready: false,
            stream_active: false,
            sample_rate: DEFAULT_SAMPLE_RATE,
            buffer_size: DEFAULT_BUFFER_SIZE,
            sequence_number: 0,
            xrun_in_count: 0,
            xrun_out_count: 0,
            gain_in_q8: [0; NUM_IN_CHANNELS],
            gain_out_q8: [0; NUM_OUT_CHANNELS],
            gain_in_db: [0.0; NUM_IN_CHANNELS],
            gain_out_db: [0.0; NUM_OUT_CHANNELS],
            mute_in: [false; NUM_IN_CHANNELS],
            mute_out: [false; NUM_OUT_CHANNELS],
            main_gain_db: 0.0,
            phones_gain_db: 0.0,
            mixer_blend: 0,
            phantom_48v: false,
            in_peak_db: [-144.0; NUM_IN_CHANNELS],
            in_peak_hold_db: [-144.0; NUM_IN_CHANNELS],
            in_rms_db: [-144.0; NUM_IN_CHANNELS],
            in_clip: [false; NUM_IN_CHANNELS],
            out_peak_db: [-144.0; NUM_OUT_CHANNELS],
            out_peak_hold_db: [-144.0; NUM_OUT_CHANNELS],
            out_rms_db: [-144.0; NUM_OUT_CHANNELS],
            out_clip: [false; NUM_OUT_CHANNELS],
            scope_channel: 0,
            scope_auto_trigger: true,
            scope_trigger_level: 0.0,
            scope_samples: vec![0.0; SCOPE_LEN],
            midi_in_count: 0,
            midi_out_count: 0,
            midi_in_active: false,
            midi_out_active: false,
            midi_in_last: "--".to_string(),
            midi_out_last: "--".to_string(),
            remote_bind: net_cfg.remote_bind.clone(),
            pin_enabled: !net_cfg.pin.is_empty(),
            detected_netbird_ips: netbird_ips.to_vec(),
        };
    };

    let h = &shm.region().header;
    let mut gain_in_q8 = [0i32; NUM_IN_CHANNELS];
    let mut gain_out_q8 = [0i32; NUM_OUT_CHANNELS];
    let mut gain_in_db = [0.0f64; NUM_IN_CHANNELS];
    let mut gain_out_db = [0.0f64; NUM_OUT_CHANNELS];
    let mut mute_in = [false; NUM_IN_CHANNELS];
    let mut mute_out = [false; NUM_OUT_CHANNELS];

    let mut in_peak_db = [-144.0f32; NUM_IN_CHANNELS];
    let mut in_peak_hold_db = [-144.0f32; NUM_IN_CHANNELS];
    let mut in_rms_db = [-144.0f32; NUM_IN_CHANNELS];
    let mut in_clip = [false; NUM_IN_CHANNELS];
    let mut out_peak_db = [-144.0f32; NUM_OUT_CHANNELS];
    let mut out_peak_hold_db = [-144.0f32; NUM_OUT_CHANNELS];
    let mut out_rms_db = [-144.0f32; NUM_OUT_CHANNELS];
    let mut out_clip = [false; NUM_OUT_CHANNELS];

    for ch in 0..NUM_IN_CHANNELS {
        let q8 = h.gain_in_q8[ch].load(Ordering::Acquire);
        gain_in_q8[ch] = q8;
        gain_in_db[ch] = vsl_gain_q8_to_db(q8);
        mute_in[ch] = h.mute_in[ch].load(Ordering::Acquire);
        in_peak_db[ch] = f32::from_bits(h.in_peak_db_bits[ch].load(Ordering::Relaxed));
        in_peak_hold_db[ch] = f32::from_bits(h.in_peak_hold_db_bits[ch].load(Ordering::Relaxed));
        in_rms_db[ch] = f32::from_bits(h.in_rms_db_bits[ch].load(Ordering::Relaxed));
        in_clip[ch] = h.in_clip_latched[ch].load(Ordering::Relaxed);
    }
    for ch in 0..NUM_OUT_CHANNELS {
        let q8 = h.gain_out_q8[ch].load(Ordering::Acquire);
        gain_out_q8[ch] = q8;
        gain_out_db[ch] = vsl_gain_q8_to_db(q8);
        mute_out[ch] = h.mute_out[ch].load(Ordering::Acquire);
        out_peak_db[ch] = f32::from_bits(h.out_peak_db_bits[ch].load(Ordering::Relaxed));
        out_peak_hold_db[ch] = f32::from_bits(h.out_peak_hold_db_bits[ch].load(Ordering::Relaxed));
        out_rms_db[ch] = f32::from_bits(h.out_rms_db_bits[ch].load(Ordering::Relaxed));
        out_clip[ch] = h.out_clip_latched[ch].load(Ordering::Relaxed);
    }

    let mut scope_samples = Vec::with_capacity(SCOPE_LEN);
    for s in &h.scope_samples_bits {
        let v = f32::from_bits(s.load(Ordering::Relaxed));
        scope_samples.push(if v.is_finite() { v } else { 0.0 });
    }

    let now_ns = qpc_now_ns();
    let midi_in_ts = h.midi_in_activity_ns.load(Ordering::Relaxed);
    let midi_out_ts = h.midi_out_activity_ns.load(Ordering::Relaxed);

    StateSnapshot {
        shm_attached: true,
        daemon_ready: h.daemon_ready.load(Ordering::Acquire),
        stream_active: h.stream_active.load(Ordering::Acquire),
        sample_rate: h.sample_rate.load(Ordering::Acquire),
        buffer_size: h.buffer_size.load(Ordering::Acquire),
        sequence_number: h.sequence_number.load(Ordering::Acquire),
        xrun_in_count: h.xrun_in_count.load(Ordering::Acquire),
        xrun_out_count: h.xrun_out_count.load(Ordering::Acquire),
        gain_in_q8,
        gain_out_q8,
        gain_in_db,
        gain_out_db,
        mute_in,
        mute_out,
        main_gain_db: vsl_gain_q8_to_db(h.main_gain_q8.load(Ordering::Acquire)),
        phones_gain_db: vsl_gain_q8_to_db(h.phones_gain_q8.load(Ordering::Acquire)),
        mixer_blend: h.mixer_blend.load(Ordering::Acquire),
        phantom_48v: h.phantom_48v.load(Ordering::Acquire),
        in_peak_db,
        in_peak_hold_db,
        in_rms_db,
        in_clip,
        out_peak_db,
        out_peak_hold_db,
        out_rms_db,
        out_clip,
        scope_channel: h.scope_channel.load(Ordering::Relaxed),
        scope_auto_trigger: h.scope_auto_trigger.load(Ordering::Relaxed),
        scope_trigger_level: f32::from_bits(h.scope_trigger_level_bits.load(Ordering::Relaxed)),
        scope_samples,
        midi_in_count: h.midi_in_count.load(Ordering::Relaxed),
        midi_out_count: h.midi_out_count.load(Ordering::Relaxed),
        midi_in_active: midi_in_ts > 0 && now_ns.saturating_sub(midi_in_ts) < 250_000_000,
        midi_out_active: midi_out_ts > 0 && now_ns.saturating_sub(midi_out_ts) < 250_000_000,
        midi_in_last: decode_midi_msg(h.midi_in_last_msg.load(Ordering::Relaxed)),
        midi_out_last: decode_midi_msg(h.midi_out_last_msg.load(Ordering::Relaxed)),
        remote_bind: net_cfg.remote_bind.clone(),
        pin_enabled: !net_cfg.pin.is_empty(),
        detected_netbird_ips: netbird_ips.to_vec(),
    }
}

fn apply_control(shm: &SharedMemoryRegion, req: ControlRequest) {
    let h = &shm.region().header;
    if let Some(g) = req.gain_in_db {
        if g.channel < NUM_IN_CHANNELS {
            h.gain_in_q8[g.channel].store(db_to_vsl_gain_q8(g.db), Ordering::Release);
        }
    }
    if let Some(g) = req.gain_out_db {
        if g.channel < NUM_OUT_CHANNELS {
            h.gain_out_q8[g.channel].store(db_to_vsl_gain_q8(g.db), Ordering::Release);
        }
    }
    if let Some(m) = req.mute_in {
        if m.channel < NUM_IN_CHANNELS {
            h.mute_in[m.channel].store(m.muted, Ordering::Release);
        }
    }
    if let Some(m) = req.mute_out {
        if m.channel < NUM_OUT_CHANNELS {
            h.mute_out[m.channel].store(m.muted, Ordering::Release);
        }
    }
    if let Some(db) = req.main_gain_db {
        h.main_gain_q8
            .store(db_to_vsl_gain_q8(db.clamp(-80.0, 0.0)), Ordering::Release);
    }
    if let Some(db) = req.phones_gain_db {
        h.phones_gain_q8
            .store(db_to_vsl_gain_q8(db.clamp(-80.0, 12.0)), Ordering::Release);
    }
    if let Some(blend) = req.mixer_blend {
        h.mixer_blend
            .store(blend.clamp(-100, 100), Ordering::Release);
    }
    if let Some(p48) = req.phantom_48v {
        h.phantom_48v.store(p48, Ordering::Release);
    }
    if let Some(sr) = req.sample_rate {
        if SUPPORTED_SAMPLE_RATES.contains(&sr) {
            h.sample_rate.store(sr, Ordering::Release);
        }
    }
    if let Some(bs) = req.buffer_size {
        if SUPPORTED_BUFFER_SIZES.contains(&bs) {
            h.buffer_size.store(bs, Ordering::Release);
        }
    }
    if let Some(cc) = req.clear_clip {
        match (cc.is_input, cc.channel) {
            (Some(true), Some(ch)) if ch < NUM_IN_CHANNELS => {
                h.in_clip_latched[ch].store(false, Ordering::Relaxed);
            }
            (Some(false), Some(ch)) if ch < NUM_OUT_CHANNELS => {
                h.out_clip_latched[ch].store(false, Ordering::Relaxed);
            }
            _ => {
                for ch in 0..NUM_IN_CHANNELS {
                    h.in_clip_latched[ch].store(false, Ordering::Relaxed);
                }
                for ch in 0..NUM_OUT_CHANNELS {
                    h.out_clip_latched[ch].store(false, Ordering::Relaxed);
                }
            }
        }
    }
    if let Some(sc) = req.scope_channel {
        if (sc as usize) <= NUM_IN_CHANNELS + NUM_OUT_CHANNELS {
            h.scope_channel.store(sc, Ordering::Relaxed);
        }
    }
    if let Some(auto_t) = req.scope_auto_trigger {
        h.scope_auto_trigger.store(auto_t, Ordering::Relaxed);
    }
    if let Some(lvl) = req.scope_trigger_level {
        if lvl.is_finite() {
            h.scope_trigger_level_bits
                .store(lvl.clamp(-1.0, 1.0).to_bits(), Ordering::Relaxed);
        }
    }
}

fn serve_asset(path: &str, content_type: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    match Assets::get(path) {
        Some(file) => {
            let mut resp = Response::from_data(file.data.into_owned());
            if let Ok(hdr) = Header::from_bytes("Content-Type", content_type) {
                resp.add_header(hdr);
            }
            resp
        }
        None => Response::from_string("Not Found").with_status_code(404),
    }
}

fn json_response<T: Serialize>(val: &T) -> Response<std::io::Cursor<Vec<u8>>> {
    let body = serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec());
    let mut resp = Response::from_data(body);
    if let Ok(hdr) = Header::from_bytes("Content-Type", "application/json") {
        resp.add_header(hdr);
    }
    resp
}

fn ensure_daemon_running() -> Option<std::process::Child> {
    if SharedMemoryRegion::open().is_ok() {
        return None;
    }
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let daemon_path = exe_dir.join("44vsl_daemon.exe");
    if !daemon_path.exists() {
        return None;
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new(daemon_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()
}

fn serve_http_loop(
    server: Server,
    net_cfg: std::sync::Arc<std::sync::Mutex<UiNetworkConfig>>,
    netbird_ips: Vec<String>,
    require_pin_check: bool,
) {
    let mut shm: Option<SharedMemoryRegion> = SharedMemoryRegion::create_or_open().ok();

    for mut request in server.incoming_requests() {
        if shm.is_none() {
            shm = SharedMemoryRegion::create_or_open().ok();
        }

        let url = request.url().to_string();
        let method = request.method().clone();

        // Check optional PIN on remote interface API calls
        if require_pin_check && url.starts_with("/api/") {
            let expected_pin = net_cfg.lock().map(|c| c.pin.clone()).unwrap_or_default();
            if !expected_pin.is_empty() {
                let supplied = request
                    .headers()
                    .iter()
                    .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("X-VSL-Pin"))
                    .map(|h| h.value.as_str())
                    .unwrap_or("");
                if supplied != expected_pin {
                    let _ = request.respond(
                        Response::from_string("{\"error\":\"invalid_pin\"}").with_status_code(401),
                    );
                    continue;
                }
            }
        }

        match (method, url.as_str()) {
            (Method::Get, "/") | (Method::Get, "/index.html") => {
                let _ = request.respond(serve_asset("index.html", "text/html; charset=utf-8"));
            }
            (Method::Get, "/style.css") => {
                let _ = request.respond(serve_asset("style.css", "text/css; charset=utf-8"));
            }
            (Method::Get, "/app.js") => {
                let _ = request.respond(serve_asset("app.js", "application/javascript; charset=utf-8"));
            }
            (Method::Get, "/api/state") => {
                let cfg = net_cfg.lock().map(|c| c.clone()).unwrap_or_default();
                let snap = read_state(shm.as_ref(), &cfg, &netbird_ips);
                let _ = request.respond(json_response(&snap));
            }
            (Method::Post, "/api/control") => {
                let mut buf = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 65_536), &mut buf);
                if let (Some(region), Ok(ctrl)) =
                    (shm.as_ref(), serde_json::from_str::<ControlRequest>(&buf))
                {
                    apply_control(region, ctrl);
                }
                let cfg = net_cfg.lock().map(|c| c.clone()).unwrap_or_default();
                let snap = read_state(shm.as_ref(), &cfg, &netbird_ips);
                let _ = request.respond(json_response(&snap));
            }
            (Method::Post, "/api/network_config") => {
                let mut buf = String::new();
                let _ = std::io::Read::read_to_string(&mut std::io::Read::take(request.as_reader(), 65_536), &mut buf);
                if let Ok(new_cfg) = serde_json::from_str::<UiNetworkConfig>(&buf) {
                    if save_network_config(&new_cfg).is_ok() {
                        if let Ok(mut guard) = net_cfg.lock() {
                            *guard = new_cfg;
                        }
                    }
                }
                let cfg = net_cfg.lock().map(|c| c.clone()).unwrap_or_default();
                let snap = read_state(shm.as_ref(), &cfg, &netbird_ips);
                let _ = request.respond(json_response(&snap));
            }
            _ => {
                let _ = request.respond(Response::from_string("Not Found").with_status_code(404));
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let no_open = args.iter().any(|a| a == "--no-open");
    let cli_bind = args
        .windows(2)
        .find(|w| w[0] == "--bind")
        .map(|w| w[1].clone());

    let mut cfg = load_network_config();
    if let Some(b) = cli_bind {
        cfg.remote_bind = b;
    }

    let netbird_ips = detect_netbird_ips();
    let net_cfg = std::sync::Arc::new(std::sync::Mutex::new(cfg.clone()));

    let mut daemon_child = ensure_daemon_running();
    let local_server = match Server::http(LOCAL_BIND_ADDR) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Failed to bind UI server on http://{LOCAL_BIND_ADDR}: {e}");
            std::process::exit(1);
        }
    };

    println!("44vsl_ui Control Panel listening on http://{LOCAL_BIND_ADDR}");
    if !no_open {
        tray::open_control_panel_url(&format!("http://{LOCAL_BIND_ADDR}"));
    }

    // Optional second listener for NetBird / Remote bind (never 0.0.0.0 unless explicitly configured)
    let remote_addr = cfg.remote_bind.trim().to_string();
    if !remote_addr.is_empty() && remote_addr != LOCAL_BIND_ADDR {
        if let Ok(remote_server) = Server::http(&remote_addr) {
            let cfg_clone = net_cfg.clone();
            let nb_clone = netbird_ips.clone();
            std::thread::Builder::new()
                .name("44vsl-http-remote".to_string())
                .spawn(move || serve_http_loop(remote_server, cfg_clone, nb_clone, true))
                .ok();
        }
    }

    let cfg_local = net_cfg.clone();
    let nb_local = netbird_ips.clone();
    std::thread::Builder::new()
        .name("44vsl-http-local".to_string())
        .spawn(move || serve_http_loop(local_server, cfg_local, nb_local, false))
        .expect("spawn http server thread");

    tray::run_tray_loop("http://127.0.0.1:4400");
    if let Some(mut child) = daemon_child.take() {
        let stream_busy = SharedMemoryRegion::open()
            .map(|s| s.region().header.stream_active.load(Ordering::Acquire))
            .unwrap_or(false);
        if !stream_busy {
            let _ = child.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_gain_q8_roundtrip() {
        assert_eq!(db_to_vsl_gain_q8(0.0), 0);
        assert_eq!(db_to_vsl_gain_q8(-144.0), UAC2_GAIN_SILENCE);
        assert_eq!(vsl_gain_q8_to_db(UAC2_GAIN_SILENCE), VSL_DB_NEG_INF);
        assert!((vsl_gain_q8_to_db(db_to_vsl_gain_q8(-12.5)) - (-12.5)).abs() < 1e-2);
    }
}
