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

/// `http://[user[:pass]@]host:port` for the emulator `-http-proxy`
/// launch argument. None when the proxy is disabled.
pub fn http_proxy_url(cfg: &ProxyConfig) -> Option<String> {
    if !cfg.enabled || cfg.is_socks5() {
        // SOCKS5 has no emulator flag: launch_proxy_url() below
        // starts LaiyuPhone's local HTTP->SOCKS5 forwarder and
        // returns its http://127.0.0.1:<port> URL instead.
        return None;
    }
    let auth = match (&cfg.username, &cfg.password) {
        (Some(u), Some(p)) if !u.is_empty() => {
            format!("{}:{}@", percent_encode(u), percent_encode(p))
        }
        (Some(u), _) if !u.is_empty() => format!("{}@", percent_encode(u)),
        _ => String::new(),
    };
    Some(format!("http://{}{}:{}", auth, cfg.host.trim(), cfg.port))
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

struct Forwarder {
    port: u16,
    shutdown: Arc<AtomicBool>,
}

fn forwarders() -> &'static Mutex<HashMap<String, Forwarder>> {
    static REGISTRY: OnceLock<Mutex<HashMap<String, Forwarder>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The `-http-proxy` URL for a device launch: direct for HTTP
/// proxies, local forwarder URL for SOCKS5 (starting/replacing the
/// forwarder), None when disabled.
pub fn launch_proxy_url(device_id: &str, cfg: Option<&ProxyConfig>) -> Option<String> {
    let cfg = cfg.filter(|c| c.enabled)?;
    if cfg.is_socks5() {
        match ensure_forwarder(device_id, cfg) {
            Ok(port) => Some(format!("http://127.0.0.1:{}", port)),
            Err(e) => {
                eprintln!("SOCKS5 forwarder failed to start: {}", e);
                None
            }
        }
    } else {
        http_proxy_url(cfg)
    }
}

pub fn ensure_forwarder(device_id: &str, cfg: &ProxyConfig) -> Result<u16, String> {
    stop_forwarder(device_id);
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("本地 SOCKS5 转发器监听失败：{}", e))?;
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("本地 SOCKS5 转发器设置失败：{}", e))?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let upstream = cfg.clone();
    let flag = shutdown.clone();
    std::thread::spawn(move || {
        while !flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let upstream = upstream.clone();
                    std::thread::spawn(move || handle_proxy_client(stream, &upstream));
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(_) => break,
            }
        }
    });
    forwarders()
        .lock()
        .unwrap()
        .insert(device_id.to_string(), Forwarder { port, shutdown });
    Ok(port)
}

pub fn stop_forwarder(device_id: &str) {
    if let Some(fwd) = forwarders().lock().unwrap().remove(device_id) {
        fwd.shutdown.store(true, Ordering::Relaxed);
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

/// SOCKS5 CONNECT (RFC 1928 + RFC 1929 auth) to `host:port` via the
/// upstream in `cfg`. Domain names are sent unresolved (ATYP=3).
pub fn socks5_connect(cfg: &ProxyConfig, host: &str, port: u16) -> Result<TcpStream, String> {
    let mut stream = TcpStream::connect((cfg.host.trim(), cfg.port))
        .map_err(|e| format!("连接 SOCKS5 代理 {}:{} 失败：{}", cfg.host, cfg.port, e))?;
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let has_auth = cfg.has_auth();
    // Greeting: version 5, methods [no-auth] or [no-auth, user/pass].
    let greeting: &[u8] = if has_auth { &[5, 2, 0, 2] } else { &[5, 1, 0] };
    stream.write_all(greeting).map_err(|e| e.to_string())?;
    let mut resp = [0u8; 2];
    stream.read_exact(&mut resp).map_err(|e| format!("SOCKS5 握手失败：{}", e))?;
    if resp[0] != 5 {
        return Err("上游不是 SOCKS5 代理（版本字节不对）".into());
    }
    match resp[1] {
        0 => {}
        2 => {
            let user = cfg.username.as_deref().unwrap_or("");
            let pass = cfg.password.as_deref().unwrap_or("");
            if user.len() > 255 || pass.len() > 255 {
                return Err("SOCKS5 账号或密码太长（超过 255 字节）".into());
            }
            let mut auth = vec![1u8, user.len() as u8];
            auth.extend_from_slice(user.as_bytes());
            auth.push(pass.len() as u8);
            auth.extend_from_slice(pass.as_bytes());
            stream.write_all(&auth).map_err(|e| e.to_string())?;
            let mut aresp = [0u8; 2];
            stream.read_exact(&mut aresp).map_err(|e| format!("SOCKS5 认证失败：{}", e))?;
            if aresp[1] != 0 {
                return Err("SOCKS5 账号或密码不正确（认证被拒绝）".into());
            }
        }
        0xff => return Err("SOCKS5 代理拒绝了认证方式（可能需要账号密码）".into()),
        other => return Err(format!("SOCKS5 代理返回了未知认证方式 {}", other)),
    }
    // CONNECT request with domain name.
    if host.len() > 255 {
        return Err("目标域名太长".into());
    }
    let mut req = vec![5u8, 1, 0, 3, host.len() as u8];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&req).map_err(|e| e.to_string())?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).map_err(|e| format!("SOCKS5 连接响应失败：{}", e))?;
    if head[1] != 0 {
        return Err(format!("SOCKS5 连接目标失败（REP={}）", head[1]));
    }
    // Skip bound address.
    let skip = match head[3] {
        1 => 4 + 2,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).map_err(|e| e.to_string())?;
            len[0] as usize + 2
        }
        4 => 16 + 2,
        _ => return Err("SOCKS5 响应地址类型未知".into()),
    };
    let mut buf = vec![0u8; skip];
    stream.read_exact(&mut buf).map_err(|e| e.to_string())?;
    let _ = stream.set_read_timeout(None);
    let _ = stream.set_write_timeout(None);
    Ok(stream)
}

fn handle_proxy_client(mut client: TcpStream, upstream: &ProxyConfig) {
    let _ = client.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    // Read request head (until CRLFCRLF, bounded).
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
        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let mut remote = match socks5_connect(upstream, &host, port) {
        Ok(s) => s,
        Err(_) => {
            let _ = client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
            return;
        }
    };
    if is_connect {
        if client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .is_err()
        {
            return;
        }
    } else if remote.write_all(rewritten.as_bytes()).is_err() {
        return;
    }
    // Any bytes already read past the head belong to the tunnel.
    if buf.len() > head_end && remote.write_all(&buf[head_end..]).is_err() {
        return;
    }
    let _ = client.set_read_timeout(None);
    relay(client, remote);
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
    fn http_proxy_url_encodes_credentials() {
        let cfg = |u: Option<&str>, p: Option<&str>, enabled: bool| ProxyConfig {
            host: "10.0.2.2".into(), port: 8080, enabled, kind: "http".into(),
            username: u.map(|s| s.to_string()), password: p.map(|s| s.to_string()),
        };
        // Host:port only (backward compat).
        assert_eq!(http_proxy_url(&cfg(None, None, true)).as_deref(),
                   Some("http://10.0.2.2:8080"));
        // Username only.
        assert_eq!(http_proxy_url(&cfg(Some("alice"), None, true)).as_deref(),
                   Some("http://alice@10.0.2.2:8080"));
        // Special characters in credentials are percent-encoded.
        assert_eq!(
            http_proxy_url(&cfg(Some("a@b:c"), Some("p@ss/w#rd%"), true)).as_deref(),
            Some("http://a%40b%3Ac:p%40ss%2Fw%23rd%25@10.0.2.2:8080")
        );
        // Disabled proxy -> no launch argument (clear/disable).
        assert_eq!(http_proxy_url(&cfg(Some("alice"), Some("secret"), false)), None);
        // Display never contains the password.
        let d = cfg(Some("alice"), Some("secret"), true).display();
        assert!(d.contains("alice") && !d.contains("secret"), "{}", d);
        // Sanitized copy drops the password.
        assert!(cfg(Some("alice"), Some("secret"), true).sanitized().password.is_none());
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
            let mut greeting = [0u8; 4];
            s.read_exact(&mut greeting).unwrap();
            assert_eq!(greeting, [5, 2, 0, 2]);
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
}
