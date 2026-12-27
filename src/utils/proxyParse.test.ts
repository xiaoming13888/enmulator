// beta.168 unit tests for the proxy paste parser.
// Run: bun test src/utils/proxyParse.test.ts
// (bun:test types are not in this repo; ts-ignore keeps tsc green.)
// @ts-ignore
import { describe, expect, test } from 'bun:test';
import { parseProxyPaste } from './proxyParse';

describe('parseProxyPaste', () => {
  test('host:port:user:pass', () => {
    expect(parseProxyPaste('proxy.example.com:1080:alice:secret')).toEqual({
      kind: undefined, host: 'proxy.example.com', port: 1080,
      username: 'alice', password: 'secret',
    });
  });

  test('user:pass@host:port', () => {
    expect(parseProxyPaste('alice:secret@proxy.example.com:8080')).toEqual({
      kind: undefined, host: 'proxy.example.com', port: 8080,
      username: 'alice', password: 'secret',
    });
  });

  test('socks5:// and http:// and https:// schemes set kind', () => {
    expect(parseProxyPaste('socks5://alice:secret@1.2.3.4:1080')).toEqual({
      kind: 'socks5', host: '1.2.3.4', port: 1080,
      username: 'alice', password: 'secret',
    });
    expect(parseProxyPaste('http://alice:secret@1.2.3.4:8080')?.kind).toBe('http');
    expect(parseProxyPaste('https://alice:secret@1.2.3.4:8443')?.kind).toBe('http');
    expect(parseProxyPaste('socks5://1.2.3.4:1080')).toEqual({
      kind: 'socks5', host: '1.2.3.4', port: 1080,
    });
  });

  test('host:port alone and host:port@user:pass', () => {
    expect(parseProxyPaste('1.2.3.4:3128')).toEqual({
      kind: undefined, host: '1.2.3.4', port: 3128,
    });
    expect(parseProxyPaste('1.2.3.4:3128@alice:secret')).toEqual({
      kind: undefined, host: '1.2.3.4', port: 3128,
      username: 'alice', password: 'secret',
    });
  });

  test('percent-encoded credentials are decoded', () => {
    const p = parseProxyPaste('socks5://user%40mail:p%40ss%3Aword@host.example:1080');
    expect(p?.username).toBe('user@mail');
    expect(p?.password).toBe('p@ss:word');
  });

  test('password may contain colons and @', () => {
    expect(parseProxyPaste('host.example:1080:alice:p:a:ss')?.password).toBe('p:a:ss');
    expect(parseProxyPaste('alice:p@ss@host.example:1080')?.password).toBe('p@ss');
  });

  test('whitespace, quotes and trailing path are trimmed', () => {
    expect(parseProxyPaste('  socks5://alice:secret@host.example:1080/  ')?.host)
      .toBe('host.example');
    expect(parseProxyPaste('"host.example:1080:alice:secret"')?.port).toBe(1080);
    expect(parseProxyPaste('host.example 1080 alice secret')).toEqual({
      host: 'host.example', port: 1080, username: 'alice', password: 'secret',
    });
  });

  test('bracketed IPv6 forms', () => {
    expect(parseProxyPaste('[2001:db8::1]:1080:alice:secret')).toEqual({
      kind: undefined, host: '2001:db8::1', port: 1080,
      username: 'alice', password: 'secret',
    });
    expect(parseProxyPaste('alice:secret@[2001:db8::1]:1080')?.host).toBe('2001:db8::1');
  });

  test('manual entry is not disturbed', () => {
    expect(parseProxyPaste('')).toBeNull();
    expect(parseProxyPaste('just-a-hostname')).toBeNull();
    expect(parseProxyPaste('lonepassword')).toBeNull();
    expect(parseProxyPaste('alice:secret')).toBeNull(); // no host/port
    expect(parseProxyPaste('host.example:notaport')).toBeNull();
    expect(parseProxyPaste('host.example:99999')).toBeNull();
    expect(parseProxyPaste('host.example:0')).toBeNull();
    expect(parseProxyPaste('ftp://alice:secret@host.example:21')).toBeNull();
  });
});
