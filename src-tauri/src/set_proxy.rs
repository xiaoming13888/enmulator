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
    pub fn has_auth(&self) -> bool {
        self.username.as_deref().map(|u| !u.is_empty()).unwrap_or(false)
    }
    /// Display form: host:port plus username, password always masked.
    pub fn display(&self) -> String {
        let kind = if self.is_socks5() { "SOCKS5" } else { "HTTP" };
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
}

struct Forwarder {
    port: u16,
    shutdown: Arc<AtomicBool>,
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
    let cfg = cfg.filter(|c| c.enabled)?;
    match ensure_forwarder(device_id, cfg, device_dir) {
        Ok(port) => Some(format!("http://127.0.0.1:{}", port)),
        Err(e) => {
            proxy_log(device_dir, &format!("[转发器启动失败] {}", e));
            eprintln!("proxy forwarder failed to start: {}", e);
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
    let last_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let upstream = cfg.clone();
    let flag = shutdown.clone();
    let log_dir: Option<PathBuf> = device_dir.map(|d| d.to_path_buf());
    let err_slot = last_error.clone();
    let stats: Arc<Mutex<ForwarderStats>> = Arc::new(Mutex::new(ForwarderStats::default()));
    let stats_thread = stats.clone();
    proxy_log(
        device_dir,
        &format!(
            "[转发器启动] 本地 127.0.0.1:{} → {} 上游 {}:{}（账号{}）",
            port,
            if cfg.is_socks5() { "SOCKS5" } else { "HTTP" },
            cfg.host.trim(),
            cfg.port,
            if cfg.has_auth() { "已设置" } else { "无" }
        ),
    );
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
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
                Err(_) => break,
            }
        }
    });
    forwarders().lock().unwrap().insert(
        device_id.to_string(),
        Forwarder {
            port,
            shutdown,
            last_error,
            upstream: format!("{}:{}", cfg.host.trim(), cfg.port),
            fingerprint: cfg_fingerprint(cfg),
            stats,
        },
    );
    Ok(port)
}

pub fn stop_forwarder(device_id: &str) {
    if let Some(fwd) = forwarders().lock().unwrap().remove(device_id) {
        fwd.shutdown.store(true, Ordering::Relaxed);
    }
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
                true,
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
    let cfg = cfg.filter(|c| c.enabled)?;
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
        None => Some(
            "这台运行中手机配置了代理，但本地转发器没有运行（找不到旧端口记录）。请停止再启动这台手机，代理才会生效。"
                .to_string(),
        ),
    }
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
    let mut stream = connect_upstream(cfg)?;
    let authority = if host.contains(':') && !host.starts_with('[') {
        format!("[{}]:{}", host, port)
    } else { format!("{}:{}", host, port) };
    let req = format!("CONNECT {a} HTTP/1.1\r\nHost: {a}\r\nProxy-Connection: keep-alive\r\n{auth}\r\n",
        a = authority, auth = proxy_auth_header(cfg));
    stream.write_all(req.as_bytes()).map_err(|e|
        ProxyFailure::new("upstream_io", format!("向 HTTP 代理发送 CONNECT 失败：{}", e)))?;
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") { break pos + 4; }
        if buf.len() > 65536 {
            return Err(ProxyFailure::new("protocol_mismatch", "HTTP 代理响应头过大".into()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(ProxyFailure::new("handshake",
                "HTTP 代理无响应就断开了（该端口可能是 SOCKS5 代理，请改选 SOCKS5 类型）".into())),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) => return Err(ProxyFailure::new("handshake",
                format!("读取 HTTP 代理响应失败：{}", e))),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let status: u32 = head.split_whitespace().nth(1)
        .and_then(|x| x.parse().ok()).unwrap_or(0);
    match status {
        200..=299 => {}
        407 => return Err(ProxyFailure::new("auth_rejected",
            "HTTP 代理认证失败（407）：账号或密码不正确，或代理要求认证但未填写".into())),
        0 => return Err(ProxyFailure::new("protocol_mismatch",
            "上游不是 HTTP 代理（响应不是 HTTP 状态行，该端口可能是 SOCKS5 代理，请改选 SOCKS5 类型）".into())),
        other => return Err(ProxyFailure::new("rep",
            format!("HTTP 代理拒绝 CONNECT {}:{}（状态码 {}）", host, port, other))),
    }
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok((stream, buf[head_end..].to_vec()))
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

fn handle_proxy_client(
    mut client: TcpStream,
    upstream: &ProxyConfig,
    device_dir: Option<&std::path::Path>,
    last_error: &Mutex<Option<String>>,
    stats: &Mutex<ForwarderStats>,
) {
    let _ = client.set_read_timeout(Some(std::time::Duration::from_secs(10)));
    let _ = client.set_nodelay(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            break pos + 4;
        }
        if buf.len() > 65536 {
            return;
        }
        match client.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let Some((is_connect, host, port, rewritten)) = parse_proxy_request(&head) else {
        proxy_log(device_dir, "[请求无法解析] 手机发来的不是 HTTP 代理请求，已回 400");
        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let kind_label = if upstream.is_socks5() { "SOCKS5" } else { "HTTP" };
    // Establish upstream side. `prelude` = bytes already read from
    // upstream past its CONNECT head, to deliver to the phone.
    let established: Result<(TcpStream, Vec<u8>), ProxyFailure> = if upstream.is_socks5() {
        socks5_connect(upstream, &host, port).map(|s| (s, Vec::new()))
    } else if is_connect {
        http_connect_upstream(upstream, &host, port)
    } else {
        // Plain HTTP: forward absolute-form + auth to upstream.
        match connect_upstream(upstream) {
            Ok(mut s) => {
                let fwd = build_upstream_plain_head(&head, upstream);
                match s.write_all(fwd.as_bytes())
                    .and_then(|_| if buf.len() > head_end { s.write_all(&buf[head_end..]) } else { Ok(()) }) {
                    Ok(()) => { let _ = s.set_read_timeout(None); let _ = s.set_write_timeout(None); Ok((s, Vec::new())) }
                    Err(e) => Err(ProxyFailure::new("upstream_io",
                        format!("向 HTTP 代理转发请求失败：{}", e))),
                }
            }
            Err(e) => Err(e),
        }
    };
    let (mut remote, prelude) = match established {
        Ok(v) => {
            proxy_log(device_dir, &format!(
                "[连接成功] {}:{} 经 {} {}:{}", host, port, kind_label,
                upstream.host.trim(), upstream.port));
            note_success(stats, &host, port);
            *last_error.lock().unwrap() = None;
            v
        }
        Err(e) => {
            proxy_log(device_dir, &format!(
                "[连接失败:{}] 目标 {}:{} — {}", e.code, host, port, e.summary));
            *last_error.lock().unwrap() = Some(e.summary.clone());
            let _ = client.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
    };
    if is_connect {
        if client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").is_err() {
            return;
        }
        if !prelude.is_empty() && client.write_all(&prelude).is_err() {
            return;
        }
        if buf.len() > head_end && remote.write_all(&buf[head_end..]).is_err() {
            return;
        }
    } else if upstream.is_socks5() {
        if remote.write_all(rewritten.as_bytes()).is_err() {
            return;
        }
        if buf.len() > head_end && remote.write_all(&buf[head_end..]).is_err() {
            return;
        }
    }
    // Plain HTTP via HTTP upstream: head+leftover already sent.
    let _ = client.set_read_timeout(None);
    relay(client, remote);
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

fn probe_http_get(stream: &mut TcpStream) -> Result<String, ProxyFailure> {
    let req = format!(
        "GET / HTTP/1.1\r\nHost: {}\r\nUser-Agent: LaiyuPhone-proxy-test\r\nConnection: close\r\n\r\n",
        PROBE_HOST
    );
    stream.write_all(req.as_bytes()).map_err(|e| {
        ProxyFailure::new("probe_io", format!("经代理发送测试请求失败：{}", e))
    })?;
    let mut resp = Vec::new();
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
    let (mut stream, _prelude) = http_connect_upstream(cfg, PROBE_HOST, PROBE_PORT)?;
    let _ = stream.set_read_timeout(Some(UPSTREAM_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(UPSTREAM_IO_TIMEOUT));
    probe_http_get(&mut stream)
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
            probe_http_get(&mut s)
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

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
}

fn relay(a: TcpStream, b: TcpStream) {
    let Ok(mut a_read) = a.try_clone() else { return };
    let Ok(mut b_write) = b.try_clone() else { return };
    let t = std::thread::spawn(move || {
        let _ = std::io::copy(&mut a_read, &mut b_write);
        let _ = b_write.shutdown(std::net::Shutdown::Write);
    });
    let mut b_read = b;
    let mut a_write = a;
    let _ = std::io::copy(&mut b_read, &mut a_write);
    let _ = a_write.shutdown(std::net::Shutdown::Write);
    let _ = t.join();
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

        // Plain HTTP absolute-form forwarded with auth, proxy headers stripped.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let head = read_head(&mut s);
            assert!(head.starts_with("GET http://example.com/path HTTP/1.1"), "{}", head);
            assert!(head.contains("Proxy-Authorization: Basic "), "{}", head);
            assert!(!head.to_ascii_lowercase().contains("proxy-connection"), "{}", head);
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

}
