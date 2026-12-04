//! Pure-Rust HTTP/1.1 & HTTPS (`rustls`) symbol-server client with local disk caching.
//! Zero `Command::new` subprocesses and zero Apple/OS-native TLS framework FFI.

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use rustls_pki_types::{CertificateDer, ServerName};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct HttpSymbolClient {
    base_url: String,
    cache_dir: PathBuf,
    tls_config: Option<Arc<ClientConfig>>,
}

impl HttpSymbolClient {
    pub fn new(base_url: &str) -> Self {
        let cache_dir = std::env::var("XTOOLS_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("ios-xtools-symcache"));
        let tls_config = if base_url.starts_with("https://") {
            build_tls_config().ok().map(Arc::new)
        } else {
            None
        };
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            cache_dir,
            tls_config,
        }
    }

    /// Attempt to fetch symbol payload bytes for `(uuid, image_name)` from standard server layouts,
    /// caching successful hits on local disk.
    pub fn fetch_for_uuid(&self, uuid: &[u8; 16], image_name: &str) -> Option<Vec<u8>> {
        let hex = crate::format_uuid_hex(uuid);
        let (shard, rest) = (&hex[..2], &hex[2..]);

        // 1. Check local cache first
        let cached_xsym = self.cache_dir.join(shard).join(format!("{rest}.symcache"));
        if let Ok(bytes) = std::fs::read(&cached_xsym) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }

        // 2. Probe standardized URL layouts in priority order
        let bp_id = crate::format_breakpad_id(uuid);
        let base = &self.base_url;
        let mut candidates = vec![
            format!("{base}/symbols/{shard}/{rest}.xsym.gz"),
            format!("{base}/{shard}/{rest}.xsym.gz"),
            format!("{base}/symbols/{shard}/{rest}.sym.gz"),
            format!("{base}/symbols/{shard}/{rest}.xsym"),
            format!("{base}/symbols/{shard}/{rest}.sym"),
            format!("{base}/buildid/{hex}/debuginfo"),
        ];
        if !image_name.is_empty() {
            candidates.push(format!("{base}/{image_name}/{bp_id}/{image_name}.sym"));
        }

        for url in candidates {
            if let Ok(Some(body)) = self.http_get(&url, 4) {
                if !body.is_empty() {
                    if let Some(parent) = cached_xsym.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    let _ = std::fs::write(&cached_xsym, &body);
                    return Some(body);
                }
            }
        }
        None
    }

    fn http_get(&self, url: &str, redirects_left: u8) -> Result<Option<Vec<u8>>> {
        let parsed = ParsedUrl::parse(url)?;
        let addr_str = format!("{}:{}", parsed.host, parsed.port);
        let sock_addr = addr_str
            .to_socket_addrs()
            .with_context(|| format!("resolve {addr_str}"))?
            .next()
            .ok_or_else(|| anyhow!("no socket address for {addr_str}"))?;

        let stream = TcpStream::connect_timeout(&sock_addr, Duration::from_secs(10))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

        let req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: ios-xtools/0.1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n",
            parsed.path_and_query, parsed.host_header
        );

        let resp = if parsed.https {
            let cfg = match &self.tls_config {
                Some(c) => Arc::clone(c),
                None => Arc::new(build_tls_config()?),
            };
            let server_name = ServerName::try_from(parsed.host.clone())
                .map_err(|_| anyhow!("invalid TLS SNI host '{}'", parsed.host))?;
            let conn = ClientConnection::new(cfg, server_name)?;
            let mut tls_stream = StreamOwned::new(conn, stream);
            tls_stream.write_all(req.as_bytes())?;
            tls_stream.flush()?;
            read_http_response(&mut tls_stream)?
        } else {
            let mut tcp = stream;
            tcp.write_all(req.as_bytes())?;
            tcp.flush()?;
            read_http_response(&mut tcp)?
        };

        match resp.status {
            200 => Ok(Some(resp.body)),
            301 | 302 | 303 | 307 | 308 if redirects_left > 0 => {
                if let Some(loc) = resp.location {
                    let next_url = if loc.starts_with("http://") || loc.starts_with("https://") {
                        loc
                    } else if loc.starts_with('/') {
                        format!(
                            "{}://{}{}",
                            if parsed.https { "https" } else { "http" },
                            parsed.host_header,
                            loc
                        )
                    } else {
                        return Ok(None);
                    };
                    self.http_get(&next_url, redirects_left - 1)
                } else {
                    Ok(None)
                }
            }
            404 => Ok(None),
            code => Err(anyhow!("HTTP {code} from {url}")),
        }
    }
}

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    host_header: String,
    path_and_query: String,
}

impl ParsedUrl {
    fn parse(url: &str) -> Result<Self> {
        let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(anyhow!("unsupported URL scheme: {url}"));
        };
        let (authority, path_q) = match rest.find('/') {
            Some(pos) => (&rest[..pos], &rest[pos..]),
            None => (rest, "/"),
        };
        let default_port = if https { 443 } else { 80 };
        let (host, port) = if let Some(colon) = authority.rfind(':') {
            if authority.ends_with(']') {
                (authority.trim_matches(['[', ']']).to_string(), default_port)
            } else {
                let p: u16 = authority[colon + 1..]
                    .parse()
                    .with_context(|| format!("bad port in {url}"))?;
                (
                    authority[..colon].trim_matches(['[', ']']).to_string(),
                    p,
                )
            }
        } else {
            (authority.trim_matches(['[', ']']).to_string(), default_port)
        };
        Ok(Self {
            https,
            host,
            port,
            host_header: authority.to_string(),
            path_and_query: path_q.to_string(),
        })
    }
}

struct HttpResponse {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
}

fn read_http_response<R: Read>(stream: &mut R) -> Result<HttpResponse> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("malformed HTTP status line"))?
        .parse()?;

    let mut content_len: Option<usize> = None;
    let mut chunked = false;
    let mut location: Option<String> = None;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_len = val.parse().ok();
            } else if key.eq_ignore_ascii_case("transfer-encoding")
                && val.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            } else if key.eq_ignore_ascii_case("location") {
                location = Some(val.to_string());
            }
        }
    }

    let mut body = Vec::new();
    if status == 200 {
        if chunked {
            loop {
                let mut sz_line = String::new();
                reader.read_line(&mut sz_line)?;
                let hex_part = sz_line
                    .trim()
                    .split(';')
                    .next()
                    .unwrap_or("0");
                let chunk_sz = usize::from_str_radix(hex_part, 16).unwrap_or(0);
                if chunk_sz == 0 {
                    break;
                }
                let start = body.len();
                body.resize(start + chunk_sz, 0);
                reader.read_exact(&mut body[start..])?;
                let mut crlf = String::new();
                let _ = reader.read_line(&mut crlf);
            }
        } else if let Some(len) = content_len {
            body.resize(len, 0);
            reader.read_exact(&mut body)?;
        } else {
            reader.read_to_end(&mut body)?;
        }
    }
    Ok(HttpResponse {
        status,
        location,
        body,
    })
}

fn build_tls_config() -> Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    let mut cert_paths: Vec<PathBuf> = Vec::new();
    if let Ok(custom) = std::env::var("XTOOLS_CA_CERT").or_else(|_| std::env::var("SSL_CERT_FILE")) {
        cert_paths.push(PathBuf::from(custom));
    }
    for sys_path in [
        "/etc/ssl/certs/ca-certificates.crt",
        "/etc/pki/tls/certs/ca-bundle.crt",
        "/etc/ssl/cert.pem",
        "/etc/ssl/ca-bundle.pem",
    ] {
        cert_paths.push(PathBuf::from(sys_path));
    }
    for p in cert_paths {
        if p.is_file() {
            if let Ok(pem_text) = std::fs::read_to_string(&p) {
                for der in parse_pem_certs(&pem_text) {
                    let _ = roots.add(der);
                }
                if !roots.is_empty() {
                    break;
                }
            }
        }
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(cfg)
}

fn parse_pem_certs(pem: &str) -> Vec<CertificateDer<'static>> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = pem;
    while let Some(s) = rest.find(BEGIN) {
        let after = &rest[s + BEGIN.len()..];
        let Some(e) = after.find(END) else {
            break;
        };
        let b64: String = after[..e]
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if let Ok(der) = base64::engine::general_purpose::STANDARD.decode(&b64) {
            out.push(CertificateDer::from(der));
        }
        rest = &after[e + END.len()..];
    }
    out
}
