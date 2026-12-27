// beta.168: proxy paste auto-parse.
//
// Users buy proxies in many shapes and paste the whole string
// into whichever field is focused. Recognise the common ones
// and fill protocol/host/port/username/password in one go:
//
//   socks5://user:pass@host:port      http://user:pass@host:port
//   https://user:pass@host:port       socks://host:port
//   user:pass@host:port               host:port:user:pass
//   host:port@user:pass               host:port
//   [ipv6]:port:user:pass             user:pass@[ipv6]:port
//   host port user pass               (whitespace list form)
//
// Percent-encoded credentials (user%40name:p%40ss) are decoded.
// Anything that does not clearly carry host+port returns null
// so manual entry (typing a host, pasting a lone password,
// user:pass with no host) is never disturbed. The parsed
// password is only returned to the caller for the password
// field; it is never logged here.

export interface ParsedProxy {
  kind?: 'http' | 'socks5';
  host: string;
  port: number;
  username?: string;
  password?: string;
}

function decode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

function validPort(s: string): number | null {
  if (!/^\d{1,5}$/.test(s)) return null;
  const n = Number(s);
  return n >= 1 && n <= 65535 ? n : null;
}

function validHost(host: string): boolean {
  if (!host || host.length > 253) return false;
  if (/\s/.test(host)) return false;
  // IPv6 literal (brackets stripped by caller) or hostname/IPv4.
  if (host.includes(':')) return /^[0-9a-fA-F:]+$/.test(host);
  return /^[A-Za-z0-9._-]+$/.test(host) && /[A-Za-z0-9]/.test(host);
}

/** Split "host:port" / "[ipv6]:port" tail; null when malformed. */
function splitHostPort(s: string): { host: string; port: number } | null {
  let host: string;
  let portStr: string;
  if (s.startsWith('[')) {
    const close = s.indexOf(']');
    if (close < 0 || s[close + 1] !== ':') return null;
    host = s.slice(1, close);
    portStr = s.slice(close + 2);
  } else {
    const idx = s.lastIndexOf(':');
    if (idx <= 0) return null;
    host = s.slice(0, idx);
    portStr = s.slice(idx + 1);
    // Bare IPv6 without brackets is ambiguous with host:port;
    // only accept it when the head still looks like a host
    // (no extra colons) — bracketed form covers real IPv6.
    if (host.includes(':')) return null;
  }
  const port = validPort(portStr);
  if (port === null || !validHost(host)) return null;
  return { host, port };
}

/** Split "user:pass" (password may itself contain ':'). */
function splitUserPass(s: string): { username: string; password?: string } | null {
  const idx = s.indexOf(':');
  if (idx < 0) {
    return s ? { username: decode(s) } : null;
  }
  const username = decode(s.slice(0, idx));
  if (!username) return null;
  return { username, password: decode(s.slice(idx + 1)) };
}

export function parseProxyPaste(raw: string): ParsedProxy | null {
  if (!raw) return null;
  let text = raw.trim();
  // Strip one pair of surrounding quotes from copied strings.
  if (text.length >= 2 && ((text[0] === '"' && text.endsWith('"')) || (text[0] === "'" && text.endsWith("'")))) {
    text = text.slice(1, -1).trim();
  }
  if (!text) return null;

  // Whitespace list form: "host port" / "host port user pass".
  // Only when there is no scheme/@/colon structure to parse.
  if (/\s/.test(text) && !text.includes('://') && !text.includes('@')) {
    const parts = text.split(/\s+/).filter(Boolean);
    if (parts.length === 2 || parts.length === 4) {
      const port = validPort(parts[1]);
      if (port !== null && validHost(parts[0])) {
        const out: ParsedProxy = { host: parts[0], port };
        if (parts.length === 4) {
          out.username = decode(parts[2]);
          out.password = decode(parts[3]);
        }
        return out;
      }
    }
    // Multi-line paste: parse the first line only.
    text = text.split(/\s+/)[0];
  } else {
    text = text.split(/\s+/)[0];
  }

  let kind: ParsedProxy['kind'];
  const scheme = /^([a-zA-Z][a-zA-Z0-9+.-]*):\/\/(.+)$/.exec(text);
  if (scheme) {
    const name = scheme[1].toLowerCase();
    if (name === 'socks5' || name === 'socks' || name === 'socks5h') kind = 'socks5';
    else if (name === 'http' || name === 'https') kind = 'http';
    else return null; // unknown scheme: leave manual entry alone
    text = scheme[2];
    // Drop any path/query/fragment after the authority.
    text = text.split(/[/?#]/)[0];
  }

  // user:pass@host:port — last '@' separates credentials from
  // host (passwords may contain '@' when not encoded).
  // host:port@user:pass — recognised when the left side is a
  // valid host:port and the right side is not.
  if (text.includes('@')) {
    const at = text.lastIndexOf('@');
    const left = text.slice(0, at);
    const right = text.slice(at + 1);
    const rightHp = splitHostPort(right);
    if (rightHp) {
      const cred = splitUserPass(left);
      if (!cred) return null;
      return { kind, ...rightHp, ...cred };
    }
    const leftHp = splitHostPort(left);
    if (leftHp) {
      const cred = splitUserPass(right);
      if (!cred) return null;
      return { kind, ...leftHp, ...cred };
    }
    return null;
  }

  // host:port:user:pass (password may contain ':').
  // Bracketed IPv6 first: [..]:port:user:pass
  if (text.startsWith('[')) {
    const close = text.indexOf(']');
    if (close > 0 && text[close + 1] === ':') {
      const rest = text.slice(close + 2).split(':');
      const port = validPort(rest[0] ?? '');
      const host = text.slice(1, close);
      if (port !== null && validHost(host)) {
        if (rest.length === 1) return { kind, host, port };
        if (rest.length >= 3) {
          return {
            kind, host, port,
            username: decode(rest[1]),
            password: decode(rest.slice(2).join(':')),
          };
        }
        return null;
      }
    }
    return null;
  }
  const parts = text.split(':');
  if (parts.length >= 4) {
    const port = validPort(parts[1]);
    if (port !== null && validHost(parts[0]) && parts[2]) {
      return {
        kind,
        host: parts[0],
        port,
        username: decode(parts[2]),
        password: decode(parts.slice(3).join(':')),
      };
    }
    return null;
  }
  if (parts.length === 2) {
    const hp = splitHostPort(text);
    return hp ? { kind, ...hp } : null;
  }
  // 1 part (lone host/password) or 3 parts (ambiguous
  // host:port:user without password is not a common format,
  // and user:pass:extra must not be guessed): manual entry.
  return null;
}
