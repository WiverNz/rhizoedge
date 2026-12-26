//! Outbound e-mail over SMTP with implicit TLS or STARTTLS. Certificates are
//! always verified against the platform trust store; there is no plaintext
//! mode and no switch to skip verification. Only the delivery worker calls it.
use super::delivery::Outcome;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt as _, AsyncRead, AsyncWrite, AsyncWriteExt as _, BufReader};

/// SMTP settings. The password is kept in its own secret file.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub(super) enabled: bool,
    pub(super) host: String,
    pub(super) port: u16,
    /// "starttls" (usually 587) or "tls" (usually 465).
    pub(super) security: String,
    /// Empty: no authentication.
    pub(super) username: String,
    pub(super) from: String,
    pub(super) to: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 587,
            security: "starttls".into(),
            username: String::new(),
            from: String::new(),
            to: Vec::new(),
        }
    }
}

/// A plain address: no display name, no spaces, brackets or line breaks.
pub(super) fn address(a: &str) -> bool {
    a.len() <= 254
        && a.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && !domain.is_empty()
                && !domain.contains('@')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
                && a.bytes()
                    .all(|b| b.is_ascii_graphic() && !b"<>()[]\\,;:\"".contains(&b))
        })
}

fn host(h: &str) -> bool {
    (1..=253).contains(&h.len())
        && h.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
}

impl Config {
    pub(super) fn valid(&self) -> bool {
        let filled =
            host(&self.host) && self.port > 0 && address(&self.from) && !self.to.is_empty();
        matches!(self.security.as_str(), "tls" | "starttls")
            && (self.host.is_empty() || host(&self.host))
            && self.username.len() <= 254
            && self.username.bytes().all(|b| b.is_ascii_graphic())
            && (self.from.is_empty() || address(&self.from))
            && self.to.len() <= 10
            && self
                .to
                .iter()
                .enumerate()
                .all(|(i, a)| address(a) && !self.to[..i].contains(a))
            && (!self.enabled || filled)
    }
}

fn tls(roots: Option<rustls::RootCertStore>) -> Result<rustls::ClientConfig, rustls::Error> {
    use rustls_platform_verifier::BuilderVerifierExt as _;
    let builder = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?;
    Ok(match roots {
        Some(roots) => builder.with_root_certificates(roots).with_no_client_auth(),
        None => builder.with_platform_verifier()?.with_no_client_auth(),
    })
}

struct Session<S> {
    io: BufReader<S>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Session<S> {
    /// A reply's code, after all continuation lines.
    async fn reply(&mut self) -> std::io::Result<u16> {
        let mut total = 0;
        loop {
            let mut line = String::new();
            let n = (&mut self.io).take(1024).read_line(&mut line).await?;
            total += n;
            if n == 0 || total > 16384 || line.len() < 4 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            let code = line[..3]
                .parse::<u16>()
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
            if line.as_bytes()[3] != b'-' {
                return Ok(code);
            }
        }
    }
    async fn command(&mut self, line: &str) -> std::io::Result<u16> {
        let w = self.io.get_mut();
        w.write_all(line.as_bytes()).await?;
        w.write_all(b"\r\n").await?;
        w.flush().await?;
        self.reply().await
    }
}

use tokio::io::AsyncReadExt as _;

/// Classify a reply that is not the one expected: 4xx can pass, 5xx will not.
fn refused(code: u16) -> Outcome {
    if (400..500).contains(&code) {
        Outcome::Retry(0)
    } else {
        Outcome::Failed
    }
}

/// One RFC 5322 message, base64 body so that no line can end the DATA phase.
pub(super) fn message(from: &str, to: &str, subject: &str, body: &str, id: i64, at: i64) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    let date = chrono::DateTime::from_timestamp_millis(at)
        .unwrap_or_default()
        .to_rfc2822();
    let domain = from.rsplit_once('@').map_or("localhost", |(_, d)| d);
    let encoded = b64.encode(body.as_bytes());
    let lines: Vec<&str> = encoded
        .as_bytes()
        .chunks(76)
        .map(|c| std::str::from_utf8(c).unwrap_or_default())
        .collect();
    format!(
        "From: Rhizo Edge <{from}>\r\nTo: <{to}>\r\nSubject: =?UTF-8?B?{}?=\r\nDate: {date}\r\nMessage-ID: <rhizo-{id}-{at}@{domain}>\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\nAuto-Submitted: auto-generated\r\n\r\n{}\r\n",
        b64.encode(subject.as_bytes()),
        lines.join("\r\n")
    )
}

/// Send one message to one recipient. Never logs the password.
pub(super) async fn send(
    c: &Config,
    password: Option<&str>,
    to: &str,
    content: &str,
    roots: Option<rustls::RootCertStore>,
    timeout: Duration,
) -> Outcome {
    match tokio::time::timeout(timeout, session(c, password, to, content, roots)).await {
        Ok(Ok(outcome)) => outcome,
        // Network, TLS and certificate trouble: retried within the limit.
        Ok(Err(_)) | Err(_) => Outcome::Retry(0),
    }
}

async fn session(
    c: &Config,
    password: Option<&str>,
    to: &str,
    content: &str,
    roots: Option<rustls::RootCertStore>,
) -> std::io::Result<Outcome> {
    let config = Arc::new(tls(roots).map_err(std::io::Error::other)?);
    let name = rustls::pki_types::ServerName::try_from(c.host.clone())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::TcpStream::connect((c.host.as_str(), c.port)),
    )
    .await
    .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))??;
    let connector = tokio_rustls::TlsConnector::from(config);
    if c.security == "tls" {
        let mut s = Session {
            io: BufReader::new(connector.connect(name, tcp).await?),
        };
        if s.reply().await? != 220 {
            return Ok(Outcome::Retry(0));
        }
        return transaction(&mut s, c, password, to, content).await;
    }
    let mut plain = Session {
        io: BufReader::new(tcp),
    };
    if plain.reply().await? != 220 {
        return Ok(Outcome::Retry(0));
    }
    let code = plain.command("EHLO rhizo-hub").await?;
    if code != 250 {
        return Ok(refused(code));
    }
    if plain.command("STARTTLS").await? != 220 {
        // A server without STARTTLS is never used in the clear.
        return Ok(Outcome::Failed);
    }
    let mut s = Session {
        io: BufReader::new(connector.connect(name, plain.io.into_inner()).await?),
    };
    transaction(&mut s, c, password, to, content).await
}

/// EHLO over TLS, optional AUTH PLAIN, one envelope and the message.
async fn transaction<S: AsyncRead + AsyncWrite + Unpin>(
    s: &mut Session<S>,
    c: &Config,
    password: Option<&str>,
    to: &str,
    content: &str,
) -> std::io::Result<Outcome> {
    let code = s.command("EHLO rhizo-hub").await?;
    if code != 250 {
        return Ok(refused(code));
    }
    if !c.username.is_empty() {
        let secret = format!("\0{}\0{}", c.username, password.unwrap_or_default());
        let code = s
            .command(&format!(
                "AUTH PLAIN {}",
                base64::engine::general_purpose::STANDARD.encode(secret)
            ))
            .await?;
        if code != 235 {
            // Wrong credentials do not get better by retrying.
            return Ok(if code == 454 {
                Outcome::Retry(0)
            } else {
                Outcome::Failed
            });
        }
    }
    for (line, ok) in [
        (format!("MAIL FROM:<{}>", c.from), 250),
        (format!("RCPT TO:<{to}>"), 250),
        ("DATA".into(), 354),
    ] {
        let code = s.command(&line).await?;
        if code != ok && !(ok == 250 && code == 251) {
            return Ok(refused(code));
        }
    }
    s.io.get_mut().write_all(content.as_bytes()).await?;
    let code = s.command(".").await?;
    let _ = s.command("QUIT").await;
    Ok(if code == 250 {
        Outcome::Sent
    } else {
        refused(code)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    const T: Duration = Duration::from_secs(10);
    use std::sync::Mutex;
    use tokio::io::AsyncWrite;

    /// A minimal SMTP server: implicit TLS or STARTTLS, AUTH PLAIN, records
    /// every command and the message, refuses a wrong password.
    async fn server(implicit: bool) -> (u16, rustls::RootCertStore, Arc<Mutex<Vec<String>>>) {
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = cert.cert.der().clone();
        let key =
            rustls::pki_types::PrivateKeyDer::try_from(cert.signing_key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key)
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
        let mut roots = rustls::RootCertStore::empty();
        roots.add(der).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.unwrap();
                let (acceptor, log) = (acceptor.clone(), log.clone());
                tokio::spawn(async move {
                    if implicit {
                        let Ok(tls) = acceptor.accept(tcp).await else {
                            return;
                        };
                        dialog(BufReader::new(tls), &log, true).await;
                    } else {
                        let mut plain = BufReader::new(tcp);
                        if !dialog_plain(&mut plain, &log).await {
                            return;
                        }
                        let Ok(tls) = acceptor.accept(plain.into_inner()).await else {
                            return;
                        };
                        dialog(BufReader::new(tls), &log, false).await;
                    }
                });
            }
        });
        (port, roots, seen)
    }

    async fn say<S: AsyncWrite + Unpin>(s: &mut S, line: &str) {
        s.write_all(format!("{line}\r\n").as_bytes()).await.unwrap();
    }

    /// Greeting, EHLO and STARTTLS in the clear. AUTH or MAIL here is refused.
    async fn dialog_plain(
        io: &mut BufReader<tokio::net::TcpStream>,
        log: &Mutex<Vec<String>>,
    ) -> bool {
        say(io.get_mut(), "220 test").await;
        loop {
            let mut line = String::new();
            if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                return false;
            }
            let line = line.trim_end().to_owned();
            log.lock().unwrap().push(format!("plain {line}"));
            if line.starts_with("EHLO") {
                say(io.get_mut(), "250-test").await;
                say(io.get_mut(), "250 STARTTLS").await;
            } else if line == "STARTTLS" {
                say(io.get_mut(), "220 go").await;
                return true;
            } else {
                say(io.get_mut(), "530 TLS first").await;
            }
        }
    }

    async fn dialog<S: AsyncRead + AsyncWrite + Unpin>(
        mut io: BufReader<S>,
        log: &Mutex<Vec<String>>,
        greet: bool,
    ) {
        if greet {
            say(io.get_mut(), "220 test").await;
        }
        let mut data = false;
        loop {
            let mut line = String::new();
            if io.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end().to_owned();
            log.lock().unwrap().push(line.clone());
            if data {
                if line == "." {
                    data = false;
                    say(io.get_mut(), "250 queued").await;
                }
                continue;
            }
            let reply = match line.split(' ').next().unwrap_or_default() {
                "EHLO" => "250-test\r\n250 AUTH PLAIN",
                "AUTH" => {
                    let expected =
                        base64::engine::general_purpose::STANDARD.encode("\0rhizo\0s3cret");
                    if line.ends_with(&expected) {
                        "235 ok"
                    } else {
                        "535 no"
                    }
                }
                "MAIL" | "RCPT" => "250 ok",
                "DATA" => {
                    data = true;
                    "354 go"
                }
                "QUIT" => "221 bye",
                _ => "500 what",
            };
            say(io.get_mut(), reply).await;
        }
    }

    fn config(port: u16, security: &str) -> Config {
        Config {
            enabled: true,
            host: "localhost".into(),
            port,
            security: security.into(),
            username: "rhizo".into(),
            from: "hub@example.test".into(),
            to: vec!["owner@example.test".into()],
        }
    }

    #[tokio::test]
    async fn tls_starttls_auth_and_trust() {
        let body = message(
            "hub@example.test",
            "owner@example.test",
            "Rhizo Edge · Тест",
            "Привет\n.\nend",
            9,
            1_700_000_000_000,
        );
        for security in ["tls", "starttls"] {
            let (port, roots, seen) = server(security == "tls").await;
            let c = config(port, security);
            let sent = send(
                &c,
                Some("s3cret"),
                "owner@example.test",
                &body,
                Some(roots.clone()),
                T,
            )
            .await;
            assert!(matches!(sent, Outcome::Sent), "{security}");
            let log = seen.lock().unwrap().clone();
            assert!(log.iter().any(|l| l == "RCPT TO:<owner@example.test>"));
            // Credentials only ever went over TLS.
            assert!(!log.iter().any(|l| l.starts_with("plain AUTH")));
            assert!(log.iter().any(|l| l.starts_with("Subject: =?UTF-8?B?")));
            // A wrong password is a permanent failure, not a retry loop.
            assert!(matches!(
                send(
                    &c,
                    Some("nope"),
                    "owner@example.test",
                    &body,
                    Some(roots),
                    T
                )
                .await,
                Outcome::Failed
            ));
            // The platform trust store does not know this test certificate.
            assert!(!matches!(
                send(&c, Some("s3cret"), "owner@example.test", &body, None, T).await,
                Outcome::Sent
            ));
        }
    }

    /// A server that accepts and never greets: the session ends at its limit.
    #[tokio::test]
    async fn silent_server_times_out() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                held.push(s);
            }
        });
        let started = std::time::Instant::now();
        let out = send(
            &config(port, "tls"),
            None,
            "owner@example.test",
            "x",
            None,
            Duration::from_millis(300),
        )
        .await;
        assert!(matches!(out, Outcome::Retry(_)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// A certificate from a trusted root but for another name is refused.
    #[tokio::test]
    async fn certificate_for_another_name_is_refused() {
        let (port, roots, seen) = server(true).await;
        let mut c = config(port, "tls");
        c.host = "127.0.0.1".into();
        let out = send(
            &c,
            Some("s3cret"),
            "owner@example.test",
            "x",
            Some(roots),
            T,
        )
        .await;
        assert!(!matches!(out, Outcome::Sent));
        assert!(
            !seen.lock().unwrap().iter().any(|l| l.starts_with("AUTH")),
            "no credentials before a valid TLS session"
        );
    }

    #[test]
    fn validation() {
        assert!(address("a.b+c@example.org") && !address("a b@x.y") && !address("x@y\r\nBcc: z@w"));
        let mut c = config(587, "starttls");
        assert!(c.valid());
        c.security = "plain".into();
        assert!(!c.valid());
        c.security = "tls".into();
        c.to.push("owner@example.test".into());
        assert!(!c.valid(), "duplicate recipient");
        assert!(Config::default().valid());
    }
}
