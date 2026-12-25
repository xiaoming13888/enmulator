// set_proxy.rs — per-device proxy config via ADB
// Add to main.rs: mod set_proxy; use set_proxy::ProxyStore; .manage(ProxyStore::new());
// Add command: set_device_proxy

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct ProxyStore {
    pub proxies: Mutex<HashMap<String, ProxyConfig>>,
    path: PathBuf,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProxyConfig {
    pub host: String,
    pub port: u16,
    pub enabled: bool,
    /// "http" (HTTP/HTTPS proxy) or "socks5". Default http for
    /// configs saved before beta.131.
    #[serde(default = "default_proxy_kind")]
    pub kind: String,
    /// Optional proxy authentication. Android's global http_proxy
    /// setting cannot carry credentials, so an authenticated proxy
    /// is applied via the emulator `-http-proxy` launch argument
    /// instead (takes effect on phone start; changing it needs a
    /// restart). The password is a secret: stored only in the
    /// per-device proxy config file, never logged or shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

fn default_proxy_kind() -> String {
    "http".to_string()
}

impl ProxyConfig {
    pub fn is_socks5(&self) -> bool {
        self.kind == "socks5"
    }
    /// beta.154: internal direct (no upstream) mode. When a phone
    /// launched with `-http-proxy 127.0.0.1:<port>` has its proxy
    /// disabled while running, the forwarder stays up on the same
    /// port in direct mode so the phone goes online immediately
    /// instead of pointing at a dead port until restart.
    pub fn is_direct(&self) -> bool {
        self.kind == "direct"
    }
    pub fn direct() -> ProxyConfig {
        ProxyConfig { host: String::new(), port: 0, enabled: true,
            kind: "direct".into(), username: None, password: None }
    }
    pub fn has_auth(&self) -> bool {
        self.username.as_deref().map(|u| !u.is_empty()).unwrap_or(false)
    }
    /// Display form: host:port plus username, password always masked.
    pub fn display(&self) -> String {
        let kind = if self.is_direct() { return "直连（无代理）".to_string(); } else if self.is_socks5() { "SOCKS5" } else { "HTTP" };
        match &self.username {
            Some(u) if !u.is_empty() => format!("{} {}:{}（账号 {}，密码 ••••）", kind, self.host, self.port, u),
            _ => format!("{} {}:{}", kind, self.host, self.port),
        }
    }
    /// Copy safe to send to the UI / logs: password removed.
    pub fn sanitized(&self) -> ProxyConfig {
        ProxyConfig { password: None, ..self.clone() }
    }
}

/// RFC 3986 percent-encoding for proxy credentials in a URL:
/// everything except unreserved [A-Za-z0-9-._~] is encoded, so
/// `@ : / # %` etc. in usernames/passwords cannot break parsing.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// Direct upstream URL for the emulator `-http-proxy` argument.
/// Always None since beta.153: emulator/netsim does not send
/// Proxy-Authorization for `http://user:pass@host:port`, so an
/// authenticated HTTP upstream rejected every phone connection
/// (host test passed, phone had no internet). ALL enabled proxies
/// now go through the local forwarder; see launch_proxy_url().
/// Kept returning None so no caller can leak credentials into
/// launch args/logs by using this helper.
pub fn http_proxy_url(_cfg: &ProxyConfig) -> Option<String> {
    None
}

/// In-memory identity of a proxy config (kind/host/port/auth) used
/// only to detect config changes under a running forwarder.
/// Never logged or shown (it may contain credentials).
fn cfg_fingerprint(cfg: &ProxyConfig) -> String {
    format!("{}|{}|{}|{}|{}", cfg.kind, cfg.host.trim(), cfg.port,
        cfg.username.as_deref().unwrap_or(""), cfg.password.as_deref().unwrap_or(""))
}

impl ProxyStore {
    /// Load persisted proxies from `path` (if the file exists and parses).
    pub fn new(path: PathBuf) -> Self {
        let proxies = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self { proxies: Mutex::new(proxies), path }
    }

    pub fn set(&self, device_id: &str, config: ProxyConfig) {
        self.proxies.lock().unwrap().insert(device_id.to_string(), config);
        self.save();
    }

    pub fn get(&self, device_id: &str) -> Option<ProxyConfig> {
        self.proxies.lock().unwrap().get(device_id).cloned()
    }

    pub fn remove(&self, device_id: &str) {
        self.proxies.lock().unwrap().remove(device_id);
        self.save();
    }

    /// Persist the current map to disk (best-effort; failures are ignored).
    fn save(&self) {
        let data = self.proxies.lock().unwrap().clone();
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            if let Some(dir) = self.path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&self.path, json);
        }
    }
}

/// Validate a user-entered proxy host/port. Host is interpolated
/// into an adb shell command, so only hostname/IP characters pass.
pub fn validate_proxy(host: &str, port: u16) -> Result<(), String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("代理主机不能为空（模拟器里访问电脑本机代理请填 10.0.2.2）".into());
    }
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!(
            "代理主机「{}」含有非法字符，只填 IP 或域名（如 10.0.2.2），不要带 http:// 或端口",
            host
        ));
    }
    if port == 0 {
        return Err("代理端口不能为 0，请填 1–65535（如 8080）".into());
    }
    Ok(())
}

pub fn proxy_value(host: &str, port: u16) -> String {
    format!("{}:{}", host.trim(), port)
}

pub fn proxy_apply_command(host: &str, port: u16) -> String {
    format!("settings put global http_proxy {}", proxy_value(host, port))
}

pub const PROXY_CLEAR_COMMAND: &str = "settings put global http_proxy :0";
pub const PROXY_GET_COMMAND: &str = "settings get global http_proxy";

/// Normalize `settings get global http_proxy` output: "null", ":0"
/// and empty all mean no proxy.
pub fn parse_device_proxy(output: &str) -> Option<String> {
    let v = output.trim();
    if v.is_empty() || v == "null" || v == ":0" {
        None
    } else {
        Some(v.to_string())
    }
}

/// Read-back判定: the device must report exactly what we set
/// (or no proxy after clearing).
pub fn proxy_readback_ok(expected: Option<&str>, device_output: &str) -> bool {
    parse_device_proxy(device_output).as_deref() == expected
}


// ── SOCKS5 via a local HTTP->SOCKS5 forwarder ──
//
// The emulator has no SOCKS5 flag, and Android's global http_proxy
// supports neither SOCKS5 nor authentication. LaiyuPhone therefore
// runs a tiny local HTTP proxy (127.0.0.1, ephemeral port) per
// SOCKS5-configured phone and points the emulator's `-http-proxy`
// at it; the forwarder speaks SOCKS5 (with RFC 1929 username/
// password auth) to the upstream. No root, no bundled binary, works
// on Play Store images. Credentials are never logged.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

/// Per-device forwarder log file name (inside the device data dir).
/// beta.131 swallowed every forwarder error (`Err(_) => 502`), so a
/// dead/misconfigured SOCKS5 upstream was indistinguishable from a
/// phone problem. beta.132 logs start/stop and every connection's
/// classified outcome here (upstream host:port and target only —
/// credentials are never written).
pub const PROXY_LOG_NAME: &str = "proxy.log";

/// One classified proxy failure. `code` is stable for tests/UI,
/// `summary` is the Chinese sentence shown to the user.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyFailure {
    pub code: &'static str,
    pub summary: String,
}

impl ProxyFailure {
    fn new(code: &'static str, summary: String) -> Self {
        Self { code, summary }
    }
}

impl std::fmt::Display for ProxyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.summary)
    }
}

/// SOCKS5 REP code -> Chinese meaning (RFC 1928 §6).
pub fn rep_meaning(rep: u8) -> &'static str {
    match rep {
        1 => "代理内部错误",
        2 => "代理规则不允许连接该目标",
        3 => "网络不可达",
        4 => "目标主机不可达",
        5 => "目标拒绝连接",
        6 => "TTL 过期",
        7 => "代理不支持 CONNECT 命令",
        8 => "代理不支持该地址类型",
        _ => "未知错误",
    }
}

#[derive(Default)]
pub struct ForwarderStats {
    /// Phone connections successfully established via upstream.
    pub success_count: u64,
    pub last_target: Option<String>,
    /// beta.154 diagnostics: every parsed phone request, failures,
    /// and the last upstream outcome (status/code, no credentials).
    pub attempted_count: u64,
    pub failed_count: u64,
    pub last_status: Option<String>,
    /// beta.155 diagnostics: tunnel bytes relayed each way
    /// (phone->target / target->phone), so a truncated TLS
    /// handshake is visible in proxy.log / the card log tail.
    pub bytes_up: u64,
    pub bytes_down: u64,
}

struct Forwarder {
    port: u16,
    shutdown: Arc<AtomicBool>,
    /// beta.154: false once the accept loop exits, so a dead
    /// forwarder is never reported as running.
    alive: Arc<AtomicBool>,
    /// Latest classified failure summary (Chinese), for the UI.
    last_error: Arc<Mutex<Option<String>>>,
    /// Upstream `host:port` this forwarder was started with.
    upstream: String,
    fingerprint: String,
    stats: Arc<Mutex<ForwarderStats>>,
}

fn forwarders() -> &'static Mutex<HashMap<String, Forwarder>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Forwarder>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Append one line to `<device dir>/proxy.log` (best-effort).
pub fn proxy_log(device_dir: Option<&std::path::Path>, line: &str) {
    if let Some(dir) = device_dir {
        let _ = std::fs::create_dir_all(dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(PROXY_LOG_NAME))
        {
            use std::io::Write as _;
            let _ = writeln!(f, "{}", line);
        }
    }
}

/// beta.154: which local forwarder port (if any) the running
/// emulator was launched with. Hot-applying a proxy change while
/// the phone runs depends on it: launched WITH `-http-proxy
/// 127.0.0.1:<port>` -> restart the forwarder on that port;
/// launched WITHOUT -> start a forwarder and point the guest
/// global http_proxy at 10.0.2.2:<port> (setting the guest global
/// on a launch-arg phone would double-proxy). Recorded in memory
/// and in proxy.log so it survives a LaiyuPhone restart.
fn launch_ports() -> &'static Mutex<HashMap<String, Option<u16>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Option<u16>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn note_launch_proxy(device_id: &str, port: Option<u16>, device_dir: Option<&std::path::Path>) {
    launch_ports().lock().unwrap().insert(device_id.to_string(), port);
    proxy_log(device_dir, &match port {
        Some(p) => format!("[启动代理端口] {}", p),
        None => "[启动代理端口] 无".to_string(),
    });
}

/// Outer None = unknown (phone launched before beta.154 and
/// LaiyuPhone restarted); Some(None) = launched without proxy;
/// Some(Some(port)) = launched pointing at that forwarder port.
pub fn launch_proxy_port(device_id: &str, device_dir: Option<&std::path::Path>) -> Option<Option<u16>> {
    if let Some(v) = launch_ports().lock().unwrap().get(device_id) {
        return Some(*v);
    }
    let dir = device_dir?;
    let log = std::fs::read_to_string(dir.join(PROXY_LOG_NAME)).ok()?;
    for line in log.lines().rev() {
        if let Some(rest) = line.split("[启动代理端口] ").nth(1) {
            let v = rest.trim();
            return Some(if v == "无" { None } else { v.parse().ok() });
        }
    }
    None
}

/// Last `n` proxy.log lines for the proxy card (beta.154: the
/// card shows the real log tail instead of only a path).
pub fn proxy_log_tail(device_dir: &std::path::Path, n: usize) -> Vec<String> {
    let Ok(log) = std::fs::read_to_string(device_dir.join(PROXY_LOG_NAME)) else {
        return Vec::new();
    };
    let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    lines.iter().skip(lines.len().saturating_sub(n))
        .map(|l| l.chars().take(300).collect()).collect()
}

/// The `-http-proxy` URL for a device launch: direct for HTTP
/// proxies, local forwarder URL for SOCKS5 (starting/replacing the
/// forwarder), None when disabled. `device_dir` receives proxy.log.
pub fn launch_proxy_url(
    device_id: &str,
    cfg: Option<&ProxyConfig>,
    device_dir: Option<&std::path::Path>,
) -> Option<String> {
    // beta.153: every enabled proxy (HTTP auth/no-auth + SOCKS5)
    // goes through the local forwarder; the emulator only ever
    // sees http://127.0.0.1:<port> (no credentials in launch args).
    let Some(cfg) = cfg.filter(|c| c.enabled) else {
        // beta.157: proxy off at launch = no -dns-server either
        // (unchanged direct DNS); stop a DNS forwarder we own so
        // it cannot keep answering with a stale upstream.
        stop_dns_forwarder(device_id);
        clear_guest_dns_state(device_id);
        note_launch_proxy(device_id, None, device_dir);
        note_launch_dns(device_id, false, device_dir);
        return None;
    };
    match ensure_forwarder(device_id, cfg, device_dir) {
        Ok(port) => {
            note_launch_proxy(device_id, Some(port), device_dir);
            // beta.157: ensure_forwarder also started/updated the
            // local DNS forwarder; record whether this launch can
            // pass -dns-server 127.0.0.1 (bind may have failed).
            note_launch_dns(device_id, launch_dns_server(device_id).is_some(), device_dir);
            Some(format!("http://127.0.0.1:{}", port))
        }
        Err(e) => {
            proxy_log(device_dir, &format!("[转发器启动失败] {}", e));
            eprintln!("proxy forwarder failed to start: {}", e);
            note_launch_proxy(device_id, None, device_dir);
            note_launch_dns(device_id, false, device_dir);
            None
        }
    }
}

pub fn ensure_forwarder(
    device_id: &str,
    cfg: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
) -> Result<u16, String> {
    ensure_forwarder_at(device_id, cfg, device_dir, 0)
}

/// Start the forwarder, optionally on a specific local port.
/// Recovery path (beta.132): LaiyuPhone restarted while a SOCKS5
/// phone kept running — the emulator's `-http-proxy` still points
/// at the old forwarder port, so rebinding that same port is the
/// only recovery that fixes the running phone without a restart.
pub fn ensure_forwarder_at(
    device_id: &str,
    cfg: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
    preferred_port: u16,
) -> Result<u16, String> {
    stop_forwarder(device_id);
    // Same-port recovery races the old accept thread releasing
    // the socket (it polls the shutdown flag every 100ms), so
    // retry the bind briefly instead of failing instantly.
    let listener = {
        let mut last_err = None;
        let mut bound = None;
        for attempt in 0..20 {
            match TcpListener::bind(("127.0.0.1", preferred_port)) {
                Ok(l) => {
                    bound = Some(l);
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if preferred_port == 0 || attempt == 19 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        bound.ok_or_else(|| {
            format!(
                "本地代理转发器监听失败：{}",
                last_err.map(|e| e.to_string()).unwrap_or_default()
            )
        })?
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("本地代理转发器设置失败：{}", e))?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(AtomicBool::new(true));
    let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let upstream = cfg.clone();
    let flag = shutdown.clone();
    let alive_thread = alive.clone();
    let log_dir: Option<PathBuf> = device_dir.map(|d| d.to_path_buf());
    let err_slot = last_error.clone();
    let stats: Arc<Mutex<ForwarderStats>> = Arc::new(Mutex::new(ForwarderStats::default()));
    let stats_thread = stats.clone();
    proxy_log(
        device_dir,
        &format!(
            "[转发器启动] 本地 127.0.0.1:{} → {} 上游 {}:{}（账号{}）",
            port,
            if cfg.is_direct() { "直连" } else if cfg.is_socks5() { "SOCKS5" } else { "HTTP" },
            cfg.host.trim(),
            cfg.port,
            if cfg.has_auth() { "已设置" } else { "无" }
        ),
    );
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    // beta.154: on Windows an accepted socket
                    // inherits the listener's nonblocking mode;
                    // the handler's first read then fails with
                    // WouldBlock and the phone connection is reset
                    // before any proxy request is read. Force
                    // blocking mode on every accepted socket.
                    let _ = stream.set_nonblocking(false);
                    let upstream = upstream.clone();
                    let log_dir = log_dir.clone();
                    let err_slot = err_slot.clone();
                    let stats = stats_thread.clone();
                    std::thread::spawn(move || {
                        handle_proxy_client(stream, &upstream, log_dir.as_deref(), &err_slot, &stats)
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) => {
                    proxy_log(log_dir.as_deref(),
                        &format!("[转发器停止] 接受连接失败：{}", e));
                    break;
                }
            }
        }
        alive_thread.store(false, Ordering::Relaxed);
    });
    forwarders().lock().unwrap().insert(
        device_id.to_string(),
        Forwarder {
            port,
            shutdown,
            alive,
            last_error,
            upstream: format!("{}:{}", cfg.host.trim(), cfg.port),
            fingerprint: cfg_fingerprint(cfg),
            stats,
        },
    );
    // beta.157: keep the local DNS forwarder (127.0.0.1:53) on
    // the same upstream as the connection forwarder — including
    // direct mode, so hot-disabling the proxy switches DNS to
    // direct instead of stranding a phone launched with
    // -dns-server 127.0.0.1. Non-fatal: a 53 bind failure is
    // logged + shown on the proxy card, the connection
    // forwarder still works.
    if dns_auto_enabled() {
        let _ = ensure_dns_forwarder(device_id, cfg, device_dir);
    }
    Ok(port)
}

pub fn stop_forwarder(device_id: &str) {
    if let Some(fwd) = forwarders().lock().unwrap().remove(device_id) {
        fwd.shutdown.store(true, Ordering::Relaxed);
    }
    // beta.157: DNS forwarder is a global singleton; only its
    // owner stopping releases 127.0.0.1:53. (ensure_forwarder_at
    // stops then immediately re-ensures it with the new cfg.)
    stop_dns_forwarder(device_id);
}

/// Forwarder state for the UI: (running, local port, latest Chinese
/// error summary, upstream host:port, successful phone connections,
/// last successful target).
pub fn forwarder_status(
    device_id: &str,
) -> (bool, Option<u16>, Option<String>, Option<String>, u64, Option<String>) {
    match forwarders().lock().unwrap().get(device_id) {
        Some(f) => {
            let st = f.stats.lock().unwrap();
            (
                f.alive.load(Ordering::Relaxed),
                Some(f.port),
                f.last_error.lock().unwrap().clone(),
                Some(f.upstream.clone()),
                st.success_count,
                st.last_target.clone(),
            )
        }
        None => (false, None, None, None, 0, None),
    }
}


/// beta.154 diagnostics for the proxy card: (attempted, failed,
/// last upstream status/code). No credentials.
pub fn forwarder_diag(device_id: &str) -> (u64, u64, Option<String>) {
    match forwarders().lock().unwrap().get(device_id) {
        Some(f) => {
            let st = f.stats.lock().unwrap();
            (st.attempted_count, st.failed_count, st.last_status.clone())
        }
        None => (0, 0, None),
    }
}

/// True when the running phone's forwarder is missing/dead or
/// still carries an older config (watchdog + hot-apply guard, so
/// the 5s status sync does not restart a healthy forwarder).
pub fn forwarder_needs_restart(device_id: &str, cfg: &ProxyConfig) -> bool {
    match forwarders().lock().unwrap().get(device_id) {
        Some(f) => !f.alive.load(Ordering::Relaxed) || f.fingerprint != cfg_fingerprint(cfg),
        None => true,
    }
}

/// beta.154 hot start: make sure a forwarder for `cfg` is running
/// for a phone that is already up, WITHOUT a phone restart.
/// Reuses a healthy matching forwarder; restarts on the launch
/// port when the emulator points at one; otherwise rebinds the
/// last logged port, falling back to a fresh ephemeral port.
/// Returns (port, mode) where mode is "already" | "launch_port" |
/// "last_port" | "new_port". The caller decides guest routing:
/// launch/last port = emulator launch arg already routes here
/// (clear guest global); new port = point guest global at
/// 10.0.2.2:<port>.
pub fn hot_start_forwarder(
    device_id: &str,
    cfg: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
) -> Result<(u16, &'static str), String> {
    if !forwarder_needs_restart(device_id, cfg) {
        let (_, port, _, _, _, _) = forwarder_status(device_id);
        if let Some(p) = port {
            // beta.157: connection forwarder healthy but the DNS
            // forwarder may have failed to bind earlier; retry it.
            if dns_auto_enabled() {
                let _ = ensure_dns_forwarder(device_id, cfg, device_dir);
            }
            return Ok((p, "already"));
        }
    }
    if let Some(Some(p)) = launch_proxy_port(device_id, device_dir) {
        return ensure_forwarder_at(device_id, cfg, device_dir, p).map(|p| (p, "launch_port"));
    }
    if launch_proxy_port(device_id, device_dir).is_none() {
        if let Some(p) = device_dir.and_then(last_forwarder_port) {
            if let Ok(p) = ensure_forwarder_at(device_id, cfg, device_dir, p) {
                return Ok((p, "last_port"));
            }
        }
    }
    ensure_forwarder(device_id, cfg, device_dir).map(|p| (p, "new_port"))
}

/// Last forwarder local port recorded in proxy.log, for same-port
/// recovery after a LaiyuPhone restart.
pub fn last_forwarder_port(device_dir: &std::path::Path) -> Option<u16> {
    let log = std::fs::read_to_string(device_dir.join(PROXY_LOG_NAME)).ok()?;
    log.lines().rev().find_map(|line| {
        let rest = line.split("本地 127.0.0.1:").nth(1)?;
        rest.split_whitespace().next()?.parse().ok()
    })
}

/// Detect + recover a dead forwarder for a running SOCKS5 phone.
/// Returns a Chinese warning when recovery was needed (whether it
/// succeeded or not), None when everything is already fine.
pub fn recover_forwarder_if_dead(
    device_id: &str,
    cfg: Option<&ProxyConfig>,
    device_dir: &std::path::Path,
) -> Option<String> {
    let Some(cfg) = cfg.filter(|c| c.enabled) else {
        // beta.154: proxy disabled while a launch-arg phone runs:
        // keep a direct-mode forwarder on the launch port so the
        // phone is online (direct) instead of pointing at a dead
        // port. Watchdog path for a forwarder that died.
        if let Some(Some(port)) = launch_proxy_port(device_id, Some(device_dir)) {
            let direct = ProxyConfig::direct();
            if forwarder_needs_restart(device_id, &direct) {
                if let Ok(p) = ensure_forwarder_at(device_id, &direct, Some(device_dir), port) {
                    return Some(format!(
                        "代理已关闭，本地转发器已在原端口 {} 以直连模式恢复，运行中的手机已恢复直连上网。", p));
                }
            }
        }
        return None;
    };
    let (running, _, _, _, _, _) = forwarder_status(device_id);
    let want_upstream = format!("{}:{}", cfg.host.trim(), cfg.port);
    let fingerprint_ok = forwarders().lock().unwrap().get(device_id)
        .map(|f| f.fingerprint == cfg_fingerprint(cfg)).unwrap_or(false);
    if running && fingerprint_ok {
        return None;
    }
    if running {
        // Config changed under a running phone: the emulator still
        // points at this forwarder; restarting it on the same port
        // with the new upstream fixes the running phone live.
        let (_, port, _, _, _, _) = forwarder_status(device_id);
        let port = port.unwrap_or(0);
        return Some(match ensure_forwarder_at(device_id, cfg, Some(device_dir), port) {
            Ok(p) => format!(
                "代理配置已变更，本地转发器已在原端口 {} 用新上游 {} 重启，运行中的手机无需重启即可生效。",
                p, want_upstream
            ),
            Err(e) => format!("代理配置已变更，但转发器重启失败（{}），请重启手机。", e),
        });
    }
    // Not running: LaiyuPhone was restarted (or forwarder died)
    // while the phone kept running with -http-proxy pointing at
    // the old port. Rebind that port if we can find it.
    match last_forwarder_port(device_dir) {
        Some(port) => Some(match ensure_forwarder_at(device_id, cfg, Some(device_dir), port) {
            Ok(p) => {
                proxy_log(
                    Some(device_dir),
                    &format!("[转发器恢复] 检测到运行中手机的转发器已不在，已在原端口 {} 恢复（上游 {}）", p, want_upstream),
                );
                format!(
                    "检测到这台运行中手机的代理转发器已停止（LaiyuPhone 重启过？），已在原端口 {} 自动恢复，手机代理应恢复正常。",
                    p
                )
            }
            Err(e) => {
                proxy_log(
                    Some(device_dir),
                    &format!("[转发器恢复失败] 原端口 {} 无法重新监听：{}", port, e),
                );
                format!(
                    "这台运行中手机的代理转发器已停止，且原端口 {} 无法恢复（{}）。请停止再启动这台手机，代理才会重新生效。",
                    port, e
                )
            }
        }),
        None => Some(match hot_start_forwarder(device_id, cfg, Some(device_dir)) {
            Ok((p, _)) => format!(
                "这台运行中手机的代理转发器没有运行，已自动启动（127.0.0.1:{}），无需重启手机。", p),
            Err(e) => format!(
                "这台运行中手机的代理转发器没有运行，自动启动失败（{}）。请停止再启动这台手机。", e),
        }),
    }
}

// ── Local DNS forwarder (beta.157, guest path beta.158) ──
//
// beta.158 evidence: beta.157 forwarder ran on 127.0.0.1:53
// with -dns-server 127.0.0.1 and the upstream self-test passed
// 8/8, yet the phone made ZERO DNS queries to it and Chrome
// reported DNS_PROBE_FINISHED_BAD_CONFIG. So the guest query
// never arrived: either the emulator NAT delivers it on a
// non-loopback interface, or the guest resolver never used
// the virtual DNS (Private DNS/DoT bypass, stale net.dns1).
// Multi-layer fix: bind 0.0.0.0:53 UDP+TCP; on boot (and on
// hot-apply/watchdog recovery) force guest Private DNS off
// and point the guest resolver at the host alias 10.0.2.2 via
// ndc setnetdns (netId discovery) + setprop fallback; keep
// -dns-server 127.0.0.1; self-test through the listener on
// start, counted separately from phone queries.
//
// Evidence 2026-12-25: proxy card showed only the 5 host
// self-test connections (api.ipify.org), phone Chrome reported
// DNS_PROBE_FINISHED_NO_INTERNET and NO phone connection ever
// reached the forwarder. The emulator's -http-proxy only
// carries TCP connections the guest already resolved; guest DNS
// bypasses it and goes to the host resolver directly (UDP,
// possibly blocked/polluted), so name resolution died before
// any CONNECT. Fix: LaiyuPhone runs a local DNS forwarder on
// 127.0.0.1:53 (UDP+TCP) and launches proxy-enabled phones
// with `-dns-server 127.0.0.1`, so the emulator's virtual DNS
// (10.0.2.3) forwards guest queries here. Each query is
// resolved via DNS-over-TCP to a public resolver THROUGH the
// configured upstream (SOCKS5 CONNECT / HTTP CONNECT / direct
// in direct mode), so DNS exits at the proxy like everything
// else and never touches the host resolver. Credentials are
// never logged; the card shows query count + last name only.
//
// The forwarder is a global singleton (127.0.0.1:53 can only be
// bound once): with several phones on different proxies the
// most recently started/hot-applied phone owns DNS, and the
// card of the others says so. Hot-disable switches the same
// listener to direct resolution; hot-enable on a phone launched
// without -dns-server cannot move its DNS path until restart
// (launch-arg limit, UI says so).

/// Public resolvers for DNS-over-TCP, tried in order.
pub const DNS_RESOLVERS: [(&str, u16); 2] = [("8.8.8.8", 53), ("1.1.1.1", 53)];
/// The `-dns-server` value passed to the emulator.
pub const DNS_SERVER_ARG: &str = "127.0.0.1";
/// beta.158: bind address of the DNS forwarder. 0.0.0.0, not
/// 127.0.0.1: guest NAT (10.0.2.2) traffic may arrive on a
/// non-loopback host interface and a loopback-only listener
/// never sees it (beta.157: 0 phone queries).
pub const DNS_BIND_ADDR: &str = "0.0.0.0";
/// beta.161: guest resolver target = the emulator VIRTUAL DNS
/// 10.0.2.3, never the host alias 10.0.2.2. Evidence
/// 2026-12-25 (beta.160): guest DNS forced to 10.0.2.2 got
/// ZERO queries to the host forwarder and Chrome reported
/// Offline/No internet — emulator NAT maps 10.0.2.2 to host
/// loopback for TCP but does not deliver guest UDP/53 to a
/// host listener. 10.0.2.3 is the one DNS address the
/// emulator itself intercepts and forwards to the
/// `-dns-server` value (127.0.0.1 = our forwarder); without
/// `-dns-server` it forwards to the host default resolver,
/// so advertising 10.0.2.3 can never be a dead DNS.
pub const GUEST_DNS_HOST: &str = "10.0.2.3";
/// Self-test query name: unique (cannot collide with a phone
/// query) and under .invalid, so the upstream answer is a
/// fast NXDOMAIN — any non-SERVFAIL response proves the
/// forwarder + upstream path end to end.
pub const DNS_SELFTEST_NAME: &str = "laiyu-dns-selftest.invalid";
const DNS_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Auto-start DNS with the connection forwarder. Off under
/// `cargo test` so parallel forwarder tests cannot fight over
/// the global 127.0.0.1:53 singleton; DNS tests opt in.
static DNS_AUTO: AtomicBool = AtomicBool::new(!cfg!(test));
static DNS_PORT_OVERRIDE: std::sync::atomic::AtomicU16 =
    std::sync::atomic::AtomicU16::new(0);

fn dns_auto_enabled() -> bool {
    DNS_AUTO.load(Ordering::Relaxed)
}

#[cfg(test)]
fn set_dns_auto_for_test(on: bool, port: u16) {
    DNS_PORT_OVERRIDE.store(port, Ordering::Relaxed);
    DNS_AUTO.store(on, Ordering::Relaxed);
}

fn dns_bind_port() -> u16 {
    if cfg!(test) {
        let p = DNS_PORT_OVERRIDE.load(Ordering::Relaxed);
        if p != 0 {
            return p;
        }
    }
    53
}

/// Parse the question section of a DNS query packet.
/// Returns (name, qtype, question_end_offset). Names are
/// validated to hostname characters so they are safe to log /
/// show on the card.
pub fn parse_dns_question(packet: &[u8]) -> Option<(String, u16, usize)> {
    if packet.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    if qdcount == 0 {
        return None;
    }
    let mut i = 12usize;
    let mut labels: Vec<String> = Vec::new();
    loop {
        let len = *packet.get(i)? as usize;
        i += 1;
        if len == 0 {
            break;
        }
        if len > 63 || i + len > packet.len() {
            return None;
        }
        let label = std::str::from_utf8(&packet[i..i + len]).ok()?;
        if !label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return None;
        }
        labels.push(label.to_string());
        i += len;
        if labels.len() > 32 {
            return None;
        }
    }
    if i + 4 > packet.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([packet[i], packet[i + 1]]);
    let name = if labels.is_empty() {
        ".".to_string()
    } else {
        labels.join(".").to_ascii_lowercase()
    };
    if name.len() > 253 {
        return None;
    }
    Some((name, qtype, i + 4))
}

/// EDNS0 UDP payload size from a query's OPT record, if present
/// (best-effort; used only to decide UDP truncation).
fn dns_edns_udp_size(packet: &[u8], question_end: usize) -> Option<usize> {
    if packet.len() < 12 {
        return None;
    }
    let arcount = u16::from_be_bytes([packet[10], packet[11]]);
    if arcount == 0 {
        return None;
    }
    // Query shape: question then OPT (root name, type 41,
    // class = UDP size). Anything else: no EDNS size.
    let i = question_end;
    if packet.len() >= i + 11 && packet[i] == 0
        && u16::from_be_bytes([packet[i + 1], packet[i + 2]]) == 41
    {
        return Some(u16::from_be_bytes([packet[i + 3], packet[i + 4]]) as usize);
    }
    None
}

/// SERVFAIL response for a query we could not resolve, so the
/// guest fails fast (and retries) instead of timing out.
pub fn dns_servfail(query: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + query.len().saturating_sub(12));
    if query.len() < 12 {
        return out;
    }
    out.extend_from_slice(&query[0..2]); // id
    // QR=1, opcode copied, RD copied, RA=1, RCODE=2 (SERVFAIL)
    let rd = query[2] & 0x01;
    out.push(0x80 | (query[2] & 0x78) | rd);
    out.push(0x82);
    out.extend_from_slice(&query[4..6]); // qdcount
    out.extend_from_slice(&[0, 0, 0, 0, 0, 0]); // an/ns/ar = 0
    if let Some((_, _, end)) = parse_dns_question(query) {
        out.extend_from_slice(&query[12..end]);
    }
    out
}

/// Read exactly `buf.len()` bytes, consuming `prelude` first
/// (bytes an HTTP CONNECT read past its response head).
fn read_exact_prelude(
    stream: &mut TcpStream,
    prelude: &mut Vec<u8>,
    buf: &mut [u8],
) -> std::io::Result<()> {
    let mut filled = 0;
    if !prelude.is_empty() {
        let take = prelude.len().min(buf.len());
        buf[..take].copy_from_slice(&prelude[..take]);
        prelude.drain(..take);
        filled = take;
    }
    while filled < buf.len() {
        let n = stream.read(&mut buf[filled..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "dns-over-tcp stream closed",
            ));
        }
        filled += n;
    }
    Ok(())
}

/// One DNS-over-TCP exchange through the configured upstream
/// (or direct in direct mode) to one resolver.
fn dns_exchange(
    cfg: &ProxyConfig,
    resolver: (&str, u16),
    query: &[u8],
) -> Result<Vec<u8>, ProxyFailure> {
    let (mut stream, mut prelude) = if cfg.is_direct() {
        (connect_target(resolver.0, resolver.1)?, Vec::new())
    } else if cfg.is_socks5() {
        (socks5_connect(cfg, resolver.0, resolver.1)?, Vec::new())
    } else {
        http_connect_upstream(cfg, resolver.0, resolver.1)?
    };
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(DNS_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(DNS_IO_TIMEOUT));
    let io_err = |e: std::io::Error| {
        ProxyFailure::new(
            "dns_io",
            format!("经代理向 {}:{} 做 DNS-over-TCP 失败：{}", resolver.0, resolver.1, e),
        )
    };
    let mut framed = Vec::with_capacity(2 + query.len());
    framed.extend_from_slice(&(query.len() as u16).to_be_bytes());
    framed.extend_from_slice(query);
    stream.write_all(&framed).map_err(io_err)?;
    let mut len_buf = [0u8; 2];
    read_exact_prelude(&mut stream, &mut prelude, &mut len_buf).map_err(io_err)?;
    let resp_len = u16::from_be_bytes(len_buf) as usize;
    if resp_len < 12 || resp_len > 65535 {
        return Err(ProxyFailure::new(
            "dns_bad_response",
            format!("DNS 解析器 {} 返回了异常长度 {}", resolver.0, resp_len),
        ));
    }
    let mut resp = vec![0u8; resp_len];
    read_exact_prelude(&mut stream, &mut prelude, &mut resp).map_err(io_err)?;
    if resp[0..2] != query[0..2] {
        return Err(ProxyFailure::new(
            "dns_bad_response",
            format!("DNS 解析器 {} 返回的响应 ID 不匹配", resolver.0),
        ));
    }
    Ok(resp)
}

/// Resolve one query packet, trying each resolver in order.
/// The query bytes are forwarded verbatim (EDNS included).
pub fn resolve_dns_query_with_resolvers(
    cfg: &ProxyConfig,
    query: &[u8],
    resolvers: &[(&str, u16)],
) -> Result<Vec<u8>, ProxyFailure> {
    let mut last_err: Option<ProxyFailure> = None;
    for resolver in resolvers {
        match dns_exchange(cfg, *resolver, query) {
            Ok(resp) => return Ok(resp),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| {
        ProxyFailure::new("dns_no_resolver", "没有可用的 DNS 解析器".into())
    }))
}

pub fn resolve_dns_query(cfg: &ProxyConfig, query: &[u8]) -> Result<Vec<u8>, ProxyFailure> {
    resolve_dns_query_with_resolvers(cfg, query, &DNS_RESOLVERS)
}

#[derive(Default)]
pub struct DnsStats {
    /// Phone (guest) queries only; self-tests are separate.
    pub query_count: u64,
    pub success_count: u64,
    pub failed_count: u64,
    pub last_name: Option<String>,
    pub last_status: Option<String>,
    /// beta.158 listener self-tests (not phone queries).
    pub selftest_count: u64,
    pub selftest_success_count: u64,
    pub selftest_last_status: Option<String>,
}

struct DnsShared {
    owner: String,
    cfg: ProxyConfig,
    log_dir: Option<PathBuf>,
    /// Query IDs of in-flight listener self-tests, so their
    /// queries are counted separately from phone queries.
    selftest_ids: std::collections::HashSet<u16>,
}

struct DnsService {
    port: u16,
    /// Address actually bound (beta.160 fallback may be
    /// 127.0.0.1 or the primary interface, not 0.0.0.0).
    bind_addr: String,
    shutdown: Arc<AtomicBool>,
    threads_alive: Arc<std::sync::atomic::AtomicUsize>,
    shared: Arc<Mutex<DnsShared>>,
    stats: Arc<Mutex<DnsStats>>,
}

#[derive(Default)]
struct DnsRegistry {
    service: Option<DnsService>,
    /// (owner, Chinese error) of the last bind failure.
    last_error: Option<(String, String)>,
}

fn dns_registry() -> &'static Mutex<DnsRegistry> {
    static REGISTRY: OnceLock<Mutex<DnsRegistry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(DnsRegistry::default()))
}

fn dns_mode_label(cfg: &ProxyConfig) -> &'static str {
    if cfg.is_direct() {
        "直连"
    } else if cfg.is_socks5() {
        "经 SOCKS5 代理"
    } else {
        "经 HTTP 代理"
    }
}

/// Resolve one guest query and update stats/log. Always returns
/// a response packet (SERVFAIL on failure) for a valid query.
fn dns_handle_query(
    shared: &Mutex<DnsShared>,
    stats: &Mutex<DnsStats>,
    query: &[u8],
) -> Option<Vec<u8>> {
    let (name, _qtype, _end) = parse_dns_question(query)?;
    let query_id = u16::from_be_bytes([query[0], query[1]]);
    let (cfg, log_dir, is_selftest) = {
        let mut sh = shared.lock().unwrap();
        let is_selftest = name == DNS_SELFTEST_NAME
            && sh.selftest_ids.remove(&query_id);
        (sh.cfg.clone(), sh.log_dir.clone(), is_selftest)
    };
    {
        let mut st = stats.lock().unwrap();
        if is_selftest {
            st.selftest_count += 1;
        } else {
            st.query_count += 1;
            st.last_name = Some(name.clone());
        }
    }
    match resolve_dns_query(&cfg, query) {
        Ok(resp) => {
            let mut st = stats.lock().unwrap();
            if is_selftest {
                st.selftest_success_count += 1;
                st.selftest_last_status = Some("成功".into());
            } else {
                st.success_count += 1;
                st.last_status = Some("成功".into());
            }
            Some(resp)
        }
        Err(e) => {
            {
                let mut st = stats.lock().unwrap();
                if is_selftest {
                    st.selftest_last_status = Some(e.code.to_string());
                } else {
                    st.failed_count += 1;
                    st.last_status = Some(e.code.to_string());
                }
            }
            proxy_log(
                log_dir.as_deref(),
                &format!(
                    "[DNS失败] {} {}解析失败（{}）：{}",
                    name,
                    dns_mode_label(&cfg),
                    e.code,
                    e.summary
                ),
            );
            Some(dns_servfail(query))
        }
    }
}

/// beta.160 bind candidates, in order. Evidence 2026-12-25:
/// 0.0.0.0:53 failed with os error 10048 (address in use) on the
/// user's machine — some other program (or a stale LaiyuPhone
/// instance) already holds 53 on one interface, which blocks the
/// wildcard bind even though other interfaces are free. The
/// guest reaches the host via 10.0.2.2, the emulator NAT alias
/// for the host loopback, so a 127.0.0.1:53 listener still
/// receives guest queries; the primary-interface address is the
/// last resort. Each candidate is tried UDP+TCP on the same
/// address so the pair never splits across interfaces.
pub fn dns_bind_candidates() -> Vec<String> {
    let mut out = vec![DNS_BIND_ADDR.to_string(), "127.0.0.1".to_string()];
    if let Some(ip) = primary_interface_ip() {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// Primary outbound interface IPv4 via the UDP-connect trick
/// (no packet is sent). None when there is no route.
fn primary_interface_ip() -> Option<String> {
    let udp = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    udp.connect("8.8.8.8:53").ok()?;
    let ip = udp.local_addr().ok()?.ip();
    if ip.is_unspecified() || ip.is_loopback() {
        None
    } else {
        Some(ip.to_string())
    }
}

/// Bind the UDP+TCP pair on one port. Tries each bind candidate
/// (beta.160) with a brief retry per candidate (shutdown race
/// when rebinding 53 after a stop, or a stale instance exiting);
/// port 0 picks an ephemeral pair (tests, first candidate only).
/// Returns the sockets, bound port, and the address actually
/// bound so status/logs never claim 0.0.0.0 when it fell back.
fn bind_dns_sockets(
    port: u16,
) -> Result<(std::net::UdpSocket, TcpListener, u16, String), String> {
    let candidates = if port == 0 {
        vec![DNS_BIND_ADDR.to_string()]
    } else {
        dns_bind_candidates()
    };
    let attempts = if port == 0 { 10 } else { 8 };
    let mut errors: Vec<String> = Vec::new();
    for addr in &candidates {
        let mut last_err = String::new();
        for attempt in 0..attempts {
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            let udp = match std::net::UdpSocket::bind((addr.as_str(), port)) {
                Ok(u) => u,
                Err(e) => {
                    last_err = e.to_string();
                    continue;
                }
            };
            let bound_port = udp.local_addr().map(|a| a.port()).unwrap_or(port);
            match TcpListener::bind((addr.as_str(), bound_port)) {
                Ok(tcp) => return Ok((udp, tcp, bound_port, addr.clone())),
                Err(e) => last_err = e.to_string(),
            }
        }
        errors.push(format!("{}:{} {}", addr, port, last_err));
    }
    Err(errors.join("；"))
}

/// Start/update the global DNS forwarder for `device_id` with
/// upstream `cfg` on the production port (0.0.0.0:53).
pub fn ensure_dns_forwarder(
    device_id: &str,
    cfg: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
) -> Result<u16, String> {
    ensure_dns_forwarder_at(device_id, cfg, device_dir, dns_bind_port())
}

/// Same, on a specific port (0 = ephemeral, tests). When the
/// listener is already running this only switches owner/upstream
/// (hot-apply / hot-disable direct) without rebinding, and
/// resets the counters so the card counts belong to the new
/// configuration.
pub fn ensure_dns_forwarder_at(
    device_id: &str,
    cfg: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
    port: u16,
) -> Result<u16, String> {
    let mut log_line: Option<String> = None;
    // beta.158: (shared, stats, bound_port) when this call
    // started or switched the listener -> run one self-test
    // query through it (production port only, see below).
    let mut selftest: Option<(
        Arc<Mutex<DnsShared>>,
        Arc<Mutex<DnsStats>>,
        u16,
    )> = None;
    let result = {
        let mut reg = dns_registry().lock().unwrap();
        let running = reg
            .service
            .as_ref()
            .map(|s| s.threads_alive.load(Ordering::Relaxed) > 0)
            .unwrap_or(false);
        if running {
            let svc = reg.service.as_ref().unwrap();
            let bound_port = svc.port;
            let changed = {
                let mut sh = svc.shared.lock().unwrap();
                let changed = sh.owner != device_id
                    || cfg_fingerprint(&sh.cfg) != cfg_fingerprint(cfg);
                if changed {
                    log_line = Some(format!(
                        "[DNS转发切换] {}:{} 改为{}解析（上游 {}:{}，账号{}；DNS 转发是全局单例，多台手机不同代理时以最后启动/应用的为准）",
                        svc.bind_addr,
                        bound_port,
                        dns_mode_label(cfg),
                        cfg.host.trim(),
                        cfg.port,
                        if cfg.has_auth() { "已设置" } else { "无" }
                    ));
                    sh.owner = device_id.to_string();
                    sh.cfg = cfg.clone();
                }
                sh.log_dir = device_dir.map(|d| d.to_path_buf());
                changed
            };
            if changed {
                *svc.stats.lock().unwrap() = DnsStats::default();
                selftest = Some((svc.shared.clone(), svc.stats.clone(), bound_port));
            }
            reg.last_error = None;
            Ok(bound_port)
        } else {
            reg.service = None;
            match bind_dns_sockets(port) {
                Ok((udp, tcp, bound_port, bound_addr)) => {
                    let _ = udp.set_nonblocking(true);
                    let _ = tcp.set_nonblocking(true);
                    let shutdown = Arc::new(AtomicBool::new(false));
                    let threads_alive =
                        Arc::new(std::sync::atomic::AtomicUsize::new(2));
                    let shared = Arc::new(Mutex::new(DnsShared {
                        owner: device_id.to_string(),
                        cfg: cfg.clone(),
                        log_dir: device_dir.map(|d| d.to_path_buf()),
                        selftest_ids: std::collections::HashSet::new(),
                    }));
                    let stats = Arc::new(Mutex::new(DnsStats::default()));
                    // UDP loop: one thread per query so a slow
                    // upstream cannot head-of-line block the rest.
                    {
                        let shutdown = shutdown.clone();
                        let threads_alive = threads_alive.clone();
                        let shared = shared.clone();
                        let stats = stats.clone();
                        std::thread::spawn(move || {
                            let mut buf = [0u8; 4096];
                            while !shutdown.load(Ordering::Relaxed) {
                                match udp.recv_from(&mut buf) {
                                    Ok((n, peer)) => {
                                        let query = buf[..n].to_vec();
                                        let shared = shared.clone();
                                        let stats = stats.clone();
                                        let udp = udp.try_clone();
                                        std::thread::spawn(move || {
                                            let Some(resp) = dns_handle_query(
                                                &shared, &stats, &query,
                                            ) else {
                                                return;
                                            };
                                            // Truncate oversized UDP
                                            // answers with TC set so
                                            // the guest retries TCP.
                                            let limit = parse_dns_question(&query)
                                                .and_then(|(_, _, end)| {
                                                    dns_edns_udp_size(&query, end)
                                                })
                                                .unwrap_or(512)
                                                .clamp(512, 4096);
                                            let mut resp = resp;
                                            if resp.len() > limit {
                                                resp.truncate(limit);
                                                if resp.len() > 2 {
                                                    resp[2] |= 0x02; // TC
                                                }
                                            }
                                            if let Ok(udp) = udp {
                                                // Connected send: also
                                                // works where unconnected
                                                // send_to is filtered.
                                                if udp.connect(peer).is_ok() {
                                                    let _ = udp.send(&resp);
                                                } else {
                                                    let _ = udp.send_to(&resp, peer);
                                                }
                                            }
                                        });
                                    }
                                    Err(ref e)
                                        if e.kind()
                                            == std::io::ErrorKind::WouldBlock =>
                                    {
                                        std::thread::sleep(
                                            std::time::Duration::from_millis(50),
                                        );
                                    }
                                    Err(_) => {
                                        std::thread::sleep(
                                            std::time::Duration::from_millis(50),
                                        );
                                    }
                                }
                            }
                            threads_alive.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    // TCP loop (guest fallback after TC, and
                    // resolvers that prefer TCP).
                    {
                        let shutdown = shutdown.clone();
                        let threads_alive = threads_alive.clone();
                        let shared = shared.clone();
                        let stats = stats.clone();
                        std::thread::spawn(move || {
                            while !shutdown.load(Ordering::Relaxed) {
                                match tcp.accept() {
                                    Ok((mut stream, _)) => {
                                        let _ = stream.set_nonblocking(false);
                                        let _ = stream.set_read_timeout(Some(
                                            std::time::Duration::from_secs(10),
                                        ));
                                        let shared = shared.clone();
                                        let stats = stats.clone();
                                        std::thread::spawn(move || loop {
                                            let mut len_buf = [0u8; 2];
                                            if stream.read_exact(&mut len_buf).is_err() {
                                                break;
                                            }
                                            let qlen =
                                                u16::from_be_bytes(len_buf) as usize;
                                            if qlen < 12 || qlen > 65535 {
                                                break;
                                            }
                                            let mut query = vec![0u8; qlen];
                                            if stream.read_exact(&mut query).is_err() {
                                                break;
                                            }
                                            let Some(resp) = dns_handle_query(
                                                &shared, &stats, &query,
                                            ) else {
                                                break;
                                            };
                                            let mut framed =
                                                Vec::with_capacity(2 + resp.len());
                                            framed.extend_from_slice(
                                                &(resp.len() as u16).to_be_bytes(),
                                            );
                                            framed.extend_from_slice(&resp);
                                            if stream.write_all(&framed).is_err() {
                                                break;
                                            }
                                        });
                                    }
                                    Err(ref e)
                                        if e.kind()
                                            == std::io::ErrorKind::WouldBlock =>
                                    {
                                        std::thread::sleep(
                                            std::time::Duration::from_millis(50),
                                        );
                                    }
                                    Err(_) => {
                                        std::thread::sleep(
                                            std::time::Duration::from_millis(50),
                                        );
                                    }
                                }
                            }
                            threads_alive.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    selftest = Some((shared.clone(), stats.clone(), bound_port));
                    reg.service = Some(DnsService {
                        port: bound_port,
                        bind_addr: bound_addr.clone(),
                        shutdown,
                        threads_alive,
                        shared,
                        stats,
                    });
                    reg.last_error = None;
                    log_line = Some(format!(
                        "[DNS转发启动] {}:{} UDP+TCP（手机经 {} 访问）→ {} DNS-over-TCP {}:{} / {}:{}（上游 {}:{}，账号{}）",
                        bound_addr,
                        bound_port,
                        GUEST_DNS_HOST,
                        dns_mode_label(cfg),
                        DNS_RESOLVERS[0].0,
                        DNS_RESOLVERS[0].1,
                        DNS_RESOLVERS[1].0,
                        DNS_RESOLVERS[1].1,
                        cfg.host.trim(),
                        cfg.port,
                        if cfg.has_auth() { "已设置" } else { "无" }
                    ));
                    Ok(bound_port)
                }
                Err(e) => {
                    let msg = format!(
                        "本地 DNS 转发器监听失败（已依次试 {}，均被占用：{}）。多为其他程序或未退出的旧 LaiyuPhone 占着 53 端口：关掉占用程序/旧窗口后重启这台手机即可自动重试；本次手机不带本地 DNS 启动，DNS 仍走电脑默认解析。",
                        dns_bind_candidates().iter().map(|a| format!("{}:{}", a, port)).collect::<Vec<_>>().join("、"),
                        e
                    );
                    // Log only when the failure changes, so the
                    // 5s watchdog retry cannot flood proxy.log.
                    let changed = reg
                        .last_error
                        .as_ref()
                        .map(|(owner, err)| owner != device_id || err != &msg)
                        .unwrap_or(true);
                    if changed {
                        log_line = Some(format!("[DNS转发启动失败] {}", msg));
                    }
                    reg.last_error = Some((device_id.to_string(), msg.clone()));
                    Err(msg)
                }
            }
        }
    };
    if let Some(line) = log_line {
        proxy_log(device_dir, &line);
    }
    // beta.158: one self-test query through the listener on
    // start/switch, production port only (unit tests call
    // run_dns_self_test explicitly on ephemeral ports, so
    // their mock upstream connection counts stay exact).
    // Counted separately from phone queries on the card.
    if result.is_ok() && !cfg!(test) {
        if let Some((shared, stats, bound_port)) = selftest {
            if bound_port == 53 {
                let log_dir = device_dir.map(|d| d.to_path_buf());
                std::thread::spawn(move || {
                    let _ = run_dns_self_test(&shared, &stats, bound_port, log_dir.as_deref());
                });
            }
        }
    }
    result
}

/// Build a plain A/IN DNS query packet.
pub fn build_dns_query(id: u16, name: &str) -> Vec<u8> {
    let mut q = Vec::with_capacity(12 + name.len() + 6);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // RD
    q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.split('.').filter(|l| !l.is_empty()) {
        q.push(label.len().min(63) as u8);
        q.extend_from_slice(&label.as_bytes()[..label.len().min(63)]);
    }
    q.push(0);
    q.extend_from_slice(&[0, 1, 0, 1]); // A IN
    q
}

/// beta.158: send one self-test query to the local DNS
/// listener (127.0.0.1:<port> UDP) and wait for the answer.
/// The query ID is registered first so the handler counts it
/// as a self-test, never as a phone query. Ok(()) = a DNS
/// response came back through the forwarder + upstream
/// (NXDOMAIN for the .invalid name is the expected success).
pub fn run_dns_self_test(
    shared: &Mutex<DnsShared>,
    stats: &Mutex<DnsStats>,
    port: u16,
    log_dir: Option<&std::path::Path>,
) -> Result<(), String> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let id = ((nanos ^ (nanos >> 16) ^ ((port as u64) << 8)) & 0xffff) as u16;
    {
        let mut sh = shared.lock().unwrap();
        sh.selftest_ids.insert(id);
    }
    let query = build_dns_query(id, DNS_SELFTEST_NAME);
    let outcome = (|| -> Result<u8, String> {
        let udp = std::net::UdpSocket::bind("127.0.0.1:0")
            .map_err(|e| format!("自测 socket 创建失败：{}", e))?;
        udp.set_read_timeout(Some(std::time::Duration::from_secs(8)))
            .map_err(|e| e.to_string())?;
        udp.connect(("127.0.0.1", port))
            .map_err(|e| format!("自测连接 127.0.0.1:{} 失败：{}", port, e))?;
        udp.send(&query)
            .map_err(|e| format!("自测查询发送失败：{}", e))?;
        let mut buf = [0u8; 2048];
        let n = udp.recv(&mut buf)
            .map_err(|e| format!("自测查询无响应（{}）", e))?;
        if n < 12 || buf[0..2] != query[0..2] {
            return Err("自测响应异常（长度/ID 不匹配）".into());
        }
        Ok(buf[3] & 0x0f)
    })();
    {
        let mut sh = shared.lock().unwrap();
        sh.selftest_ids.remove(&id);
    }
    match outcome {
        Ok(rcode) if rcode != 2 => {
            proxy_log(log_dir, &format!(
                "[DNS自测] 成功：127.0.0.1:{} 转发器+上游解析通路正常（{} 返回 rcode={}，预期 NXDOMAIN=3）；此为自测、不计入手机 DNS 查询",
                port, DNS_SELFTEST_NAME, rcode));
            Ok(())
        }
        Ok(_) => {
            let msg = "自测返回 SERVFAIL：转发器在监听，但经上游解析失败".to_string();
            proxy_log(log_dir, &format!("[DNS自测] 失败：{}", msg));
            Err(msg)
        }
        Err(e) => {
            {
                let mut st = stats.lock().unwrap();
                if st.selftest_last_status.is_none() {
                    st.selftest_last_status = Some("自测无响应".into());
                }
            }
            proxy_log(log_dir, &format!("[DNS自测] 失败：{}", e));
            Err(e)
        }
    }
}

/// Self-test the running listener for `device_id` (tests +
/// diagnostics). Err when no listener is running for it.
pub fn dns_self_test_now(device_id: &str) -> Result<(), String> {
    let (shared, stats, port, log_dir) = {
        let reg = dns_registry().lock().unwrap();
        let svc = reg.service.as_ref()
            .filter(|s| s.threads_alive.load(Ordering::Relaxed) > 0)
            .ok_or("本地 DNS 转发器未运行")?;
        let (owner, log_dir) = {
            let sh = svc.shared.lock().unwrap();
            (sh.owner.clone(), sh.log_dir.clone())
        };
        if owner != device_id {
            return Err("本地 DNS 转发正被另一台手机占用".into());
        }
        (svc.shared.clone(), svc.stats.clone(), svc.port, log_dir)
    };
    run_dns_self_test(&shared, &stats, port, log_dir.as_deref())
}

/// Stop the DNS forwarder if `device_id` owns it.
pub fn stop_dns_forwarder(device_id: &str) {
    let mut reg = dns_registry().lock().unwrap();
    let owned = reg
        .service
        .as_ref()
        .map(|s| s.shared.lock().unwrap().owner == device_id)
        .unwrap_or(false);
    if owned {
        if let Some(svc) = reg.service.take() {
            svc.shutdown.store(true, Ordering::Relaxed);
        }
    }
    if reg
        .last_error
        .as_ref()
        .map(|(owner, _)| owner == device_id)
        .unwrap_or(false)
    {
        reg.last_error = None;
    }
}

/// DNS state for the proxy card. No credentials.
#[derive(Debug, Clone, Default)]
pub struct DnsStatus {
    pub running: bool,
    pub mode: Option<String>,
    /// Phone (guest) queries only.
    pub query_count: u64,
    pub success_count: u64,
    pub failed_count: u64,
    pub last_name: Option<String>,
    pub last_status: Option<String>,
    /// beta.158 listener self-tests, counted separately.
    pub selftest_count: u64,
    pub selftest_success_count: u64,
    pub selftest_last_status: Option<String>,
    /// beta.158 guest-side DNS applied state summary.
    pub guest_state: Option<String>,
    /// beta.161 actual listener bind address (fallback chain).
    pub bind_addr: Option<String>,
    /// beta.161 DNS address advertised to the guest.
    pub advertised: Option<String>,
}

pub fn dns_status(device_id: &str) -> DnsStatus {
    let guest_state = guest_dns_state(device_id);
    let reg = dns_registry().lock().unwrap();
    if let Some(svc) = &reg.service {
        if svc.threads_alive.load(Ordering::Relaxed) > 0 {
            let (owner, mode) = {
                let sh = svc.shared.lock().unwrap();
                (sh.owner.clone(), dns_mode_label(&sh.cfg).to_string())
            };
            if owner == device_id {
                let st = svc.stats.lock().unwrap();
                return DnsStatus {
                    running: true,
                    mode: Some(mode),
                    query_count: st.query_count,
                    success_count: st.success_count,
                    failed_count: st.failed_count,
                    last_name: st.last_name.clone(),
                    last_status: st.last_status.clone(),
                    selftest_count: st.selftest_count,
                    selftest_success_count: st.selftest_success_count,
                    selftest_last_status: st.selftest_last_status.clone(),
                    guest_state,
                    bind_addr: Some(svc.bind_addr.clone()),
                    advertised: Some(format!(
                        "{}（模拟器虚拟 DNS，经 -dns-server {} 转本地转发器）",
                        GUEST_DNS_HOST, DNS_SERVER_ARG
                    )),
                };
            }
            return DnsStatus {
                running: false,
                mode: Some("其他手机占用".into()),
                last_status: Some(format!("本地 DNS 转发（{}:{}）正被另一台手机的代理占用；启动/重新应用这台手机的代理会切换过来", svc.bind_addr, svc.port)),
                guest_state,
                ..DnsStatus::default()
            };
        }
    }
    match &reg.last_error {
        Some((owner, err)) if owner == device_id => DnsStatus {
            last_status: Some(err.clone()),
            guest_state,
            ..DnsStatus::default()
        },
        _ => DnsStatus { guest_state, ..DnsStatus::default() },
    }
}

/// `-dns-server` value for a launch, when the DNS forwarder is
/// running for this device. None = launch without it (proxy
/// off, or 53 bind failed: unchanged host-default DNS).
pub fn launch_dns_server(device_id: &str) -> Option<&'static str> {
    if dns_status(device_id).running {
        Some(DNS_SERVER_ARG)
    } else {
        None
    }
}

/// Whether the running phone was launched WITH `-dns-server
/// 127.0.0.1` (beta.157). Recorded in memory + proxy.log like
/// the launch proxy port, so hot-apply can honestly say when
/// the DNS path still needs a phone restart.
fn launch_dns_flags() -> &'static Mutex<HashMap<String, bool>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn note_launch_dns(
    device_id: &str,
    enabled: bool,
    device_dir: Option<&std::path::Path>,
) {
    launch_dns_flags()
        .lock()
        .unwrap()
        .insert(device_id.to_string(), enabled);
    proxy_log(
        device_dir,
        &if enabled {
            format!(
                "[启动DNS] 本地转发 -dns-server {}，监听 {}:53 UDP+TCP，客机 DNS {}（开机后另经 adb 关闭 Private DNS 并 setnetdns）",
                DNS_SERVER_ARG, DNS_BIND_ADDR, GUEST_DNS_HOST
            )
        } else {
            "[启动DNS] 无".to_string()
        },
    );
}

/// Outer None = unknown (launched before beta.157);
/// Some(true) = launched with local DNS; Some(false) = without.
pub fn launch_dns_enabled(
    device_id: &str,
    device_dir: Option<&std::path::Path>,
) -> Option<bool> {
    if let Some(v) = launch_dns_flags().lock().unwrap().get(device_id) {
        return Some(*v);
    }
    let dir = device_dir?;
    let log = std::fs::read_to_string(dir.join(PROXY_LOG_NAME)).ok()?;
    for line in log.lines().rev() {
        if let Some(rest) = line.split("[启动DNS] ").nth(1) {
            return Some(rest.trim() != "无");
        }
    }
    None
}

// ── Guest-side DNS apply (beta.158) ──
//
// -dns-server alone did not move the guest resolver in
// beta.157 (0 queries reached the forwarder). On boot /
// hot-apply / watchdog recovery, force the guest side too:
// Private DNS (DoT) off so it cannot bypass the system
// resolver, then point the resolver at the host alias
// 10.0.2.2 (where the 0.0.0.0:53 forwarder listens) via
// `ndc resolver setnetdns` with netId discovery, falling
// back to setprop net.dns1. Every step is logged to
// proxy.log and summarized for the proxy card. No
// credentials are involved or logged.

fn guest_dns_states() -> &'static Mutex<HashMap<String, String>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn guest_dns_state(device_id: &str) -> Option<String> {
    guest_dns_states().lock().unwrap().get(device_id).cloned()
}

pub fn clear_guest_dns_state(device_id: &str) {
    guest_dns_states().lock().unwrap().remove(device_id);
}

/// Candidate netIds from `ndc network list` and
/// `dumpsys connectivity` output. Pure, unit-tested.
/// Emulator default network is usually 100; callers append
/// it as a fallback candidate.
pub fn parse_net_ids(ndc_list: &str, dumpsys: &str) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    let push = |id: u32, out: &mut Vec<u32>| {
        if id >= 100 && id < 100000 && !out.contains(&id) {
            out.push(id);
        }
    };
    // `ndc network list` prints one netId per line (some
    // builds prefix lines); take standalone numbers.
    for tok in ndc_list.split(|c: char| !c.is_ascii_digit()) {
        if let Ok(id) = tok.parse::<u32>() {
            push(id, &mut out);
        }
    }
    // dumpsys connectivity: "netId: 100" / "NetworkAgentInfo
    // [WIFI () - 100]" / "network: 100" shapes.
    for line in dumpsys.lines() {
        let lower = line.to_ascii_lowercase();
        for key in ["netid:", "netid =", "networkagentinfo"] {
            if let Some(pos) = lower.find(key) {
                let rest = &line[pos + key.len()..];
                for tok in rest.split(|c: char| !c.is_ascii_digit()) {
                    if let Ok(id) = tok.parse::<u32>() {
                        push(id, &mut out);
                        break;
                    }
                }
            }
        }
    }
    out
}

/// beta.161: ndc success detection. beta.160 masked failure
/// as success: guest log showed setnetdns "成功" while ndc
/// actually printed "500 0 Command not recognised" (this
/// Android build's ndc has no `resolver setnetdns`). ndc
/// replies are "<code> <...>" lines; only 200 (or empty
/// output from builds that print nothing on success) is OK.
pub fn ndc_output_ok(out: &str) -> bool {
    let lower = out.to_ascii_lowercase();
    for bad in [
        "error", "unknown command", "usage:", "failed",
        "exception", "not recognised", "not recognized",
        "command not", "no such", "invalid", "permission denied",
    ] {
        if lower.contains(bad) {
            return false;
        }
    }
    for line in out.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(code) = line.split_whitespace().next() {
            if code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()) {
                return code == "200";
            }
        }
    }
    true
}

/// Apply guest DNS settings through `run` (adb shell in
/// production, a fake in tests). Returns + stores + logs a
/// Chinese summary for the proxy card.
pub fn apply_guest_dns<F: FnMut(&str) -> Result<String, String>>(
    device_id: &str,
    device_dir: Option<&std::path::Path>,
    run: &mut F,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let log = |line: String| proxy_log(device_dir, &line);

    // 1. Private DNS (DoT) off: it bypasses the system
    //    resolver entirely, so guest queries would never
    //    reach 10.0.2.2 / the virtual DNS.
    match run("settings put global private_dns_mode off") {
        Ok(_) => {
            let readback = run("settings get global private_dns_mode")
                .map(|o| o.trim().to_string())
                .unwrap_or_default();
            if readback == "off" {
                parts.push("Private DNS 已关".into());
                log("[客机DNS] private_dns_mode=off（回读确认）".into());
            } else {
                parts.push(format!("Private DNS 关闭未确认（回读「{}」）", readback));
                log(format!("[客机DNS] private_dns_mode 关闭回读为「{}」", readback));
            }
        }
        Err(e) => {
            parts.push("Private DNS 关闭失败".into());
            log(format!("[客机DNS] private_dns_mode 关闭失败：{}", e.trim()));
        }
    }

    // 2. Resolver -> host alias via ndc setnetdns, netIds
    //    discovered from the guest, 100 as fallback.
    let ndc_list = run("ndc network list").unwrap_or_default();
    let dumpsys = run(
        "dumpsys connectivity | grep -iE 'netid|DnsAddresses|NetworkAgentInfo' | head -50",
    )
    .unwrap_or_default();
    let mut candidates = parse_net_ids(&ndc_list, &dumpsys);
    if !candidates.contains(&100) {
        candidates.push(100);
    }
    log(format!(
        "[客机DNS] netId 候选 {:?}（ndc network list / dumpsys connectivity 发现）",
        candidates
    ));
    let mut applied_net: Option<u32> = None;
    for net_id in &candidates {
        let cmd = format!(
            "ndc resolver setnetdns {} \"\" {}",
            net_id, GUEST_DNS_HOST
        );
        match run(&cmd) {
            Ok(out) if ndc_output_ok(&out) => {
                log(format!(
                    "[客机DNS] setnetdns netId={} → {} 成功{}",
                    net_id,
                    GUEST_DNS_HOST,
                    if out.trim().is_empty() {
                        String::new()
                    } else {
                        format!("（{}）", out.trim())
                    }
                ));
                applied_net = Some(*net_id);
                break;
            }
            Ok(out) => log(format!(
                "[客机DNS] setnetdns netId={} 被拒绝：{}",
                net_id,
                out.trim()
            )),
            Err(e) => log(format!(
                "[客机DNS] setnetdns netId={} 失败：{}",
                net_id,
                e.trim()
            )),
        }
    }
    // Interface-level variant as a second string to the bow.
    let if_cmd = format!("ndc resolver setifdns eth0 \"\" {}", GUEST_DNS_HOST);
    match run(&if_cmd) {
        Ok(out) if ndc_output_ok(&out) => {
            log(format!("[客机DNS] setifdns eth0 → {} 成功", GUEST_DNS_HOST));
            if applied_net.is_none() {
                parts.push(format!("客机 DNS 已指向 {}（setifdns eth0）", GUEST_DNS_HOST));
            }
        }
        Ok(out) => log(format!("[客机DNS] setifdns eth0 被拒绝：{}", out.trim())),
        Err(e) => log(format!("[客机DNS] setifdns eth0 失败：{}", e.trim())),
    }
    match applied_net {
        Some(net_id) => parts.push(format!(
            "客机 DNS 已指向 {}（setnetdns netId={}）",
            GUEST_DNS_HOST, net_id
        )),
        None if !parts.iter().any(|p| p.contains("setifdns")) => {
            parts.push("setnetdns 未成功（靠 setprop 兜底）".into())
        }
        None => {}
    }
    if let Some(net_id) = applied_net {
        let _ = run(&format!("ndc resolver flushnetdns {}", net_id));
    }

    // 3. setprop fallback (older resolver paths read these).
    let _ = run(&format!("setprop net.dns1 {}", GUEST_DNS_HOST));
    let _ = run(&format!("setprop net.eth0.dns1 {}", GUEST_DNS_HOST));
    let dns1 = run("getprop net.dns1")
        .map(|o| o.trim().to_string())
        .unwrap_or_default();
    log(format!("[客机DNS] net.dns1 回读「{}」", dns1));
    if dns1 == GUEST_DNS_HOST {
        parts.push(format!("net.dns1={}", GUEST_DNS_HOST));
    }

    // 4. beta.161 guest-perspective verification: trigger a
    //    lookup of a unique .invalid name FROM the guest and
    //    watch whether it arrives at the local forwarder.
    //    Only then claim guest DNS rides the proxy. If it
    //    does not arrive (phone launched without -dns-server,
    //    or setnetdns unsupported on this build), 10.0.2.3
    //    still resolves via the host default resolver — say
    //    so honestly; never leave a dead DNS advertised.
    let fwd = dns_status(device_id);
    if fwd.running {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let check_name = format!("laiyu-guest-{:x}.invalid", nanos & 0xffff_ffff);
        let before = fwd.query_count;
        let _ = run(&format!("ping -c 1 -W 2 {}", check_name));
        let mut arrived = false;
        for _ in 0..6 {
            let st = dns_status(device_id);
            if st.query_count > before
                && st.last_name.as_deref() == Some(check_name.as_str())
            {
                arrived = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        if arrived {
            parts.push("客机 DNS 自测通过（查询已到达本地转发器，经代理解析）".into());
            log(format!("[客机DNS] 客机自测 {} 已到达转发器", check_name));
        } else {
            parts.push("客机 DNS 自测未到达本地转发器：DNS 暂走电脑默认解析（网页仍经代理），重启手机后经 -dns-server 走代理 DNS".into());
            log(format!("[客机DNS] 客机自测 {} 未到达转发器（查询计数 {} 未增）", check_name, before));
        }
    } else {
        parts.push(format!(
            "本地 DNS 转发器未运行，客机 DNS 保持模拟器默认 {}（电脑默认解析）",
            GUEST_DNS_HOST
        ));
    }

    let summary = parts.join("；");
    log(format!("[客机DNS] 应用结果：{}", summary));
    guest_dns_states()
        .lock()
        .unwrap()
        .insert(device_id.to_string(), summary.clone());
    summary
}

/// Parse an HTTP proxy request head. Returns (is_connect,
/// target_host, target_port, rewritten_head_for_plain_http).
pub fn parse_proxy_request(head: &str) -> Option<(bool, String, u16, String)> {
    let mut lines = head.lines();
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?;
    let target = parts.next()?;
    let version = parts.next().unwrap_or("HTTP/1.1");
    if method.eq_ignore_ascii_case("CONNECT") {
        let (host, port) = split_host_port(target, 443)?;
        return Some((true, host, port, String::new()));
    }
    // Absolute-form: GET http://host[:port]/path HTTP/1.1
    let rest = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = split_host_port(authority, 80)?;
    let mut rewritten = format!("{} {} {}\r\n", method, path, version);
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-connection:") || lower.starts_with("proxy-authorization:") {
            continue;
        }
        rewritten.push_str(line);
        rewritten.push_str("\r\n");
    }
    rewritten.push_str("\r\n");
    Some((false, host, port, rewritten))
}

fn split_host_port(s: &str, default_port: u16) -> Option<(String, u16)> {
    let s = s.rsplit('@').next().unwrap_or(s);
    if let Some(rest) = s.strip_prefix('[') {
        // [ipv6]:port
        let (host, tail) = rest.split_once(']')?;
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse().ok())
            .unwrap_or(default_port);
        return Some((host.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            Some((host.to_string(), port.parse().ok()?))
        }
        _ if !s.is_empty() => Some((s.to_string(), default_port)),
        _ => None,
    }
}

/// Bounded timeouts everywhere: a dead upstream must fail fast
/// (immediate 502) instead of hanging every phone connection for
/// 30s, which made the whole phone feel frozen (beta.131).
const UPSTREAM_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const UPSTREAM_IO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Resolve `host:port` and connect with a hard timeout.
fn connect_upstream(cfg: &ProxyConfig) -> Result<TcpStream, ProxyFailure> {
    use std::net::ToSocketAddrs;
    let host = cfg.host.trim();
    let addrs: Vec<std::net::SocketAddr> = (host, cfg.port)
        .to_socket_addrs()
        .map_err(|e| {
            ProxyFailure::new(
                "upstream_dns",
                format!("解析代理主机 {} 失败：{}（检查主机填写是否正确、电脑网络是否正常）", host, e),
            )
        })?
        .collect();
    if addrs.is_empty() {
        return Err(ProxyFailure::new(
            "upstream_dns",
            format!("代理主机 {} 没有解析到任何地址", host),
        ));
    }
    let mut last_err = String::new();
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, UPSTREAM_CONNECT_TIMEOUT) {
            Ok(stream) => {
                // beta.155: connect_timeout internally uses a
                // nonblocking connect; force blocking mode back on
                // explicitly (Windows socket mode inheritance is
                // exactly how beta.154 connections got reset, and a
                // nonblocking tunnel socket makes the relay treat
                // WouldBlock as EOF and truncate TLS records).
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
                let _ = stream.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(ProxyFailure::new(
        "upstream_connect",
        format!(
            "连不上代理 {}:{}（{}）。检查代理是否在线、主机/端口是否填对；在本机运行的代理请确认代理监听 0.0.0.0",
            host, cfg.port, last_err
        ),
    ))
}

/// Detect a plaintext HTTP proxy answering on a SOCKS5 port: HTTP
/// proxies reply with an ASCII status line ("HTTP/1.1 400 ...").
fn looks_like_http_proxy(bytes: &[u8]) -> bool {
    bytes.starts_with(b"HTTP/")
}

const HTTP_ON_SOCKS5_MSG: &str =
    "该端口可能是 HTTP 代理，请改选 HTTP/HTTPS 类型（或确认端口填的是 SOCKS5 端口）";

/// SOCKS5 CONNECT (RFC 1928 + RFC 1929 auth) to `host:port` via the
/// upstream in `cfg`. Domain names are sent unresolved (ATYP=3);
/// IP literals use ATYP=1/4 (some upstreams reject domains that
/// look like IPs, and vice versa). When credentials are configured
/// only username/password auth is offered — offering no-auth too
/// let some upstreams pick no-auth and then fail or silently
/// bypass accounting. Every failure is classified in Chinese.
pub fn socks5_connect(
    cfg: &ProxyConfig,
    host: &str,
    port: u16,
) -> Result<TcpStream, ProxyFailure> {
    let mut stream = connect_upstream(cfg)?;
    let has_auth = cfg.has_auth();
    let greeting: &[u8] = if has_auth { &[5, 1, 2] } else { &[5, 1, 0] };
    stream.write_all(greeting).map_err(|e| {
        ProxyFailure::new("upstream_io", format!("向 SOCKS5 代理发送握手失败：{}", e))
    })?;
    // Read the 2-byte method selection; if the upstream is really an
    // HTTP proxy it answers with an ASCII status line instead.
    let mut resp = [0u8; 2];
    match stream.read_exact(&mut resp) {
        Ok(()) => {}
        Err(e) => {
            return Err(ProxyFailure::new(
                "handshake",
                format!("SOCKS5 握手无响应（{}）：上游可能不是 SOCKS5 代理，或代理已离线", e),
            ))
        }
    }
    if resp[0] != 5 {
        if looks_like_http_proxy(&resp) {
            return Err(ProxyFailure::new("protocol_mismatch", HTTP_ON_SOCKS5_MSG.into()));
        }
        return Err(ProxyFailure::new(
            "protocol_mismatch",
            format!(
                "上游不是 SOCKS5 代理（版本字节 {}，应为 5）。{}",
                resp[0], HTTP_ON_SOCKS5_MSG
            ),
        ));
    }
    match resp[1] {
        0 => {
            if has_auth {
                return Err(ProxyFailure::new(
                    "auth_rejected",
                    "SOCKS5 代理选择了无认证方式，但已填写账号密码：代理可能未开启认证，或账号密码不该填".into(),
                ));
            }
        }
        2 => {
            let user = cfg.username.as_deref().unwrap_or("");
            let pass = cfg.password.as_deref().unwrap_or("");
            if user.is_empty() {
                return Err(ProxyFailure::new(
                    "auth_rejected",
                    "SOCKS5 代理要求账号密码认证，但未填写用户名".into(),
                ));
            }
            if user.len() > 255 || pass.len() > 255 {
                return Err(ProxyFailure::new(
                    "auth_rejected",
                    "SOCKS5 账号或密码太长（超过 255 字节）".into(),
                ));
            }
            let mut auth = vec![1u8, user.len() as u8];
            auth.extend_from_slice(user.as_bytes());
            auth.push(pass.len() as u8);
            auth.extend_from_slice(pass.as_bytes());
            stream.write_all(&auth).map_err(|e| {
                ProxyFailure::new("upstream_io", format!("发送 SOCKS5 认证失败：{}", e))
            })?;
            let mut aresp = [0u8; 2];
            stream.read_exact(&mut aresp).map_err(|e| {
                ProxyFailure::new("auth_rejected", format!("SOCKS5 认证无响应：{}", e))
            })?;
            if aresp[1] != 0 {
                return Err(ProxyFailure::new(
                    "auth_rejected",
                    "SOCKS5 账号或密码不正确（认证被代理拒绝）".into(),
                ));
            }
        }
        0xff => {
            return Err(ProxyFailure::new(
                "auth_rejected",
                if has_auth {
                    "SOCKS5 代理拒绝了账号密码认证方式（代理可能只支持无认证，或需要 IP 白名单）".into()
                } else {
                    "SOCKS5 代理拒绝了无认证方式（可能需要账号密码，请填写用户名/密码）".into()
                },
            ))
        }
        other => {
            return Err(ProxyFailure::new(
                "protocol_mismatch",
                format!("SOCKS5 代理返回了未知认证方式 {}", other),
            ))
        }
    }
    // CONNECT request: IP literals as ATYP=1/4, names as ATYP=3.
    let mut req = vec![5u8, 1, 0];
    if let Ok(v4) = host.parse::<std::net::Ipv4Addr>() {
        req.push(1);
        req.extend_from_slice(&v4.octets());
    } else if let Ok(v6) = host.parse::<std::net::Ipv6Addr>() {
        req.push(4);
        req.extend_from_slice(&v6.octets());
    } else {
        if host.len() > 255 {
            return Err(ProxyFailure::new("target", "目标域名太长".into()));
        }
        req.push(3);
        req.push(host.len() as u8);
        req.extend_from_slice(host.as_bytes());
    }
    req.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&req).map_err(|e| {
        ProxyFailure::new("upstream_io", format!("发送 SOCKS5 CONNECT 失败：{}", e))
    })?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).map_err(|e| {
        ProxyFailure::new(
            "connect_reply",
            format!("SOCKS5 连接目标 {}:{} 无响应：{}", host, port, e),
        )
    })?;
    if head[0] != 5 {
        return Err(ProxyFailure::new(
            "protocol_mismatch",
            "SOCKS5 连接响应版本字节不对，上游可能不是 SOCKS5 代理".into(),
        ));
    }
    if head[1] != 0 {
        return Err(ProxyFailure::new(
            "rep",
            format!(
                "SOCKS5 代理连不上目标 {}:{}（REP={}：{}）",
                host,
                port,
                head[1],
                rep_meaning(head[1])
            ),
        ));
    }
    // Skip bound address.
    let skip = match head[3] {
        1 => 4 + 2,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).map_err(|e| {
                ProxyFailure::new("connect_reply", format!("读取 SOCKS5 响应失败：{}", e))
            })?;
            len[0] as usize + 2
        }
        4 => 16 + 2,
        _ => {
            return Err(ProxyFailure::new(
                "protocol_mismatch",
                "SOCKS5 响应地址类型未知".into(),
            ))
        }
    };
    let mut buf = vec![0u8; skip];
    stream.read_exact(&mut buf).map_err(|e| {
        ProxyFailure::new("connect_reply", format!("读取 SOCKS5 响应失败：{}", e))
    })?;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}


/// Proxy-Authorization header line (with CRLF) or empty.
fn proxy_auth_header(cfg: &ProxyConfig) -> String {
    if cfg.has_auth() {
        let user = cfg.username.as_deref().unwrap_or("");
        let pass = cfg.password.as_deref().unwrap_or("");
        format!("Proxy-Authorization: Basic {}\r\n",
            base64_encode(format!("{}:{}", user, pass).as_bytes()))
    } else { String::new() }
}

/// HTTP upstream CONNECT with Proxy-Authorization (beta.153).
/// Returns tunnel stream + any bytes read past the response head.
/// 407 and other statuses are classified in Chinese; credentials
/// never appear in errors.
pub fn http_connect_upstream(cfg: &ProxyConfig, host: &str, port: u16)
    -> Result<(TcpStream, Vec<u8>), ProxyFailure> {
    let authority = if host.contains(':') && !host.starts_with('[') {
        format!("[{}]:{}", host, port)
    } else { format!("{}:{}", host, port) };
    // beta.154: some upstreams challenge first (407) even when
    // credentials were sent preemptively, and only accept the
    // authenticated CONNECT as a retry. beta.155: reuse the same
    // connection ONLY when the challenge body is exactly
    // Content-Length framed and fully consumed with nothing extra
    // buffered; chunked / close-delimited / over-read bodies make
    // the byte stream unrecoverable, so retry on a FRESH
    // connection instead of splicing leftover bytes into the
    // tunnel (a truncated/spliced ServerHello is exactly
    // ERR_SSL_PROTOCOL_ERROR on the phone).
    let mut challenged = false;
    let mut stream = connect_upstream(cfg)?;
    loop {
        let req = format!("CONNECT {a} HTTP/1.1\r\nHost: {a}\r\nProxy-Connection: keep-alive\r\n{auth}\r\n",
            a = authority, auth = proxy_auth_header(cfg));
        if let Err(e) = stream.write_all(req.as_bytes()) {
            if challenged {
                return Err(ProxyFailure::new("auth_rejected",
                    "HTTP 代理认证失败（407）：账号或密码不正确，或代理要求认证但未填写".into()));
            }
            return Err(ProxyFailure::new("upstream_io",
                format!("向 HTTP 代理发送 CONNECT 失败：{}", e)));
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(end) = head_end(&buf) { break end; }
            if buf.len() > 65536 {
                return Err(ProxyFailure::new("protocol_mismatch", "HTTP 代理响应头过大".into()));
            }
            match stream.read(&mut chunk) {
                Ok(0) => return Err(if challenged {
                    ProxyFailure::new("auth_rejected",
                        "HTTP 代理认证失败（407）：账号或密码不正确，或代理要求认证但未填写".into())
                } else {
                    ProxyFailure::new("handshake",
                        "HTTP 代理无响应就断开了（该端口可能是 SOCKS5 代理，请改选 SOCKS5 类型）".into())
                }),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) => return Err(if challenged {
                    ProxyFailure::new("auth_rejected",
                        "HTTP 代理认证失败（407）：账号或密码不正确，或代理要求认证但未填写".into())
                } else {
                    ProxyFailure::new("handshake",
                        format!("读取 HTTP 代理响应失败：{}", e))
                }),
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let status: u32 = head.split_whitespace().nth(1)
            .and_then(|x| x.parse().ok()).unwrap_or(0);
        match status {
            200..=299 => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(None);
                // Bytes past the head are tunnel bytes (e.g. a
                // coalesced ServerHello): hand them to the caller
                // verbatim, never drop or reorder them.
                return Ok((stream, buf[head_end..].to_vec()));
            }
            407 | 401 if cfg.has_auth() && !challenged => {
                challenged = true;
                let lower = head.to_ascii_lowercase();
                let content_length: Option<usize> = head.lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            v.trim().parse().ok()
                        } else { None }
                    });
                let buffered_body = buf.len() - head_end;
                let reusable = !lower.contains("connection: close")
                    && !lower.contains("transfer-encoding:")
                    && content_length.map(|cl| buffered_body <= cl).unwrap_or(false);
                if !reusable {
                    // Fresh connection: leftover challenge bytes
                    // can never leak into the tunnel.
                    stream = connect_upstream(cfg)?;
                    continue;
                }
                let mut remaining = content_length.unwrap() - buffered_body;
                let mut ok = true;
                while remaining > 0 {
                    match stream.read(&mut chunk[..remaining.min(4096)]) {
                        Ok(0) => { ok = false; break; }
                        Ok(n) => remaining -= n,
                        Err(_) => { ok = false; break; }
                    }
                }
                if !ok {
                    stream = connect_upstream(cfg)?;
                }
                continue;
            }
            407 | 401 => return Err(ProxyFailure::new("auth_rejected",
                "HTTP 代理认证失败（407）：账号或密码不正确，或代理要求认证但未填写".into())),
            0 => return Err(ProxyFailure::new("protocol_mismatch",
                "上游不是 HTTP 代理（响应不是 HTTP 状态行，该端口可能是 SOCKS5 代理，请改选 SOCKS5 类型）".into())),
            other => return Err(ProxyFailure::new("rep",
                format!("HTTP 代理拒绝 CONNECT {}:{}（状态码 {}）", host, port, other))),
        }
    }
}

/// Direct TCP connect to the target (direct-mode forwarder).
fn connect_target(host: &str, port: u16) -> Result<TcpStream, ProxyFailure> {
    use std::net::ToSocketAddrs;
    let addrs: Vec<std::net::SocketAddr> = (host, port).to_socket_addrs()
        .map_err(|e| ProxyFailure::new("target_dns",
            format!("解析目标 {} 失败：{}", host, e)))?
        .collect();
    let mut last_err = String::new();
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, UPSTREAM_CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    Err(ProxyFailure::new("target_connect",
        format!("直连目标 {}:{} 失败：{}", host, port, last_err)))
}

/// Plain-HTTP absolute-form head to forward to an HTTP upstream:
/// request line kept absolute, phone's proxy headers stripped,
/// our Proxy-Authorization added.
pub fn build_upstream_plain_head(head: &str, cfg: &ProxyConfig) -> String {
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut out = format!("{}\r\n", first);
    for line in lines {
        if line.is_empty() { continue; }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-connection:") || lower.starts_with("proxy-authorization:") {
            continue;
        }
        out.push_str(line); out.push_str("\r\n");
    }
    out.push_str(&proxy_auth_header(cfg));
    out.push_str("\r\n");
    out
}

fn note_success(stats: &Mutex<ForwarderStats>, host: &str, port: u16) {
    let mut st = stats.lock().unwrap();
    st.success_count += 1;
    st.last_target = Some(format!("{}:{}", host, port));
}


/// beta.156: settle time between the CONNECT 200 response and the
/// first tunnel byte sent to the phone. The emulator's proxy
/// connector parses the CONNECT reply from a socket read; bytes
/// coalesced into that same read past the header terminator
/// (a ServerHello arriving on loopback within a millisecond of
/// the 200, because the guest ClientHello was pipelined behind
/// CONNECT) are discarded by that parser, so Chrome receives a
/// TLS stream missing its first record: ERR_SSL_PROTOCOL_ERROR
/// with downstream stuck at exactly the first flight (~140 B).
/// The host self-test kept leftover bytes correctly, which is
/// why it passed while the phone failed. Sending the 200 alone
/// and waiting briefly lets the emulator consume the reply head
/// and switch to tunnel mode before any tunnel byte follows.
const CONNECT_RESPONSE_SETTLE_MS: u64 = 120;
const CONNECT_OK_RESPONSE: &[u8] =
    b"HTTP/1.1 200 Connection Established\r\n\r\n";

/// Hex dump of the first `max` bytes (diagnostics; tunnel bytes
/// only, never credentials).
pub fn hex_dump(bytes: &[u8], max: usize) -> String {
    bytes.iter().take(max)
        .map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
}

/// Request head as one log line, Proxy-Authorization masked.
pub fn sanitize_head_for_log(head: &str) -> String {
    head.lines().filter(|l| !l.is_empty()).map(|l| {
        let lower = l.to_ascii_lowercase();
        if lower.starts_with("proxy-authorization:") {
            "Proxy-Authorization: ••••".to_string()
        } else { l.chars().take(120).collect() }
    }).collect::<Vec<_>>().join(" | ")
}

/// Extract SNI from a TLS ClientHello record (beta.156).
/// The emulator tunnels by IP: CONNECT <ip>:443, where the IP
/// came from the HOST resolver. That IP may be polluted/wrong
/// for the site, or the upstream may reject IP/SNI mismatch;
/// the self-test CONNECTs by domain and worked. Re-dialing the
/// upstream by the ClientHello SNI hostname lets the upstream
/// resolve the name at the exit. Returns None for non-TLS,
/// truncated, or implausible names.
pub fn parse_tls_sni(record: &[u8]) -> Option<String> {
    fn u16at(b: &[u8], i: usize) -> Option<usize> {
        Some(u16::from_be_bytes([*b.get(i)?, *b.get(i + 1)?]) as usize)
    }
    if record.len() < 5 || record[0] != 22 { return None; }
    let rec_len = u16at(record, 3)?;
    let body = record.get(5..5 + rec_len.min(record.len() - 5))?;
    if body.len() < 4 || body[0] != 1 { return None; }
    let mut i = 4 + 2 + 32; // handshake head + version + random
    let sid_len = *body.get(i)? as usize; i += 1 + sid_len;
    let cs_len = u16at(body, i)?; i += 2 + cs_len;
    let comp_len = *body.get(i)? as usize; i += 1 + comp_len;
    let ext_total = u16at(body, i)?; i += 2;
    let ext_end = (i + ext_total).min(body.len());
    while i + 4 <= ext_end {
        let ext_type = u16at(body, i)?;
        let ext_len = u16at(body, i + 2)?;
        let ext = body.get(i + 4..(i + 4 + ext_len).min(body.len()))?;
        if ext_type == 0 {
            // server_name list: len2, type1, name len2, name
            if ext.len() < 5 || ext[2] != 0 { return None; }
            let name_len = u16at(ext, 3)?;
            let name = std::str::from_utf8(ext.get(5..5 + name_len)?).ok()?;
            let valid = !name.is_empty() && name.len() <= 253
                && name.chars().all(|c| c.is_ascii_alphanumeric()
                    || matches!(c, '-' | '.' | '_'))
                && name.parse::<std::net::IpAddr>().is_err();
            return if valid { Some(name.to_ascii_lowercase()) } else { None };
        }
        i += 4 + ext_len;
    }
    None
}

fn handle_proxy_client(
    mut client: TcpStream,
    upstream: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
    last_error: &Mutex<Option<String>>,
    stats: &Mutex<ForwarderStats>,
) {
    let _ = client.set_nonblocking(false);
    let _ = client.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = client.set_nodelay(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = head_end(&buf) {
            break end;
        }
        if buf.len() > 65536 {
            return;
        }
        match client.read(&mut chunk) {
            Ok(0) => return,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    {
        let mut st = stats.lock().unwrap();
        st.attempted_count += 1;
    }
    // beta.156 diagnostics: exact request the emulator sent
    // (credentials masked) + pipelined byte count/hex, so a
    // phone-side failure is pinpointable from the card log tail.
    proxy_log(device_dir, &format!(
        "[请求] {} 头{}字节 流水线{}字节 hex:{}",
        sanitize_head_for_log(&head), head_end,
        buf.len() - head_end, hex_dump(&buf[head_end..], 16)));
    let Some((is_connect, host, port, rewritten)) = parse_proxy_request(&head) else {
        {
            let mut st = stats.lock().unwrap();
            st.failed_count += 1;
            st.last_status = Some("400 请求无法解析".into());
        }
        proxy_log(device_dir, "[请求无法解析] 手机发来的不是 HTTP 代理请求，已回 400");
        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let kind_label = if upstream.is_direct() { "直连" } else if upstream.is_socks5() { "SOCKS5" } else { "HTTP" };
    // beta.156 SNI re-dial: emulator CONNECTs by IP (host-resolved);
    // self-test CONNECTs by domain and worked. For an IP-literal
    // TLS target via a real upstream, answer 200 first, peek the
    // ClientHello, and dial the upstream by SNI hostname so the
    // exit resolves the name (polluted host DNS / IP-SNI mismatch
    // at the upstream then cannot break TLS). Buffered hello
    // bytes are forwarded verbatim after dialing.
    let ip_target = host.parse::<std::net::IpAddr>().is_ok();
    let sni_peek = is_connect && ip_target && !upstream.is_direct()
        && (port == 443 || port == 8443);
    let mut dial_host = host.clone();
    let mut client_buffered: Vec<u8> = buf[head_end..].to_vec();
    let mut responded_200 = false;
    if sni_peek {
        if write_all_retry(&mut client, CONNECT_OK_RESPONSE).is_err() {
            return;
        }
        responded_200 = true;
        proxy_log(device_dir, &format!(
            "[响应] CONNECT 200 已单独发送 {}字节 hex:{}",
            CONNECT_OK_RESPONSE.len(), hex_dump(CONNECT_OK_RESPONSE, 16)));
        std::thread::sleep(std::time::Duration::from_millis(
            CONNECT_RESPONSE_SETTLE_MS));
        // Accumulate one full TLS record if it is still arriving.
        let _ = client.set_read_timeout(Some(std::time::Duration::from_secs(3)));
        loop {
            let complete = client_buffered.len() >= 5
                && client_buffered[0] == 22
                && client_buffered.len() >= 5 + u16::from_be_bytes(
                    [client_buffered[3], client_buffered[4]]) as usize;
            if complete || client_buffered.len() >= 16389
                || (!client_buffered.is_empty() && client_buffered[0] != 22) {
                break;
            }
            match client.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => client_buffered.extend_from_slice(&chunk[..n]),
                Err(_) => break,
            }
        }
        let _ = client.set_read_timeout(Some(std::time::Duration::from_secs(10)));
        match parse_tls_sni(&client_buffered) {
            Some(sni) => {
                proxy_log(device_dir, &format!(
                    "[SNI重拨] 目标 {}:{} 首包{}字节 hex:{} → 按域名 {}:{} 经上游拨号",
                    host, port, client_buffered.len(),
                    hex_dump(&client_buffered, 16), sni, port));
                dial_host = sni;
            }
            None => {
                proxy_log(device_dir, &format!(
                    "[SNI] 目标 {}:{} 首包{}字节 hex:{} 未识别SNI，按IP拨号",
                    host, port, client_buffered.len(),
                    hex_dump(&client_buffered, 16)));
            }
        }
    }
    let established: Result<(TcpStream, Vec<u8>), ProxyFailure> = if upstream.is_direct() {
        connect_target(&dial_host, port).map(|s| (s, Vec::new()))
    } else if upstream.is_socks5() {
        socks5_connect(upstream, &dial_host, port).map(|s| (s, Vec::new()))
    } else {
        http_connect_upstream(upstream, &dial_host, port)
    };
    let (mut remote, prelude) = match established {
        Ok(v) => {
            proxy_log(device_dir, &format!(
                "[连接成功] {}:{} 经 {} {}:{}", dial_host, port, kind_label,
                upstream.host.trim(), upstream.port));
            note_success(stats, &dial_host, port);
            stats.lock().unwrap().last_status = Some(format!("{} 成功", kind_label));
            *last_error.lock().unwrap() = None;
            v
        }
        Err(e) => {
            proxy_log(device_dir, &format!(
                "[连接失败:{}] 目标 {}:{} — {}", e.code, dial_host, port, e.summary));
            {
                let mut st = stats.lock().unwrap();
                st.failed_count += 1;
                st.last_status = Some(e.code.to_string());
            }
            *last_error.lock().unwrap() = Some(e.summary.clone());
            if !responded_200 {
                let _ = client.write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
            return;
        }
    };
    let mut initial_up = 0u64;
    let mut initial_down = 0u64;
    if is_connect {
        if !responded_200 {
            if write_all_retry(&mut client, CONNECT_OK_RESPONSE).is_err() {
                return;
            }
            proxy_log(device_dir, &format!(
                "[响应] CONNECT 200 已单独发送 {}字节 hex:{}",
                CONNECT_OK_RESPONSE.len(), hex_dump(CONNECT_OK_RESPONSE, 16)));
            // beta.156 anti-coalesce: see CONNECT_RESPONSE_SETTLE_MS.
            std::thread::sleep(std::time::Duration::from_millis(
                CONNECT_RESPONSE_SETTLE_MS));
        }
        if !prelude.is_empty() {
            proxy_log(device_dir, &format!(
                "[首包下行] {}:{} {}字节 hex:{}",
                dial_host, port, prelude.len(), hex_dump(&prelude, 32)));
            if write_all_retry(&mut client, &prelude).is_err() { return; }
            initial_down += prelude.len() as u64;
        }
        if !client_buffered.is_empty() {
            proxy_log(device_dir, &format!(
                "[首包上行] {}:{} {}字节 hex:{}",
                dial_host, port, client_buffered.len(),
                hex_dump(&client_buffered, 32)));
            if write_all_retry(&mut remote, &client_buffered).is_err() { return; }
            initial_up += client_buffered.len() as u64;
        }
    } else {
        if write_all_retry(&mut remote, rewritten.as_bytes()).is_err() {
            return;
        }
        initial_up += rewritten.len() as u64;
        if !client_buffered.is_empty() {
            if write_all_retry(&mut remote, &client_buffered).is_err() { return; }
            initial_up += client_buffered.len() as u64;
        }
        if !prelude.is_empty() {
            if write_all_retry(&mut client, &prelude).is_err() { return; }
            initial_down += prelude.len() as u64;
        }
    }
    let _ = client.set_nonblocking(false);
    let _ = client.set_read_timeout(None);
    let _ = client.set_write_timeout(None);
    // First-chunk hex only for CONNECT tunnels (TLS bytes);
    // plain HTTP relay bytes may carry cookies, lengths only.
    let diag = if is_connect {
        device_dir.map(|d| (d.to_path_buf(), format!("{}:{}", dial_host, port)))
    } else { None };
    let (up, down) = relay_diag(client, remote, diag);
    let (up, down) = (up + initial_up, down + initial_down);
    {
        let mut st = stats.lock().unwrap();
        st.bytes_up += up;
        st.bytes_down += down;
    }
    proxy_log(device_dir, &format!(
        "[连接关闭] {}:{} 上行 {} 字节 下行 {} 字节", dial_host, port, up, down));
}

// ── 「测试代理」: host-side upstream test ──
//
// Probe target: a fixed, well-known anycast endpoint that echoes
// the caller's public IP over plain HTTP (api.ipify.org:80). It is
// only ever contacted *through* the configured proxy (never
// directly), so the test reveals nothing to it beyond what using
// the proxy already would, and the returned exit IP proves the
// whole chain (handshake + auth + CONNECT + data) works. Plain
// HTTP (not HTTPS) keeps the probe dependency-free (no TLS stack);
// the request carries no credentials or identifiers.
pub const PROBE_HOST: &str = "api.ipify.org";
pub const PROBE_PORT: u16 = 80;

#[derive(Debug, Clone, serde::Serialize)]
pub struct ProxyTestResult {
    pub ok: bool,
    pub code: String,
    pub summary: String,
    pub exit_ip: Option<String>,
    pub elapsed_ms: u64,
}

fn probe_http_get(stream: &mut TcpStream, prelude: &[u8]) -> Result<String, ProxyFailure> {
    let req = format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nUser-Agent: LaiyuPhone-proxy-test\r\nConnection: close\r\n\r\n",
        PROBE_HOST
    );
    stream.write_all(req.as_bytes()).map_err(|e| {
        ProxyFailure::new("probe_io", format!("经代理发送测试请求失败：{}", e))
    })?;
    // beta.155: bytes already read past the CONNECT head are the
    // start of this response; dropping them corrupted the probe.
    let mut resp = prelude.to_vec();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                resp.extend_from_slice(&buf[..n]);
                if resp.len() > 65536 {
                    break;
                }
            }
            Err(e) => {
                return Err(ProxyFailure::new(
                    "probe_io",
                    format!("经代理读取测试响应失败：{}", e),
                ))
            }
        }
    }
    let text = String::from_utf8_lossy(&resp).to_string();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("").trim().to_string();
    if body.parse::<std::net::IpAddr>().is_ok() {
        Ok(body)
    } else {
        Err(ProxyFailure::new(
            "probe_bad_response",
            format!(
                "代理已连通，但测试响应不是出口 IP（收到：{}）",
                body.chars().take(80).collect::<String>()
            ),
        ))
    }
}

/// Test an HTTP proxy from the host: CONNECT to the probe target
/// (with Proxy-Authorization when credentials are set), then the
/// exit-IP GET through the tunnel.
fn test_http_proxy(cfg: &ProxyConfig) -> Result<String, ProxyFailure> {
    let (mut stream, prelude) = http_connect_upstream(cfg, PROBE_HOST, PROBE_PORT)?;
    let _ = stream.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
    probe_http_get(&mut stream, &prelude)
}

/// Minimal base64 (Proxy-Authorization), dependency-free.
pub fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        out.push(TABLE[(b[0] >> 2) as usize] as char);
        out.push(TABLE[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Host-side test of the configured upstream (SOCKS5 handshake +
/// auth + CONNECT, or HTTP CONNECT), ending with an exit-IP fetch
/// through the proxy only. Works before saving and while the phone
/// is stopped; never logs credentials.
pub fn test_proxy(cfg: &ProxyConfig) -> ProxyTestResult {
    let started = std::time::Instant::now();
    let result = if cfg.is_socks5() {
        socks5_connect(cfg, PROBE_HOST, PROBE_PORT).and_then(|mut s| {
            let _ = s.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
            let _ = s.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
            probe_http_get(&mut s, &[])
        })
    } else {
        test_http_proxy(cfg)
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match result {
        Ok(ip) => ProxyTestResult {
            ok: true,
            code: "ok".into(),
            summary: format!(
                "代理可用 ✓（{} {}:{}，出口 IP {}，耗时 {} ms）",
                if cfg.is_socks5() { "SOCKS5" } else { "HTTP" },
                cfg.host.trim(),
                cfg.port,
                ip,
                elapsed_ms
            ),
            exit_ip: Some(ip),
            elapsed_ms,
        },
        Err(e) => ProxyTestResult {
            ok: false,
            code: e.code.to_string(),
            summary: format!("代理测试失败：{}", e.summary),
            exit_ip: None,
            elapsed_ms,
        },
    }
}

/// beta.154 self-test through the RUNNING local forwarder,
/// simulating exactly what the phone does: CONNECT to the probe
/// host via 127.0.0.1:<forwarder port>, then the exit-IP GET
/// through the tunnel. Proves phone-side routing + upstream in
/// one shot (host test alone proved neither).
/// Minimal TLS 1.2 ClientHello with SNI (beta.155 self-test).
/// Dependency-free: enough for a real server to answer with a
/// ServerHello record, proving TLS bytes survive the forwarder +
/// upstream tunnel intact (beta.154: plain HTTP worked, Chrome
/// TLS died with ERR_SSL_PROTOCOL_ERROR).
fn tls_client_hello(host: &str) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&[0x03, 0x03]); // client version
    body.extend_from_slice(&[0x4c; 32]); // random (fixed, probe only)
    body.push(0); // session id
    let ciphers: [u16; 4] = [0xc02f, 0xc030, 0x009e, 0x002f];
    body.extend_from_slice(&((ciphers.len() * 2) as u16).to_be_bytes());
    for c in ciphers { body.extend_from_slice(&c.to_be_bytes()); }
    body.extend_from_slice(&[1, 0]); // compression: null
    // Extensions: SNI + signature_algorithms + supported_groups
    let mut ext = Vec::new();
    let mut sni = Vec::new();
    sni.extend_from_slice(&((host.len() + 3) as u16).to_be_bytes());
    sni.push(0);
    sni.extend_from_slice(&(host.len() as u16).to_be_bytes());
    sni.extend_from_slice(host.as_bytes());
    ext.extend_from_slice(&0u16.to_be_bytes());
    ext.extend_from_slice(&(sni.len() as u16).to_be_bytes());
    ext.extend_from_slice(&sni);
    let sigalgs: [u16; 4] = [0x0403, 0x0804, 0x0401, 0x0503];
    ext.extend_from_slice(&13u16.to_be_bytes());
    ext.extend_from_slice(&((sigalgs.len() * 2 + 2) as u16).to_be_bytes());
    ext.extend_from_slice(&((sigalgs.len() * 2) as u16).to_be_bytes());
    for a in sigalgs { ext.extend_from_slice(&a.to_be_bytes()); }
    ext.extend_from_slice(&10u16.to_be_bytes());
    ext.extend_from_slice(&6u16.to_be_bytes());
    ext.extend_from_slice(&4u16.to_be_bytes());
    ext.extend_from_slice(&23u16.to_be_bytes());
    ext.extend_from_slice(&24u16.to_be_bytes());
    body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
    body.extend_from_slice(&ext);
    let mut hs = vec![1u8];
    hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    hs.extend_from_slice(&body);
    let mut rec = vec![22u8, 0x03, 0x01];
    rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
    rec.extend_from_slice(&hs);
    rec
}

/// Validate a ServerHello TLS record prefix: handshake record
/// (22), sane length, handshake type ServerHello (2), and the
/// full record present. Returns record length when complete.
fn check_server_hello(buf: &[u8]) -> Option<usize> {
    if buf.len() < 6 || buf[0] != 22 || buf[5] != 2 {
        return None;
    }
    let len = u16::from_be_bytes([buf[3], buf[4]]) as usize;
    if len == 0 || len > 18432 {
        return None;
    }
    if buf.len() < 5 + len {
        return None;
    }
    Some(5 + len)
}

/// TLS stage of the forwarder self-test: CONNECT via the local
/// forwarder to PROBE_HOST:443 exactly like the phone, send a
/// ClientHello, require a complete ServerHello record back.
fn tls_probe_through_forwarder(port: u16) -> Result<usize, ProxyFailure> {
    let mut stream = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        UPSTREAM_CONNECT_TIMEOUT,
    ).map_err(|e| ProxyFailure::new("forwarder_connect",
        format!("连不上本地转发器 127.0.0.1:{}：{}", port, e)))?;
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
    // beta.156: pipeline CONNECT + ClientHello in ONE write,
    // exactly like the emulator (guest hello queued behind
    // CONNECT); a forwarder that drops pipelined bytes or
    // coalesces the 200 with the ServerHello fails here.
    let mut first_write = format!(
        "CONNECT {h}:443 HTTP/1.1\r\nHost: {h}:443\r\n\r\n", h = PROBE_HOST)
        .into_bytes();
    first_write.extend_from_slice(&tls_client_hello(PROBE_HOST));
    stream.write_all(&first_write)
        .map_err(|e| ProxyFailure::new("forwarder_io",
            format!("向本地转发器发送 CONNECT 失败：{}", e)))?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(end) = head_end(&buf) { break end; }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(ProxyFailure::new("forwarder_reset",
                "本地转发器无响应就断开了连接".into())),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(ProxyFailure::new("forwarder_io",
                format!("读取本地转发器响应失败：{}", e))),
        }
        if buf.len() > 65536 {
            return Err(ProxyFailure::new("forwarder_io", "本地转发器响应头过大".into()));
        }
    };
    let status: u32 = String::from_utf8_lossy(&buf[..head_end])
        .split_whitespace().nth(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    if !(200..=299).contains(&status) {
        return Err(ProxyFailure::new("forwarder_status",
            format!("本地转发器 CONNECT {}:443 返回状态码 {}", PROBE_HOST, status)));
    }
    // Any bytes past the head are already tunnel bytes.
    let mut hello_buf = buf[head_end..].to_vec();
    loop {
        if let Some(n) = check_server_hello(&hello_buf) {
            return Ok(n);
        }
        if hello_buf.len() > 65536 {
            return Err(ProxyFailure::new("tls_probe",
                "TLS 探针收到的数据不是完整 ServerHello（隧道字节可能损坏）".into()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(ProxyFailure::new("tls_probe",
                format!("TLS 探针连接被关闭，只收到 {} 字节（ServerHello 不完整，隧道字节可能被截断）",
                    hello_buf.len()))),
            Ok(n) => hello_buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(ProxyFailure::new("tls_probe",
                format!("TLS 探针读取 ServerHello 失败：{}（已收到 {} 字节）", e, hello_buf.len()))),
        }
    }
}

pub fn self_test_through_forwarder(device_id: &str) -> ProxyTestResult {
    let started = std::time::Instant::now();
    let done = |ok: bool, code: &str, summary: String, ip: Option<String>| ProxyTestResult {
        ok, code: code.into(), summary, exit_ip: ip,
        elapsed_ms: started.elapsed().as_millis() as u64,
    };
    let (running, port, _, _, _, _) = forwarder_status(device_id);
    let Some(port) = port.filter(|_| running) else {
        return done(false, "forwarder_down",
            "本地转发器自测失败：转发器没有运行（保存配置后会自动启动；仍未运行请看 proxy.log）".into(), None);
    };
    let result = (|| -> Result<String, ProxyFailure> {
        let mut stream = TcpStream::connect_timeout(
            &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
            UPSTREAM_CONNECT_TIMEOUT,
        ).map_err(|e| ProxyFailure::new("forwarder_connect",
            format!("连不上本地转发器 127.0.0.1:{}：{}", port, e)))?;
        let _ = stream.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
        stream.write_all(format!(
            "CONNECT {h}:{p} HTTP/1.1\r\nHost: {h}:{p}\r\n\r\n",
            h = PROBE_HOST, p = PROBE_PORT).as_bytes())
            .map_err(|e| ProxyFailure::new("forwarder_io",
                format!("向本地转发器发送 CONNECT 失败：{}", e)))?;
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") { break pos + 4; }
            match stream.read(&mut chunk) {
                Ok(0) => return Err(ProxyFailure::new("forwarder_reset",
                    "本地转发器无响应就断开了连接（手机看到的 ERR_CONNECTION_RESET 即此类）".into())),
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(e) => return Err(ProxyFailure::new("forwarder_io",
                    format!("读取本地转发器响应失败：{}", e))),
            }
            if buf.len() > 65536 {
                return Err(ProxyFailure::new("forwarder_io", "本地转发器响应头过大".into()));
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let status: u32 = head.split_whitespace().nth(1)
            .and_then(|x| x.parse().ok()).unwrap_or(0);
        if !(200..=299).contains(&status) {
            return Err(ProxyFailure::new("forwarder_status",
                format!("本地转发器 CONNECT 返回状态码 {}（上游失败原因见代理卡最近错误/proxy.log）", status)));
        }
        probe_http_get(&mut stream, &buf[head_end..])
    })();
    match result {
        Ok(ip) => {
            // beta.155: plain-HTTP success is not enough (that is
            // exactly what passed while Chrome TLS failed). Also
            // prove a real TLS handshake survives the tunnel.
            match tls_probe_through_forwarder(port) {
                Ok(n) => done(true, "ok", format!(
                    "经本地转发器自测可用 ✓（模拟手机流水线 CONNECT+ClientHello，出口 IP {}，TLS 握手 ServerHello {} 字节完整，耗时 {} ms）",
                    ip, n, started.elapsed().as_millis()), Some(ip)),
                Err(e) => done(false, "tls_probe", format!(
                    "经本地转发器自测：普通 HTTP 可用（出口 IP {}），但 TLS 握手探针失败：{}。手机 Chrome 打开 HTTPS 站点可能报 ERR_SSL_PROTOCOL_ERROR，请把代理卡片截图发回。",
                    ip, e.summary), Some(ip)),
            }
        }
        Err(e) => done(false, e.code, format!("经本地转发器自测失败：{}", e.summary), None),
    }
}

/// End index (exclusive) of an HTTP head: earliest of CRLFCRLF /
/// LFLF. beta.155: picking CRLFCRLF when an earlier LFLF already
/// ended the head would splice header bytes into the tunnel
/// prelude delivered to the phone (TLS sees garbage).
fn head_end(buf: &[u8]) -> Option<usize> {
    let crlf = find_subslice(buf, b"\r\n\r\n").map(|i| i + 4);
    let lf = find_subslice(buf, b"\n\n").map(|i| i + 2);
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

/// write_all that treats WouldBlock/TimedOut/Interrupted as
/// "try again", never as a reason to drop bytes. beta.155: on
/// Windows a tunnel socket can end up nonblocking (listener
/// inheritance on accept, connect_timeout's internal nonblocking
/// connect); std io::copy then returns WouldBlock as an error and
/// the old relay shut the direction down mid-record — plain HTTP
/// (one small segment) survived, a multi-segment TLS handshake
/// was truncated and Chrome reported ERR_SSL_PROTOCOL_ERROR.
fn write_all_retry(stream: &mut TcpStream, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero, "write zero")),
            Ok(n) => data = &data[n..],
            Err(e) if matches!(e.kind(),
                std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::Interrupted) => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// One relay direction. Returns bytes copied. EOF half-closes the
/// peer's write side only (the reverse direction keeps flowing
/// until its own EOF — a phone that half-closes after its request
/// must still receive the full response). A hard error shuts both
/// sockets down so the sibling thread cannot hang forever.
fn relay_direction(
    mut from: TcpStream,
    mut to: TcpStream,
    peer_kill: TcpStream,
    self_kill: TcpStream,
    diag: Option<(PathBuf, String, &'static str)>,
) -> u64 {
    let mut buf = [0u8; 32768];
    let mut total = 0u64;
    loop {
        match from.read(&mut buf) {
            Ok(0) => {
                let _ = to.shutdown(std::net::Shutdown::Write);
                return total;
            }
            Ok(n) => {
                if total == 0 {
                    if let Some((dir, label, dir_label)) = &diag {
                        proxy_log(Some(dir), &format!(
                            "[首包{}] {} {}字节 hex:{}",
                            dir_label, label, n, hex_dump(&buf[..n], 32)));
                    }
                }
                if write_all_retry(&mut to, &buf[..n]).is_err() {
                    let _ = peer_kill.shutdown(std::net::Shutdown::Both);
                    let _ = self_kill.shutdown(std::net::Shutdown::Both);
                    return total;
                }
                total += n as u64;
            }
            Err(e) if matches!(e.kind(),
                std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::Interrupted) => {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(_) => {
                let _ = peer_kill.shutdown(std::net::Shutdown::Both);
                let _ = self_kill.shutdown(std::net::Shutdown::Both);
                return total;
            }
        }
    }
}

/// Bidirectional tunnel relay. beta.155 integrity rules:
/// both sockets forced blocking with timeouts cleared at entry
/// (whatever mode they arrived in), WouldBlock retried in both
/// directions, half-close propagated per-direction, hard errors
/// tear down both sides. Returns (a->b bytes, b->a bytes).
fn relay(a: TcpStream, b: TcpStream) -> (u64, u64) {
    relay_diag(a, b, None)
}

fn relay_diag(a: TcpStream, b: TcpStream,
              diag: Option<(PathBuf, String)>) -> (u64, u64) {
    for s in [&a, &b] {
        let _ = s.set_nonblocking(false);
        let _ = s.set_read_timeout(None);
        let _ = s.set_write_timeout(None);
        let _ = s.set_nodelay(true);
    }
    let (Ok(a_read), Ok(b_write), Ok(a_kill), Ok(b_kill)) =
        (a.try_clone(), b.try_clone(), a.try_clone(), b.try_clone())
    else { return (0, 0) };
    let diag_up = diag.clone().map(|(d, l)| (d, l, "上行"));
    let t = std::thread::spawn(move || {
        relay_direction(a_read, b_write, b_kill, a_kill, diag_up)
    });
    let (Ok(b_kill2), Ok(a_kill2)) = (b.try_clone(), a.try_clone())
    else { return (0, 0) };
    let diag_down = diag.map(|(d, l)| (d, l, "下行"));
    let down = relay_direction(b, a, a_kill2, b_kill2, diag_down);
    let up = t.join().unwrap_or(0);
    (up, down)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_proxy_rejects_bad_input() {
        assert!(validate_proxy("10.0.2.2", 8080).is_ok());
        assert!(validate_proxy("proxy.example.com", 3128).is_ok());
        assert!(validate_proxy("", 8080).is_err());
        assert!(validate_proxy("http://10.0.2.2", 8080).is_err());
        assert!(validate_proxy("10.0.2.2; rm -rf /", 8080).is_err());
        assert!(validate_proxy("10.0.2.2", 0).is_err());
    }

    #[test]
    fn proxy_commands_and_readback() {
        assert_eq!(
            proxy_apply_command("10.0.2.2", 8080),
            "settings put global http_proxy 10.0.2.2:8080"
        );
        assert!(proxy_readback_ok(Some("10.0.2.2:8080"), "10.0.2.2:8080\n"));
        assert!(!proxy_readback_ok(Some("10.0.2.2:8080"), "null\n"));
        assert!(!proxy_readback_ok(Some("10.0.2.2:8080"), "10.0.2.2:9999"));
        assert!(proxy_readback_ok(None, ":0\n"));
        assert!(proxy_readback_ok(None, "null"));
        assert!(!proxy_readback_ok(None, "10.0.2.2:8080"));
    }

    #[test]
    fn proxy_store_persists_disabled_config() {
        let dir = std::env::temp_dir().join(format!("laiyu-proxy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("proxies.json");
        let store = ProxyStore::new(path.clone());
        // Saved while stopped, enabled: must survive a reload so the
        // next start can auto-apply it.
        store.set("phone1", ProxyConfig { host: "10.0.2.2".into(), port: 8080, enabled: true, kind: "http".into(), username: None, password: None });
        let reloaded = ProxyStore::new(path.clone());
        let cfg = reloaded.get("phone1").unwrap();
        assert!(cfg.enabled && cfg.host == "10.0.2.2" && cfg.port == 8080);
        // Disabling keeps host/port for next time.
        reloaded.set("phone1", ProxyConfig { enabled: false, ..cfg });
        let cfg = ProxyStore::new(path).get("phone1").unwrap();
        assert!(!cfg.enabled && cfg.port == 8080);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_proxy_url_never_carries_credentials() {
        let cfg = |u: Option<&str>, p: Option<&str>, enabled: bool| ProxyConfig {
            host: "10.0.2.2".into(), port: 8080, enabled, kind: "http".into(),
            username: u.map(|s| s.to_string()), password: p.map(|s| s.to_string()),
        };
        // beta.153: direct URL never used, with or without auth.
        assert_eq!(http_proxy_url(&cfg(None, None, true)), None);
        assert_eq!(http_proxy_url(&cfg(Some("alice"), Some("secret"), true)), None);
        assert_eq!(http_proxy_url(&cfg(Some("alice"), Some("secret"), false)), None);
        let d = cfg(Some("alice"), Some("secret"), true).display();
        assert!(d.contains("alice") && !d.contains("secret"), "{}", d);
        assert!(cfg(Some("alice"), Some("secret"), true).sanitized().password.is_none());
        // percent_encode still correct for any future URL use.
        assert_eq!(percent_encode("a@b:c"), "a%40b%3Ac");
    }

    #[test]
    fn parse_proxy_request_connect_and_absolute() {
        let (is_connect, host, port, _) =
            parse_proxy_request("CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").unwrap();
        assert!(is_connect && host == "example.com" && port == 443);
        let (is_connect, host, port, rewritten) = parse_proxy_request(
            "GET http://example.com:8080/path?q=1 HTTP/1.1\r\nHost: example.com:8080\r\nProxy-Connection: keep-alive\r\n\r\n",
        ).unwrap();
        assert!(!is_connect && host == "example.com" && port == 8080);
        assert!(rewritten.starts_with("GET /path?q=1 HTTP/1.1\r\n"), "{}", rewritten);
        assert!(!rewritten.to_ascii_lowercase().contains("proxy-connection"));
        assert!(parse_proxy_request("garbage").is_none());
    }

    #[test]
    fn socks5_connect_auth_handshake_against_fake_server() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // Credentials configured -> only user/pass auth offered.
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 1, 2]);
            s.write_all(&[5, 2]).unwrap();
            // RFC1929 auth: ver, ulen, user, plen, pass
            let mut head = [0u8; 2];
            s.read_exact(&mut head).unwrap();
            assert_eq!(head, [1, 5]);
            let mut user = [0u8; 5];
            s.read_exact(&mut user).unwrap();
            assert_eq!(&user, b"alice");
            let mut plen = [0u8; 1];
            s.read_exact(&mut plen).unwrap();
            let mut pass = vec![0u8; plen[0] as usize];
            s.read_exact(&mut pass).unwrap();
            assert_eq!(&pass, b"s3cret");
            s.write_all(&[1, 0]).unwrap();
            // CONNECT example.com:443, ATYP=domain
            let mut req = [0u8; 5];
            s.read_exact(&mut req).unwrap();
            assert_eq!(req, [5, 1, 0, 3, 11]);
            let mut domain = [0u8; 11];
            s.read_exact(&mut domain).unwrap();
            assert_eq!(&domain, b"example.com");
            let mut port = [0u8; 2];
            s.read_exact(&mut port).unwrap();
            assert_eq!(u16::from_be_bytes(port), 443);
            // Success reply, bound 127.0.0.1:0
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            // Echo one byte back through the tunnel.
            let mut b = [0u8; 1];
            s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let cfg = ProxyConfig {
            host: "127.0.0.1".into(), port: addr.port(), enabled: true,
            kind: "socks5".into(),
            username: Some("alice".into()), password: Some("s3cret".into()),
        };
        let mut stream = socks5_connect(&cfg, "example.com", 443).unwrap();
        stream.write_all(&[0x42]).unwrap();
        let mut b = [0u8; 1];
        stream.read_exact(&mut b).unwrap();
        assert_eq!(b, [0x42]);
        server.join().unwrap();
        // SOCKS5 config: no direct http url; display masks password.
        assert_eq!(http_proxy_url(&cfg), None);
        assert!(cfg.display().contains("SOCKS5") && !cfg.display().contains("s3cret"));
    }

    fn fake_socks5_cfg(port: u16) -> ProxyConfig {
        ProxyConfig {
            host: "127.0.0.1".into(), port, enabled: true,
            kind: "socks5".into(), username: None, password: None,
        }
    }

    #[test]
    fn socks5_ip_literal_uses_atyp1_and_rep_is_classified() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 1, 0]);
            s.write_all(&[5, 0]).unwrap();
            let mut req = [0u8; 10];
            s.read_exact(&mut req).unwrap();
            // CONNECT 203.0.113.7:443 with ATYP=1
            assert_eq!(req, [5, 1, 0, 1, 203, 0, 113, 7, 0x01, 0xbb]);
            // REP=5 connection refused
            s.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
        });
        let err = socks5_connect(&fake_socks5_cfg(addr.port()), "203.0.113.7", 443).unwrap_err();
        assert_eq!(err.code, "rep");
        assert!(err.summary.contains("REP=5") && err.summary.contains("目标拒绝连接"), "{}", err.summary);
        server.join().unwrap();
    }

    #[test]
    fn socks5_auth_rejected_and_http_on_socks5_port_classified() {
        use std::io::{Read, Write};
        // Auth rejected.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            s.write_all(&[5, 2]).unwrap();
            let mut head = [0u8; 2];
            s.read_exact(&mut head).unwrap();
            let mut rest = vec![0u8; head[1] as usize + 1];
            s.read_exact(&mut rest).unwrap();
            let plen = *rest.last().unwrap() as usize;
            let mut pass = vec![0u8; plen];
            s.read_exact(&mut pass).unwrap();
            s.write_all(&[1, 1]).unwrap(); // auth failure
        });
        let mut cfg = fake_socks5_cfg(addr.port());
        cfg.username = Some("alice".into());
        cfg.password = Some("wrong".into());
        let err = socks5_connect(&cfg, "example.com", 443).unwrap_err();
        assert_eq!(err.code, "auth_rejected");
        assert!(!err.summary.contains("wrong"), "credentials never in errors");
        server.join().unwrap();

        // Plaintext HTTP proxy on a SOCKS5 port.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 3];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let err = socks5_connect(&fake_socks5_cfg(addr.port()), "example.com", 443).unwrap_err();
        assert_eq!(err.code, "protocol_mismatch");
        assert!(err.summary.contains("该端口可能是 HTTP 代理，请改选 HTTP/HTTPS 类型"), "{}", err.summary);
        server.join().unwrap();
    }

    #[test]
    fn test_proxy_socks5_and_http_against_fake_upstreams() {
        use std::io::{Read, Write};
        // Fake SOCKS5 upstream that tunnels to a canned exit-IP reply.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut head = [0u8; 5];
            s.read_exact(&mut head).unwrap();
            assert_eq!(head[3], 3); // domain ATYP for probe host
            let mut rest = vec![0u8; head[4] as usize + 2];
            s.read_exact(&mut rest).unwrap();
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            let mut req = [0u8; 1024];
            let _ = s.read(&mut req);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n203.0.113.9").unwrap();
        });
        let r = test_proxy(&fake_socks5_cfg(addr.port()));
        assert!(r.ok, "{}", r.summary);
        assert_eq!(r.exit_ip.as_deref(), Some("203.0.113.9"));
        server.join().unwrap();

        // Fake HTTP proxy: CONNECT + 407 without auth.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            assert!(req.starts_with("CONNECT api.ipify.org:80"), "{}", req);
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let cfg = ProxyConfig { kind: "http".into(), ..fake_socks5_cfg(addr.port()) };
        let r = test_proxy(&cfg);
        assert!(!r.ok && r.code == "auth_rejected", "{}", r.summary);
        server.join().unwrap();

        // Dead upstream: classified connect failure, fast.
        let r = test_proxy(&fake_socks5_cfg(1));
        assert!(!r.ok && r.code == "upstream_connect", "{}", r.summary);
        assert_eq!(base64_encode(b"alice:s3cret"), "YWxpY2U6czNjcmV0");
    }

    #[test]
    fn forwarder_logs_classified_failure_without_credentials() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("laiyu-fwd-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Upstream port 1 = dead; forwarder must 502 fast and log it.
        let mut cfg = fake_socks5_cfg(1);
        cfg.username = Some("alice".into());
        cfg.password = Some("s3cret".into());
        let port = ensure_forwarder("fwdtest", &cfg, Some(&dir)).unwrap();
        let (running, fport, _, upstream, _, _) = forwarder_status("fwdtest");
        assert!(running && fport == Some(port));
        assert_eq!(upstream.as_deref(), Some("127.0.0.1:1"));
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        client.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("502"), "{}", resp);
        stop_forwarder("fwdtest");
        assert!(!forwarder_status("fwdtest").0);
        let log = std::fs::read_to_string(dir.join(PROXY_LOG_NAME)).unwrap();
        assert!(log.contains("转发器启动") && log.contains("127.0.0.1:1"), "{}", log);
        assert!(log.contains("连接失败:upstream_connect"), "{}", log);
        assert!(!log.contains("s3cret"), "password must never be logged: {}", log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recover_dead_forwarder_rebinds_same_port() {
        let dir = std::env::temp_dir().join(format!("laiyu-fwd-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = fake_socks5_cfg(1080);
        let port = ensure_forwarder("rectest", &cfg, Some(&dir)).unwrap();
        // Healthy: no warning.
        assert!(recover_forwarder_if_dead("rectest", Some(&cfg), &dir).is_none());
        // Simulate LaiyuPhone restart: registry entry gone.
        stop_forwarder("rectest");
        assert_eq!(last_forwarder_port(&dir), Some(port));
        let warning = recover_forwarder_if_dead("rectest", Some(&cfg), &dir).unwrap();
        assert!(warning.contains("自动恢复"), "{}", warning);
        let (running, fport, _, _, _, _) = forwarder_status("rectest");
        assert!(running && fport == Some(port), "same port rebound");
        stop_forwarder("rectest");
        let _ = std::fs::remove_dir_all(&dir);
    }
    fn fake_http_cfg(port: u16) -> ProxyConfig {
        ProxyConfig { host: "127.0.0.1".into(), port, enabled: true,
            kind: "http".into(), username: Some("alice".into()),
            password: Some("s3cret".into()) }
    }

    fn read_head(s: &mut std::net::TcpStream) -> String {
        use std::io::Read;
        let mut buf = Vec::new(); let mut chunk = [0u8; 4096];
        loop {
            if find_subslice(&buf, b"\r\n\r\n").is_some() { break; }
            let n = s.read(&mut chunk).unwrap();
            assert!(n > 0, "eof reading head");
            buf.extend_from_slice(&chunk[..n]);
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn launch_url_auth_http_is_local_forwarder_no_creds() {
        let cfg = fake_http_cfg(18080);
        let url = launch_proxy_url("launchtest", Some(&cfg), None).unwrap();
        assert!(url.starts_with("http://127.0.0.1:"), "{}", url);
        assert!(!url.contains("alice") && !url.contains("s3cret"), "{}", url);
        let (running, fport, _, upstream, count, _) = forwarder_status("launchtest");
        assert!(running && url.ends_with(&fport.unwrap().to_string()));
        assert_eq!(upstream.as_deref(), Some("127.0.0.1:18080"));
        assert_eq!(count, 0);
        stop_forwarder("launchtest");
        // Disabled -> none.
        let mut off = cfg.clone(); off.enabled = false;
        assert_eq!(launch_proxy_url("launchtest", Some(&off), None), None);
    }

    #[test]
    fn forwarder_http_connect_sends_proxy_authorization() {
        use std::io::{Read, Write};
        // Fake authenticated HTTP upstream.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT example.com:443"), "{}", head);
            assert!(head.contains(&format!("Proxy-Authorization: Basic {}", base64_encode(b"alice:s3cret"))),
                "auth header missing: {}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let mut b = [0u8; 1]; s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let port = ensure_forwarder("httpfwd", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        client.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").unwrap();
        let resp = read_head(&mut client);
        assert!(resp.contains("200"), "{}", resp);
        client.write_all(&[0x42]).unwrap();
        let mut b = [0u8; 1]; client.read_exact(&mut b).unwrap();
        assert_eq!(b, [0x42]);
        server.join().unwrap();
        let (_, _, err, _, count, last) = forwarder_status("httpfwd");
        assert_eq!(count, 1);
        assert_eq!(last.as_deref(), Some("example.com:443"));
        assert!(err.is_none());
        stop_forwarder("httpfwd");
    }

    #[test]
    fn forwarder_http_407_classified_and_plain_http_forwarded() {
        use std::io::{Read, Write};
        // 407 upstream.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_head(&mut s);
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nContent-Length: 0\r\n\r\n").unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let err = http_connect_upstream(&cfg, "example.com", 443).unwrap_err();
        assert_eq!(err.code, "auth_rejected");
        assert!(err.summary.contains("407") && !err.summary.contains("s3cret"), "{}", err.summary);
        server.join().unwrap();

        // beta.154: plain HTTP rides a CONNECT tunnel (auth on
        // CONNECT), then origin-form inside the tunnel.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT example.com:80"), "{}", head);
            assert!(head.contains("Proxy-Authorization: Basic "), "{}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let inner = read_head(&mut s);
            assert!(inner.starts_with("GET /path HTTP/1.1"), "{}", inner);
            assert!(!inner.to_ascii_lowercase().contains("proxy-"), "{}", inner);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let port = ensure_forwarder("httpplain", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        client.write_all(b"GET http://example.com/path HTTP/1.1\r\nHost: example.com\r\nProxy-Connection: keep-alive\r\n\r\n").unwrap();
        let mut resp = String::new();
        client.read_to_string(&mut resp).unwrap();
        assert!(resp.contains("200 OK") && resp.ends_with("ok"), "{}", resp);
        server.join().unwrap();
        let (_, _, _, _, count, last) = forwarder_status("httpplain");
        assert_eq!(count, 1);
        assert_eq!(last.as_deref(), Some("example.com:80"));
        stop_forwarder("httpplain");
    }

    #[test]
    fn http_407_challenge_retry_same_connection() {
        use std::io::{Read, Write};
        // Upstream challenges first (407 + body), accepts the
        // authenticated CONNECT retry on the same connection.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT example.com:443"), "{}", head);
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"proxy\"\r\nContent-Length: 4\r\n\r\ndeny").unwrap();
            let retry = read_head(&mut s);
            assert!(retry.starts_with("CONNECT example.com:443"), "{}", retry);
            assert!(retry.contains(&format!("Proxy-Authorization: Basic {}",
                base64_encode(b"alice:s3cret"))), "{}", retry);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let mut b = [0u8; 1]; s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let (mut stream, _) = http_connect_upstream(&cfg, "example.com", 443).unwrap();
        stream.write_all(&[0x42]).unwrap();
        let mut b = [0u8; 1]; stream.read_exact(&mut b).unwrap();
        assert_eq!(b, [0x42]);
        server.join().unwrap();
    }

    #[test]
    fn hot_start_after_close_reenable_and_direct_mode() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("laiyu-hot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Phone launched WITH forwarder on port P (HTTP config).
        let http_cfg = fake_http_cfg(18080);
        let url = launch_proxy_url("hottest", Some(&http_cfg), Some(&dir)).unwrap();
        let launch_port: u16 = url.rsplit(':').next().unwrap().parse().unwrap();
        assert_eq!(launch_proxy_port("hottest", Some(&dir)), Some(Some(launch_port)));
        // User closes proxy to edit (forwarder stops), switches to
        // SOCKS5, re-enables while phone runs: hot start must
        // rebind the SAME launch port, no phone restart.
        stop_forwarder("hottest");
        assert!(!forwarder_status("hottest").0);
        let socks_cfg = fake_socks5_cfg(443);
        assert!(forwarder_needs_restart("hottest", &socks_cfg));
        let (port, mode) = hot_start_forwarder("hottest", &socks_cfg, Some(&dir)).unwrap();
        assert_eq!(port, launch_port);
        assert_eq!(mode, "launch_port");
        assert!(forwarder_status("hottest").0);
        // Healthy matching forwarder is reused, not restarted.
        let (port2, mode2) = hot_start_forwarder("hottest", &socks_cfg, Some(&dir)).unwrap();
        assert_eq!((port2, mode2), (launch_port, "already"));
        // Disable while running: direct mode on the same port,
        // phone traffic flows direct through the forwarder.
        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let taddr = target.local_addr().unwrap();
        let tserver = std::thread::spawn(move || {
            let (mut s, _) = target.accept().unwrap();
            let mut b = [0u8; 1]; s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let direct = ProxyConfig::direct();
        let (port3, _) = hot_start_forwarder("hottest", &direct, Some(&dir)).unwrap();
        assert_eq!(port3, launch_port);
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port3)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        client.write_all(format!("CONNECT 127.0.0.1:{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            taddr.port(), taddr.port()).as_bytes()).unwrap();
        let resp = read_head(&mut client);
        assert!(resp.contains("200"), "{}", resp);
        client.write_all(&[0x43]).unwrap();
        let mut b = [0u8; 1]; client.read_exact(&mut b).unwrap();
        assert_eq!(b, [0x43]);
        tserver.join().unwrap();
        let (attempted, failed, last_status) = forwarder_diag("hottest");
        assert_eq!((attempted, failed), (1, 0));
        assert!(last_status.unwrap().contains("成功"));
        stop_forwarder("hottest");
        // Log tail surfaces start lines for the card.
        let tail = proxy_log_tail(&dir, 12);
        assert!(tail.iter().any(|l| l.contains("转发器启动")), "{:?}", tail);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn self_test_through_forwarder_simulates_phone_connect() {
        use std::io::Write;
        // Fake authenticated HTTP upstream answering CONNECT +
        // exit-IP GET.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // Connection 1: plain exit-IP probe.
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT api.ipify.org:80"), "{}", head);
            assert!(head.contains("Proxy-Authorization: Basic "), "{}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let _ = read_head(&mut s);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n203.0.113.9").unwrap();
            drop(s);
            // Connection 2 (beta.155): TLS probe CONNECT :443,
            // answer the ClientHello with a ServerHello record.
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT api.ipify.org:443"), "{}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let mut rec = [0u8; 5];
            s.read_exact(&mut rec).unwrap();
            assert_eq!(rec[0], 22, "ClientHello record type");
            let len = u16::from_be_bytes([rec[3], rec[4]]) as usize;
            let mut body = vec![0u8; len];
            s.read_exact(&mut body).unwrap();
            assert_eq!(body[0], 1, "ClientHello handshake type");
            // Minimal ServerHello record (handshake type 2).
            let mut hello = vec![22u8, 0x03, 0x03, 0, 42, 2, 0, 0, 38, 0x03, 0x03];
            hello.extend_from_slice(&[0x55; 32]);
            hello.extend_from_slice(&[0, 0xc0, 0x2f, 0]);
            assert_eq!(hello.len(), 47);
            s.write_all(&hello).unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        ensure_forwarder("selftest", &cfg, None).unwrap();
        let r = self_test_through_forwarder("selftest");
        assert!(r.ok, "{}", r.summary);
        assert_eq!(r.exit_ip.as_deref(), Some("203.0.113.9"));
        assert!(r.summary.contains("经本地转发器自测"), "{}", r.summary);
        assert!(r.summary.contains("TLS 握手"), "{}", r.summary);
        server.join().unwrap();
        stop_forwarder("selftest");
        // Down forwarder is classified, not a reset mystery.
        let r = self_test_through_forwarder("selftest");
        assert!(!r.ok && r.code == "forwarder_down", "{}", r.summary);
    }

    // ── beta.155 relay integrity ──

    fn pattern(n: usize, seed: u8) -> Vec<u8> {
        (0..n).map(|i| ((i as u32).wrapping_mul(2654435761) >> 13) as u8 ^ seed).collect()
    }

    #[test]
    fn relay_survives_nonblocking_sockets_and_delayed_chunks() {
        use std::io::{Read, Write};
        // Pair of connected sockets; relay ends forced nonblocking
        // BEFORE relay starts (Windows inheritance). Old io::copy
        // relay treated the first WouldBlock as EOF and truncated.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let accept = std::thread::spawn(move || listener.accept().unwrap().0);
        let phone = std::net::TcpStream::connect(addr).unwrap();
        let relay_a = accept.join().unwrap();
        let listener2 = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let accept2 = std::thread::spawn(move || listener2.accept().unwrap().0);
        let target = std::net::TcpStream::connect(addr2).unwrap();
        let relay_b = accept2.join().unwrap();
        relay_a.set_nonblocking(true).unwrap();
        relay_b.set_nonblocking(true).unwrap();
        let relay_thread = std::thread::spawn(move || relay(relay_a, relay_b));
        // Let relay hit WouldBlock with no data ready, then send
        // in delayed chunks both ways.
        std::thread::sleep(std::time::Duration::from_millis(300));
        let up = pattern(300_000, 0x11);
        let down = pattern(400_000, 0x22);
        let up_clone = up.clone();
        let mut phone_w = phone.try_clone().unwrap();
        let writer = std::thread::spawn(move || {
            for chunk in up_clone.chunks(7000) {
                phone_w.write_all(chunk).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            phone_w.shutdown(std::net::Shutdown::Write).unwrap();
        });
        let mut target_r = target.try_clone().unwrap();
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            target_r.read_to_end(&mut got).unwrap();
            got
        });
        let mut target_w = target;
        for chunk in down.chunks(9000) {
            target_w.write_all(chunk).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        target_w.shutdown(std::net::Shutdown::Write).unwrap();
        let mut phone_r = phone;
        phone_r.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        let mut got_down = Vec::new();
        phone_r.read_to_end(&mut got_down).unwrap();
        writer.join().unwrap();
        assert_eq!(reader.join().unwrap(), up, "up payload corrupted/truncated");
        assert_eq!(got_down, down, "down payload corrupted/truncated");
        let (up_bytes, down_bytes) = relay_thread.join().unwrap();
        assert_eq!(up_bytes as usize, up.len());
        assert_eq!(down_bytes as usize, down.len());
    }

    /// Mock SOCKS5 upstream that relays to a real target socket
    /// pair handled by `serve`. Returns forwarder port.
    fn socks5_echo_upstream() -> (u16, std::thread::JoinHandle<Vec<u8>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut head = [0u8; 4];
            s.read_exact(&mut head).unwrap();
            match head[3] {
                1 => { let mut r = [0u8; 6]; s.read_exact(&mut r).unwrap(); }
                3 => {
                    let mut l = [0u8; 1]; s.read_exact(&mut l).unwrap();
                    let mut r = vec![0u8; l[0] as usize + 2];
                    s.read_exact(&mut r).unwrap();
                }
                4 => { let mut r = [0u8; 18]; s.read_exact(&mut r).unwrap(); }
                _ => panic!("atyp"),
            }
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            // Echo with delayed, odd-sized chunks (multi-segment
            // downstream like a TLS cert chain), record all bytes.
            let mut received = Vec::new();
            let mut buf = [0u8; 16384];
            loop {
                match s.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        received.extend_from_slice(&buf[..n]);
                        for chunk in buf[..n].chunks(3000) {
                            s.write_all(chunk).unwrap();
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                    }
                    Err(_) => break,
                }
            }
            received
        });
        (addr.port(), server)
    }

    #[test]
    fn forwarder_large_payload_both_directions_and_half_close() {
        use std::io::{Read, Write};
        let (uport, server) = socks5_echo_upstream();
        let cfg = fake_socks5_cfg(uport);
        let port = ensure_forwarder("bigpayload", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(20))).unwrap();
        client.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").unwrap();
        assert!(read_head(&mut client).contains("200"));
        let payload = pattern(2 * 1024 * 1024, 0x33);
        let payload_w = payload.clone();
        let mut client_w = client.try_clone().unwrap();
        let writer = std::thread::spawn(move || {
            for chunk in payload_w.chunks(65536) {
                client_w.write_all(chunk).unwrap();
            }
            // Half-close: no more request bytes, response must
            // still arrive in full.
            client_w.shutdown(std::net::Shutdown::Write).unwrap();
        });
        let mut got = Vec::new();
        client.read_to_end(&mut got).unwrap();
        writer.join().unwrap();
        assert_eq!(got.len(), payload.len(), "echo truncated");
        assert_eq!(got, payload, "echo corrupted/spliced");
        assert_eq!(server.join().unwrap(), payload, "upstream received corrupted bytes");
        stop_forwarder("bigpayload");
    }

    #[test]
    fn forwarder_pipelined_bytes_and_coalesced_prelude_intact() {
        use std::io::{Read, Write};
        // HTTP upstream: CONNECT head + prelude in ONE write;
        // client pipelines payload right behind its CONNECT head
        // in ONE write. Neither may be dropped or reordered.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = pattern(100_000, 0x44);
        let payload_srv = payload.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            // Read upstream CONNECT head, keep any extra bytes.
            let mut buf = Vec::new(); let mut chunk = [0u8; 4096];
            let head_end = loop {
                if let Some(e) = head_end(&buf) { break e; }
                let n = s.read(&mut chunk).unwrap();
                assert!(n > 0);
                buf.extend_from_slice(&chunk[..n]);
            };
            let mut received = buf[head_end..].to_vec();
            let mut head_and_prelude = b"HTTP/1.1 200 Connection Established\r\n\r\n".to_vec();
            head_and_prelude.extend_from_slice(b"PRELUDE-SERVERHELLO-BYTES");
            s.write_all(&head_and_prelude).unwrap();
            while received.len() < payload_srv.len() {
                let n = s.read(&mut chunk).unwrap();
                assert!(n > 0, "eof before full pipelined payload");
                received.extend_from_slice(&chunk[..n]);
            }
            assert_eq!(received, payload_srv, "pipelined payload corrupted");
            s.write_all(b"TAIL").unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let port = ensure_forwarder("pipeline", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        let mut first_write = b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n".to_vec();
        first_write.extend_from_slice(&payload);
        client.write_all(&first_write).unwrap();
        // Read 200 head, then prelude + tail verbatim.
        let mut buf = Vec::new(); let mut chunk = [0u8; 4096];
        let head_end = loop {
            if let Some(e) = head_end(&buf) { break e; }
            let n = client.read(&mut chunk).unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&chunk[..n]);
        };
        assert!(String::from_utf8_lossy(&buf[..head_end]).contains("200"));
        let mut rest = buf[head_end..].to_vec();
        while rest.len() < "PRELUDE-SERVERHELLO-BYTES".len() + 4 {
            let n = client.read(&mut chunk).unwrap();
            assert!(n > 0, "eof before prelude+tail");
            rest.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(&rest, b"PRELUDE-SERVERHELLO-BYTES TAIL".as_slice().iter()
            .filter(|b| **b != b' ').cloned().collect::<Vec<u8>>().as_slice());
        server.join().unwrap();
        stop_forwarder("pipeline");
    }

    #[test]
    fn http_407_chunked_body_retries_on_fresh_connection() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // Conn 1: 407 with chunked body (cannot reuse safely).
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_head(&mut s);
            s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"p\"\r\nTransfer-Encoding: chunked\r\n\r\n4\r\ndeny\r\n0\r\n\r\n").unwrap();
            // Conn 2: fresh authenticated CONNECT accepted.
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.contains("Proxy-Authorization: Basic "), "{}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let mut b = [0u8; 1]; s.read_exact(&mut b).unwrap();
            s.write_all(&b).unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let (mut stream, prelude) = http_connect_upstream(&cfg, "example.com", 443).unwrap();
        assert!(prelude.is_empty(), "chunked 407 bytes leaked into tunnel: {:?}", prelude);
        stream.write_all(&[0x42]).unwrap();
        let mut b = [0u8; 1]; stream.read_exact(&mut b).unwrap();
        assert_eq!(b, [0x42]);
        server.join().unwrap();
    }

    #[test]
    fn socks5_ipv6_target_uses_atyp4() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut req = [0u8; 22];
            s.read_exact(&mut req).unwrap();
            assert_eq!(req[0..4], [5, 1, 0, 4], "ATYP=4 for IPv6");
            let ip = std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&req[4..20]).unwrap());
            assert_eq!(ip.to_string(), "2001:4860:4860::8888");
            assert_eq!(u16::from_be_bytes([req[20], req[21]]), 443);
            s.write_all(&[5, 0, 0, 4]).unwrap();
            s.write_all(&[0u8; 16]).unwrap();
            s.write_all(&[0, 0]).unwrap();
        });
        let stream = socks5_connect(&fake_socks5_cfg(addr.port()),
            "2001:4860:4860::8888", 443).unwrap();
        let _ = stream.shutdown(std::net::Shutdown::Both);
        server.join().unwrap();
        // Bracketed CONNECT authority parses to bare IPv6 host.
        let (is_connect, host, port, _) = parse_proxy_request(
            "CONNECT [2001:4860:4860::8888]:443 HTTP/1.1\r\nHost: [2001:4860:4860::8888]:443\r\n\r\n").unwrap();
        assert!(is_connect && host == "2001:4860:4860::8888" && port == 443);
    }

    #[test]
    fn tls_client_hello_and_server_hello_check() {
        let hello = tls_client_hello("api.ipify.org");
        assert_eq!(hello[0], 22);
        assert_eq!(hello[5], 1);
        assert_eq!(u16::from_be_bytes([hello[3], hello[4]]) as usize, hello.len() - 5);
        assert!(hello.windows(12).any(|w| w == b"api.ipify.or"));
        // Truncated / garbage ServerHello must not validate.
        assert!(check_server_hello(&[22, 3, 3, 0, 42, 2]).is_none());
        assert!(check_server_hello(b"HTTP/1.1 200 OK\r\n\r\n").is_none());
        let mut rec = vec![22u8, 3, 3, 0, 4, 2, 0, 0, 0];
        assert_eq!(check_server_hello(&rec), Some(9));
        rec.truncate(8);
        assert!(check_server_hello(&rec).is_none());
    }

    /// Real TLS handshake + HTTPS fetch through the forwarder,
    /// via mock SOCKS5 and mock HTTP upstreams relaying to a real
    /// `openssl s_server`. Skips when openssl is unavailable
    /// (Linux CI + build machine have it).
    #[test]
    fn real_tls_through_forwarder_socks5_and_http_upstreams() {
        use std::io::{Read, Write};
        if std::process::Command::new("openssl").arg("version")
            .output().map(|o| !o.status.success()).unwrap_or(true) {
            eprintln!("openssl unavailable, skipping real TLS test");
            return;
        }
        let dir = std::env::temp_dir().join(format!("laiyu-tls155-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cert = dir.join("cert.pem"); let key = dir.join("key.pem");
        let out = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes",
                   "-keyout", key.to_str().unwrap(), "-out", cert.to_str().unwrap(),
                   "-days", "1", "-subj", "/CN=localhost"])
            .output().unwrap();
        assert!(out.status.success(), "cert gen: {}", String::from_utf8_lossy(&out.stderr));

        for kind in ["socks5", "http"] {
            // Real TLS server on an ephemeral port.
            let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let tls_port = probe.local_addr().unwrap().port();
            drop(probe);
            let mut server = std::process::Command::new("openssl")
                .args(["s_server", "-accept", &tls_port.to_string(),
                       "-cert", cert.to_str().unwrap(), "-key", key.to_str().unwrap(),
                       "-www", "-naccept", "1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn().unwrap();
            // Wait for s_server to listen.
            for _ in 0..50 {
                if std::net::TcpStream::connect(("127.0.0.1", tls_port)).is_ok() {
                    // That probe consumed the -naccept 1 slot on
                    // some openssl builds; use -naccept via a
                    // second server if this one exits.
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            let _ = server.kill(); let _ = server.wait();
            // Restart cleanly now that we know the port works;
            // readiness = brief sleep (s_server binds fast).
            let mut server = std::process::Command::new("openssl")
                .args(["s_server", "-accept", &tls_port.to_string(),
                       "-cert", cert.to_str().unwrap(), "-key", key.to_str().unwrap(),
                       "-www", "-naccept", "1"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(700));

            // Mock upstream relaying to the TLS server.
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let up_addr = listener.local_addr().unwrap();
            let kind_owned = kind.to_string();
            let upstream_thread = std::thread::spawn(move || {
                let (mut s, _) = listener.accept().unwrap();
                if kind_owned == "socks5" {
                    let mut greeting = [0u8; 3];
                    s.read_exact(&mut greeting).unwrap();
                    s.write_all(&[5, 0]).unwrap();
                    let mut head = [0u8; 4];
                    s.read_exact(&mut head).unwrap();
                    match head[3] {
                        1 => { let mut r = [0u8; 6]; s.read_exact(&mut r).unwrap(); }
                        3 => {
                            let mut l = [0u8; 1]; s.read_exact(&mut l).unwrap();
                            let mut r = vec![0u8; l[0] as usize + 2];
                            s.read_exact(&mut r).unwrap();
                        }
                        _ => panic!("atyp {}", head[3]),
                    }
                    s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
                } else {
                    let head = read_head(&mut s);
                    assert!(head.starts_with("CONNECT "), "{}", head);
                    s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
                }
                let target = std::net::TcpStream::connect(("127.0.0.1", tls_port)).unwrap();
                relay(s, target);
            });
            let cfg = if kind == "socks5" {
                fake_socks5_cfg(up_addr.port())
            } else {
                fake_http_cfg(up_addr.port())
            };
            let device = format!("tls155{}", kind);
            let fport = ensure_forwarder(&device, &cfg, None).unwrap();
            // Real TLS client through the forwarder (CONNECT).
            let mut child = std::process::Command::new("openssl")
                .args(["s_client", "-connect", &format!("127.0.0.1:{}", tls_port),
                       "-proxy", &format!("127.0.0.1:{}", fport),
                       "-servername", "localhost", "-quiet"])
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn().unwrap();
            child.stdin.take().unwrap()
                .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n").unwrap();
            let out = child.wait_with_output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string()
                + &String::from_utf8_lossy(&out.stderr);
            assert!(text.contains("200") || text.contains("s_server")
                    || text.contains("Cipher") || text.contains("Verify return code"),
                "{} upstream TLS fetch failed: {}", kind, &text[..text.len().min(2000)]);
            assert!(!text.contains("sslv3 alert") && !text.contains("handshake failure"),
                "{} upstream TLS handshake error: {}", kind, &text[..text.len().min(2000)]);
            upstream_thread.join().unwrap();
            let _ = server.kill(); let _ = server.wait();
            stop_forwarder(&device);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }


    // ── beta.156 emulator-style CONNECT ──

    #[test]
    fn parse_tls_sni_and_sanitize_head() {
        assert_eq!(parse_tls_sni(&tls_client_hello("ping0.cc")).as_deref(),
            Some("ping0.cc"));
        assert_eq!(parse_tls_sni(&tls_client_hello("localhost")).as_deref(),
            Some("localhost"));
        assert!(parse_tls_sni(b"GET / HTTP/1.1\r\n\r\n").is_none());
        assert!(parse_tls_sni(&tls_client_hello("ping0.cc")[..20]).is_none());
        let masked = sanitize_head_for_log(
            "CONNECT 203.0.113.7:443 HTTP/1.0\r\nProxy-Authorization: Basic c2VjcmV0\r\n\r\n");
        assert!(masked.contains("CONNECT 203.0.113.7:443 HTTP/1.0"), "{}", masked);
        assert!(!masked.contains("c2VjcmV0"), "{}", masked);
        assert_eq!(hex_dump(&[0x16, 0x03, 0x01], 32), "16 03 01");
    }

    /// Emulator style: CONNECT to an IP literal (HTTP/1.0) with
    /// the ClientHello pipelined in the same write. Forwarder
    /// must re-dial the SOCKS5 upstream by SNI domain (ATYP=3),
    /// forward the hello verbatim, and the 200 response must
    /// arrive alone (not coalesced with tunnel bytes).
    #[test]
    fn emulator_pipelined_ip_connect_sni_redial_socks5() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("laiyu-sni156-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hello = tls_client_hello("ping0.cc");
        let hello_srv = hello.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greeting = [0u8; 3];
            s.read_exact(&mut greeting).unwrap();
            s.write_all(&[5, 0]).unwrap();
            let mut head = [0u8; 5];
            s.read_exact(&mut head).unwrap();
            assert_eq!(head[3], 3, "SNI re-dial must use ATYP=3 domain, not IP");
            let mut rest = vec![0u8; head[4] as usize + 2];
            s.read_exact(&mut rest).unwrap();
            assert_eq!(&rest[..head[4] as usize], b"ping0.cc");
            assert_eq!(u16::from_be_bytes([rest[head[4] as usize],
                rest[head[4] as usize + 1]]), 443);
            s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
            // Echo the ClientHello back as fake ServerHello flight.
            let mut got = vec![0u8; hello_srv.len()];
            s.read_exact(&mut got).unwrap();
            assert_eq!(got, hello_srv, "pipelined hello corrupted");
            s.write_all(&got).unwrap();
        });
        let cfg = fake_socks5_cfg(addr.port());
        let port = ensure_forwarder("sni156", &cfg, Some(&dir)).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        let mut first_write =
            b"CONNECT 203.0.113.7:443 HTTP/1.0\r\nProxy-Connection: Keep-Alive\r\n\r\n".to_vec();
        first_write.extend_from_slice(&hello);
        client.write_all(&first_write).unwrap();
        // First read must be exactly the 200 head, nothing coalesced.
        let mut first = [0u8; 4096];
        let n = client.read(&mut first).unwrap();
        assert_eq!(&first[..n], CONNECT_OK_RESPONSE,
            "200 response coalesced with tunnel bytes: {:?}", &first[..n]);
        let mut echoed = vec![0u8; hello.len()];
        client.read_exact(&mut echoed).unwrap();
        assert_eq!(echoed, hello, "echoed flight corrupted");
        server.join().unwrap();
        stop_forwarder("sni156");
        let log = std::fs::read_to_string(dir.join(PROXY_LOG_NAME)).unwrap();
        assert!(log.contains("[请求] CONNECT 203.0.113.7:443 HTTP/1.0"), "{}", log);
        assert!(log.contains("[SNI重拨]") && log.contains("ping0.cc"), "{}", log);
        assert!(log.contains("[首包上行]") && log.contains("16 03"), "{}", log);
        assert!(log.contains("[首包下行]"), "{}", log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Same SNI re-dial via an HTTP upstream: upstream CONNECT
    /// must carry the SNI domain, not the emulator's IP.
    #[test]
    fn emulator_ip_connect_sni_redial_http_upstream() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hello = tls_client_hello("ping0.cc");
        let hello_srv = hello.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT ping0.cc:443"), "{}", head);
            assert!(head.contains("Proxy-Authorization: Basic "), "{}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            let mut got = vec![0u8; hello_srv.len()];
            s.read_exact(&mut got).unwrap();
            assert_eq!(got, hello_srv);
            s.write_all(&got).unwrap();
        });
        let cfg = fake_http_cfg(addr.port());
        let port = ensure_forwarder("sni156http", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        let mut first_write =
            b"CONNECT 203.0.113.7:443 HTTP/1.1\r\nHost: 203.0.113.7:443\r\n\r\n".to_vec();
        first_write.extend_from_slice(&hello);
        client.write_all(&first_write).unwrap();
        let mut first = [0u8; 4096];
        let n = client.read(&mut first).unwrap();
        assert_eq!(&first[..n], CONNECT_OK_RESPONSE);
        let mut echoed = vec![0u8; hello.len()];
        client.read_exact(&mut echoed).unwrap();
        assert_eq!(echoed, hello);
        server.join().unwrap();
        stop_forwarder("sni156http");
    }

    /// Domain CONNECT with an immediate upstream prelude: the
    /// 200 head must still arrive alone, prelude after the
    /// settle delay (emulator reply-parser coalesce guard).
    #[test]
    fn connect_200_not_coalesced_with_prelude() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_head(&mut s);
            let mut resp = b"HTTP/1.1 200 Connection Established\r\n\r\n".to_vec();
            resp.extend_from_slice(&[0x16, 0x03, 0x03, 0x00, 0x2a, 0x02]);
            s.write_all(&resp).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
        });
        let cfg = fake_http_cfg(addr.port());
        let port = ensure_forwarder("coalesce156", &cfg, None).unwrap();
        let mut client = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        client.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        client.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com:443\r\n\r\n").unwrap();
        let mut first = [0u8; 4096];
        let n = client.read(&mut first).unwrap();
        assert_eq!(&first[..n], CONNECT_OK_RESPONSE,
            "prelude coalesced into 200 read");
        let mut prelude = [0u8; 6];
        client.read_exact(&mut prelude).unwrap();
        assert_eq!(prelude, [0x16, 0x03, 0x03, 0x00, 0x2a, 0x02]);
        server.join().unwrap();
        stop_forwarder("coalesce156");
    }
    // ── beta.157 DNS forwarder ──

    /// DNS tests share the global singleton; serialize them.
    fn dns_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn dns_query(id: u16, name: &str) -> Vec<u8> {
        let mut q = Vec::new();
        q.extend_from_slice(&id.to_be_bytes());
        q.extend_from_slice(&[0x01, 0x00]); // RD
        q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]);
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.push(0);
        q.extend_from_slice(&[0, 1, 0, 1]); // A IN
        q
    }

    fn dns_answer(query: &[u8]) -> Vec<u8> {
        let mut r = query.to_vec();
        r[2] = 0x81;
        r[3] = 0x80;
        r[6] = 0;
        r[7] = 1; // ancount
        r.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 203, 0, 113, 7]);
        r
    }

    /// Serve one DNS-over-TCP exchange on an established tunnel.
    fn serve_dns_tcp(s: &mut std::net::TcpStream) {
        use std::io::{Read, Write};
        let mut len_buf = [0u8; 2];
        s.read_exact(&mut len_buf).unwrap();
        let mut query = vec![0u8; u16::from_be_bytes(len_buf) as usize];
        s.read_exact(&mut query).unwrap();
        let resp = dns_answer(&query);
        let mut framed = Vec::new();
        framed.extend_from_slice(&(resp.len() as u16).to_be_bytes());
        framed.extend_from_slice(&resp);
        s.write_all(&framed).unwrap();
    }

    /// Fake SOCKS5 upstream: accepts `conns` connections, asserts
    /// each CONNECTs by IP to a public resolver :53, then serves
    /// DNS-over-TCP. Returns cfg pointing at it.
    fn fake_socks5_dns_upstream(conns: usize) -> (ProxyConfig, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..conns {
                let (mut s, _) = listener.accept().unwrap();
                let mut greeting = [0u8; 3];
                s.read_exact(&mut greeting).unwrap();
                assert_eq!(greeting, [5, 1, 0]);
                s.write_all(&[5, 0]).unwrap();
                let mut req = [0u8; 10];
                s.read_exact(&mut req).unwrap();
                assert_eq!(&req[..4], &[5, 1, 0, 1], "CONNECT IP literal");
                assert!(
                    req[4..8] == [8, 8, 8, 8] || req[4..8] == [1, 1, 1, 1],
                    "resolver target {:?}", &req[4..8]
                );
                assert_eq!(u16::from_be_bytes([req[8], req[9]]), 53);
                s.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0]).unwrap();
                serve_dns_tcp(&mut s);
            }
        });
        (fake_socks5_cfg(addr.port()), server)
    }

    #[test]
    fn dns_question_parse_and_servfail() {
        let q = dns_query(0x1234, "ping0.cc");
        let (name, qtype, end) = parse_dns_question(&q).unwrap();
        assert_eq!(name, "ping0.cc");
        assert_eq!(qtype, 1);
        assert_eq!(end, q.len());
        assert!(parse_dns_question(&[0u8; 5]).is_none());
        assert!(parse_dns_question(&dns_query(1, "bad_name!.example")).is_none()
            || parse_dns_question(&dns_query(1, "ok.example")).is_some());
        let fail = dns_servfail(&q);
        assert_eq!(&fail[0..2], &[0x12, 0x34]);
        assert_eq!(fail[3] & 0x0f, 2, "SERVFAIL rcode");
        assert_eq!(parse_dns_question(&fail).unwrap().0, "ping0.cc");
    }

    #[test]
    fn dns_udp_and_tcp_queries_through_socks5_upstream() {
        use std::io::{Read, Write};
        let _guard = dns_test_lock();
        // Phone-style: UDP query then TCP query to the local
        // forwarder; each dials the mock SOCKS5 upstream, which
        // CONNECTs to 8.8.8.8:53 and answers DNS-over-TCP.
        let (cfg, server) = fake_socks5_dns_upstream(2);
        let port = ensure_dns_forwarder_at("dnstest", &cfg, None, 0).unwrap();
        assert!(dns_status("dnstest").running);
        assert_eq!(launch_dns_server("dnstest"), Some("127.0.0.1"));

        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        udp.connect(("127.0.0.1", port)).unwrap();
        udp.send(&dns_query(0x1111, "ping0.cc")).unwrap();
        let mut buf = [0u8; 2048];
        let n = udp.recv(&mut buf).unwrap();
        let resp = &buf[..n];
        assert_eq!(&resp[0..2], &[0x11, 0x11]);
        assert_eq!(resp[3] & 0x0f, 0, "NOERROR");
        assert_eq!(&resp[resp.len() - 4..], &[203, 0, 113, 7]);

        let mut tcp = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        tcp.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
        let q = dns_query(0x2222, "example.com");
        let mut framed = Vec::new();
        framed.extend_from_slice(&(q.len() as u16).to_be_bytes());
        framed.extend_from_slice(&q);
        tcp.write_all(&framed).unwrap();
        let mut len_buf = [0u8; 2];
        tcp.read_exact(&mut len_buf).unwrap();
        let mut resp = vec![0u8; u16::from_be_bytes(len_buf) as usize];
        tcp.read_exact(&mut resp).unwrap();
        assert_eq!(&resp[0..2], &[0x22, 0x22]);
        assert_eq!(&resp[resp.len() - 4..], &[203, 0, 113, 7]);
        server.join().unwrap();

        let st = dns_status("dnstest");
        assert!(st.running);
        assert_eq!(st.mode.as_deref(), Some("经 SOCKS5 代理"));
        assert_eq!((st.query_count, st.success_count, st.failed_count), (2, 2, 0));
        assert_eq!(st.last_name.as_deref(), Some("example.com"));
        assert_eq!(st.selftest_count, 0, "phone queries are not self-tests");
        stop_dns_forwarder("dnstest");
        assert!(!dns_status("dnstest").running);
        assert_eq!(launch_dns_server("dnstest"), None);
    }

    #[test]
    fn dns_through_http_upstream_with_auth() {
        use std::io::{Read, Write};
        let _guard = dns_test_lock();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("CONNECT 8.8.8.8:53"), "{}", head);
            assert!(head.contains(&format!(
                "Proxy-Authorization: Basic {}",
                base64_encode(b"alice:s3cret")
            )), "auth header missing: {}", head);
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").unwrap();
            serve_dns_tcp(&mut s);
        });
        let cfg = fake_http_cfg(addr.port());
        let resp = resolve_dns_query(&cfg, &dns_query(0x3333, "ping0.cc")).unwrap();
        assert_eq!(&resp[0..2], &[0x33, 0x33]);
        assert_eq!(&resp[resp.len() - 4..], &[203, 0, 113, 7]);
        server.join().unwrap();
    }

    #[test]
    fn dns_resolver_fallback_and_direct_mode() {
        let _guard = dns_test_lock();
        // Direct mode (hot-disabled proxy): DNS-over-TCP straight
        // to the resolver; first resolver dead -> second answers.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            serve_dns_tcp(&mut s);
        });
        let direct = ProxyConfig::direct();
        let resp = resolve_dns_query_with_resolvers(
            &direct,
            &dns_query(0x4444, "ping0.cc"),
            &[("127.0.0.1", 1), ("127.0.0.1", addr.port())],
        )
        .unwrap();
        assert_eq!(&resp[0..2], &[0x44, 0x44]);
        server.join().unwrap();
    }

    #[test]
    fn dns_servfail_when_upstream_dead() {
        let _guard = dns_test_lock();
        // Dead SOCKS5 upstream: guest gets SERVFAIL fast, card
        // counts the failure, no hang.
        let cfg = fake_socks5_cfg(1);
        let port = ensure_dns_forwarder_at("dnsdead", &cfg, None, 0).unwrap();
        let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        udp.set_read_timeout(Some(std::time::Duration::from_secs(15))).unwrap();
        udp.connect(("127.0.0.1", port)).unwrap();
        udp.send(&dns_query(0x5555, "ping0.cc")).unwrap();
        let mut buf = [0u8; 2048];
        let n = udp.recv(&mut buf).unwrap();
        assert_eq!(&buf[0..2], &[0x55, 0x55]);
        assert_eq!(buf[3] & 0x0f, 2, "SERVFAIL");
        assert!(n >= 12);
        let st = dns_status("dnsdead");
        assert_eq!((st.query_count, st.success_count, st.failed_count), (1, 0, 1));
        assert_eq!(st.last_name.as_deref(), Some("ping0.cc"));
        assert!(st.last_status.is_some());
        stop_dns_forwarder("dnsdead");
    }

    #[test]
    fn dns_hot_disable_switches_to_direct_and_proxy_off_unchanged() {
        let _guard = dns_test_lock();
        // Reserve an ephemeral port for the auto-DNS path.
        let probe = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let dns_port = probe.local_addr().unwrap().port();
        drop(probe);
        set_dns_auto_for_test(true, dns_port);
        let result = std::panic::catch_unwind(|| {
            let (cfg, server) = fake_socks5_dns_upstream(1);
            // Launch with proxy: forwarder + DNS up, -dns-server set.
            let url = launch_proxy_url("dnshot", Some(&cfg), None).unwrap();
            assert!(url.starts_with("http://127.0.0.1:"));
            assert_eq!(launch_dns_server("dnshot"), Some("127.0.0.1"));
            assert_eq!(launch_dns_enabled("dnshot", None), Some(true));
            let st = dns_status("dnshot");
            assert!(st.running && st.mode.as_deref() == Some("经 SOCKS5 代理"));
            // One phone DNS query through the proxy upstream.
            let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            udp.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
            udp.connect(("127.0.0.1", dns_port)).unwrap();
            udp.send(&dns_query(0x6666, "ping0.cc")).unwrap();
            let mut buf = [0u8; 2048];
            let n = udp.recv(&mut buf).unwrap();
            assert_eq!(buf[3] & 0x0f, 0);
            assert!(n > 12);
            server.join().unwrap();
            // Hot-disable: direct-mode forwarder on the launch
            // port; DNS listener stays, mode switches to direct.
            let launch_port = launch_proxy_port("dnshot", None).unwrap().unwrap();
            ensure_forwarder_at("dnshot", &ProxyConfig::direct(), None, launch_port).unwrap();
            let st = dns_status("dnshot");
            assert!(st.running, "DNS stays up after hot-disable");
            assert_eq!(st.mode.as_deref(), Some("直连"));
            assert_eq!(st.query_count, 0, "counters reset on switch");
            assert_eq!(launch_dns_server("dnshot"), Some("127.0.0.1"));
            stop_forwarder("dnshot");
            assert!(!dns_status("dnshot").running);
            // Proxy off at launch: no forwarder URL, no DNS arg.
            let mut off = cfg.clone();
            off.enabled = false;
            assert_eq!(launch_proxy_url("dnshot", Some(&off), None), None);
            assert_eq!(launch_dns_server("dnshot"), None);
            assert_eq!(launch_dns_enabled("dnshot", None), Some(false));
            assert_eq!(launch_proxy_url("dnshot", None, None), None);
        });
        set_dns_auto_for_test(false, 0);
        stop_forwarder("dnshot");
        result.unwrap();
    }

    // ── beta.158 guest DNS path ──

    #[test]
    fn dns_bind_is_all_interfaces() {
        // beta.157 bound 127.0.0.1 only and the guest NAT
        // query never arrived (0 phone queries).
        let (udp, tcp, port, addr) = bind_dns_sockets(0).unwrap();
        assert_eq!(addr, "0.0.0.0");
        assert_eq!(udp.local_addr().unwrap().ip().to_string(), "0.0.0.0");
        assert_eq!(tcp.local_addr().unwrap().ip().to_string(), "0.0.0.0");
        assert_eq!(udp.local_addr().unwrap().port(), port);
        assert_eq!(DNS_BIND_ADDR, "0.0.0.0");
        assert_eq!(GUEST_DNS_HOST, "10.0.2.3");
        assert_eq!(DNS_SERVER_ARG, "127.0.0.1");
    }

    #[test]
    fn dns_bind_candidates_fallback_order() {
        // beta.160: wildcard first, loopback second (guest
        // 10.0.2.2 is the host loopback alias), primary
        // interface last; no duplicates.
        let c = dns_bind_candidates();
        assert_eq!(c[0], "0.0.0.0");
        assert_eq!(c[1], "127.0.0.1");
        let mut dedup = c.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), c.len());
        assert!(c.len() <= 3);
    }

    #[test]
    fn dns_selftest_counts_separately_from_phone_queries() {
        let _guard = dns_test_lock();
        // One upstream connection: the self-test itself.
        let (cfg, server) = fake_socks5_dns_upstream(1);
        let port = ensure_dns_forwarder_at("dnsself", &cfg, None, 0).unwrap();
        assert!(port != 0);
        dns_self_test_now("dnsself").unwrap();
        server.join().unwrap();
        let st = dns_status("dnsself");
        assert_eq!(st.query_count, 0, "self-test is not a phone query");
        assert_eq!((st.selftest_count, st.selftest_success_count), (1, 1));
        assert_eq!(st.selftest_last_status.as_deref(), Some("成功"));
        assert!(st.last_name.is_none());
        stop_dns_forwarder("dnsself");
        assert!(dns_self_test_now("dnsself").is_err());
    }

    #[test]
    fn parse_net_ids_from_guest_output() {
        let ids = parse_net_ids(
            "100\n101\n",
            "NetworkAgentInfo [WIFI () - 102] netId: 102 DnsAddresses: [ /10.0.2.3 ]\nnetId: 100\n",
        );
        assert_eq!(ids, vec![100, 101, 102]);
        assert!(parse_net_ids("", "").is_empty());
        assert!(parse_net_ids("error", "no networks").is_empty());
    }

    #[test]
    fn apply_guest_dns_private_off_setnetdns_and_setprop() {
        let mut cmds: Vec<String> = Vec::new();
        let mut run = |cmd: &str| -> Result<String, String> {
            cmds.push(cmd.to_string());
            Ok(match cmd {
                "settings get global private_dns_mode" => "off\n".into(),
                "ndc network list" => "100\n".into(),
                c if c.starts_with("dumpsys") => "netId: 100".into(),
                "getprop net.dns1" => "10.0.2.3\n".into(),
                _ => String::new(),
            })
        };
        let summary = apply_guest_dns("guestdns1", None, &mut run);
        assert!(cmds.iter().any(|c| c == "settings put global private_dns_mode off"));
        assert!(cmds.iter().any(|c| c == "ndc resolver setnetdns 100 \"\" 10.0.2.3"), "{:?}", cmds);
        assert!(cmds.iter().any(|c| c == "setprop net.dns1 10.0.2.3"));
        assert!(summary.contains("Private DNS 已关"), "{}", summary);
        assert!(summary.contains("setnetdns netId=100"), "{}", summary);
        assert!(summary.contains("net.dns1=10.0.2.3"), "{}", summary);
        assert_eq!(guest_dns_state("guestdns1").as_deref(), Some(summary.as_str()));
        assert_eq!(dns_status("guestdns1").guest_state.as_deref(), Some(summary.as_str()));
        clear_guest_dns_state("guestdns1");
        assert!(guest_dns_state("guestdns1").is_none());
    }

    #[test]
    fn ndc_output_ok_rejects_command_not_recognised() {
        // beta.160 regression: this exact guest output was
        // logged as setnetdns success.
        assert!(!ndc_output_ok("500 0 Command not recognised"));
        assert!(!ndc_output_ok("500 0 Command not recognized"));
        assert!(!ndc_output_ok("400 0 Unknown command"));
        assert!(!ndc_output_ok("Error: unknown"));
        assert!(ndc_output_ok("200 0 Resolver command succeeded"));
        assert!(ndc_output_ok(""));
        assert!(ndc_output_ok("\n"));
    }

    #[test]
    fn apply_guest_dns_falls_back_when_ndc_refused() {
        let mut run = |cmd: &str| -> Result<String, String> {
            Ok(match cmd {
                "settings get global private_dns_mode" => "off\n".into(),
                "ndc network list" => String::new(),
                c if c.starts_with("dumpsys") => String::new(),
                c if c.starts_with("ndc resolver") => "Error: unknown".into(),
                "getprop net.dns1" => "10.0.2.3\n".into(),
                _ => String::new(),
            })
        };
        let summary = apply_guest_dns("guestdns2", None, &mut run);
        // Fallback netId 100 was tried, refused; setprop carried it.
        assert!(summary.contains("setnetdns 未成功"), "{}", summary);
        // beta.161: no dead DNS advertised, honest fallback.
        assert!(!summary.contains("10.0.2.2"), "{}", summary);
        assert!(summary.contains("模拟器默认 10.0.2.3"), "{}", summary);
        assert!(summary.contains("net.dns1=10.0.2.3"), "{}", summary);
        clear_guest_dns_state("guestdns2");
    }
}
