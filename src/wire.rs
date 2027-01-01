// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! A connection to a mail server, line by line, for `imap` and `smtp`.
//!
//! TLS 1.2 or newer with the certificate and host name verified against the system's roots. The
//! server may be hostile: everything it sends is limited in size and in time.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::Arc,
    time::{Duration, Instant},
};

use rustls::{ClientConfig, ClientConnection, crypto::aws_lc_rs, pki_types::ServerName};
use rustls_platform_verifier::BuilderVerifierExt;

use crate::i18n::{Text, TextValue};

const TESTING: bool = cfg!(test); // the tests do not wait a minute
const CONNECT: Duration = Duration::from_secs(15); // for each of a server's first addresses
const ADDRESSES: usize = 4;
const SILENCE: Duration = Duration::from_secs(if TESTING { 2 } else { 60 }); // between two bytes
/// For one command and its answer.
pub const ANSWER: Duration = Duration::from_secs(if TESTING { 4 } else { 120 });
/// For saying goodbye, when everything that matters is done.
pub const GOODBYE: Duration = Duration::from_secs(5);
const SESSION: Duration = Duration::from_secs(12 * 3600);
const SESSION_BYTES: u64 = if TESTING { 80 << 20 } else { 16 << 30 }; // millions of headers

/// What went wrong. Each is a sentence for the Operator (`text`).
#[derive(Debug)]
pub enum Fault {
    Certificate(String),
    Tls(TextValue),
    Late,
    Unreachable(TextValue),
    /// The server answered, and the answer was no.
    Refused(TextValue),
    TooMuch,
    Odd,
}

impl From<rustls::Error> for Fault {
    fn from(error: rustls::Error) -> Self {
        match error {
            rustls::Error::InvalidCertificate(error) => Self::Certificate(error.to_string()),
            error => Self::Tls(error.to_string().into()),
        }
    }
}

impl From<io::Error> for Fault {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => return Self::Late,
            io::ErrorKind::QuotaExceeded => return Self::TooMuch,
            io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::BrokenPipe => return Self::closed(),
            _ => {}
        }
        match error.downcast::<rustls::Error>() {
            Ok(error) => error.into(),
            Err(error) => {
                let text = error.to_string();
                Self::Unreachable(text.split(" (os error").next().unwrap_or_default().into())
            }
        }
    }
}

impl Fault {
    pub fn closed() -> Self {
        Self::Unreachable(Text::new("the server closed the connection").into())
    }

    /// The server's own words, short and on one line.
    pub fn refused(words: &str) -> Self {
        let words: String = words.chars().map(|char| if char.is_control() { ' ' } else { char }).take(300).collect();
        Self::Refused(words.trim().trim_end_matches('.').into())
    }

    /// A plain sentence; `what` is "IMAP" or "SMTP".
    pub fn text(self, what: &str, host: &str, port: i64) -> Text {
        let (sentence, error) = match self {
            Self::Certificate(error) => (
                "The {what} server {host}:{port} sent a certificate that could not be verified ({error}). Check the \
                 host name.",
                Some(error.into()),
            ),
            Self::Tls(error) => (
                "TLS with the {what} server {host}:{port} failed: {error}. Check the port and security setting.",
                Some(error),
            ),
            Self::Late => ("The {what} server {host}:{port} did not answer in time.", None),
            Self::Unreachable(error) => ("Could not reach the {what} server {host}:{port}: {error}.", Some(error)),
            Self::Refused(error) => ("The {what} server {host}:{port} refused a command: {error}.", Some(error)),
            Self::TooMuch => ("The {what} server {host}:{port} sent more than Unlist accepts.", None),
            Self::Odd => ("The {what} server {host}:{port} sent an answer that Unlist does not understand.", None),
        };
        let text = Text::new(sentence).with("what", what).with("host", host).with("port", port);
        match error {
            Some(error) => text.with("error", error),
            None => text,
        }
    }
}

/// The TCP connection. Its limits lie below TLS, so nothing can get around them.
struct Socket {
    tcp: TcpStream,
    deadline: Instant,
    end: Instant,
    bytes_left: u64,
}

impl Socket {
    fn patience(&self) -> io::Result<Duration> {
        let left = self.deadline.min(self.end).saturating_duration_since(Instant::now());
        if left.is_zero() { Err(io::ErrorKind::TimedOut.into()) } else { Ok(left.min(SILENCE)) }
    }
}

impl Read for Socket {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(self.patience()?))?;
        let count = self.tcp.read(into)?;
        self.bytes_left = self.bytes_left.checked_sub(count as u64).ok_or(io::ErrorKind::QuotaExceeded)?;
        Ok(count)
    }
}

impl Write for Socket {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(Some(self.patience()?))?;
        self.tcp.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

/// The socket, with TLS once it is set up.
struct Pipe {
    socket: Socket,
    tls: Option<ClientConnection>,
}

impl Read for Pipe {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        match &mut self.tls {
            Some(tls) => rustls::Stream::new(tls, &mut self.socket).read(into),
            None => self.socket.read(into),
        }
    }
}

pub struct Wire(BufReader<Pipe>);

impl Wire {
    /// Connect, without TLS yet: call `secure` before anything else, or after STARTTLS.
    pub fn connect(host: &str, port: i64) -> Result<Self, Fault> {
        let mut problem = io::Error::from(io::ErrorKind::AddrNotAvailable);
        for address in (host, u16::try_from(port).unwrap_or(0)).to_socket_addrs()?.take(ADDRESSES) {
            match TcpStream::connect_timeout(&address, CONNECT) {
                Ok(tcp) => {
                    tcp.set_nodelay(true)?;
                    let now = Instant::now();
                    let socket = Socket { tcp, deadline: now + ANSWER, end: now + SESSION, bytes_left: SESSION_BYTES };
                    return Ok(Self(BufReader::new(Pipe { socket, tls: None })));
                }
                Err(error) => problem = error,
            }
        }
        Err(problem.into())
    }

    /// Set up TLS, and verify the certificate and the host name.
    pub fn secure(&mut self, host: &str) -> Result<(), Fault> {
        if !self.0.buffer().is_empty() {
            return Err(Fault::Odd); // sent before TLS, by anyone on the way: it must not count as said within it
        }
        let name = ServerName::try_from(host.to_owned()).map_err(|error| Fault::Tls(error.to_string().into()))?;
        let mut tls = ClientConnection::new(Arc::new(config()?), name)?;
        let pipe = self.0.get_mut();
        while tls.is_handshaking() {
            if let Err(error) = tls.complete_io(&mut pipe.socket) {
                let _ = pipe.socket.tcp.shutdown(Shutdown::Both); // nothing may follow without TLS
                return Err(error.into());
            }
        }
        pipe.tls = Some(tls);
        Ok(())
    }

    /// How long the next reads and writes may take together.
    pub fn allow(&mut self, time: Duration) {
        self.0.get_mut().socket.deadline = Instant::now() + time;
    }

    pub fn say(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        let Pipe { socket, tls } = self.0.get_mut();
        match tls {
            Some(tls) => {
                let mut stream = rustls::Stream::new(tls, socket);
                stream.write_all(bytes)?;
                stream.flush()?;
            }
            None => socket.write_all(bytes)?,
        }
        Ok(())
    }

    /// The next line, without its end.
    pub fn line(&mut self, room: usize) -> Result<Vec<u8>, Fault> {
        let mut line = Vec::new();
        Read::take(&mut self.0, room as u64).read_until(b'\n', &mut line)?;
        if line.pop_if(|last| *last == b'\n').is_none() {
            return Err(if line.len() == room { Fault::TooMuch } else { Fault::closed() });
        }
        line.pop_if(|last| *last == b'\r');
        Ok(line)
    }

    /// The next `length` bytes, of which only the first `keep` are kept.
    pub fn block(&mut self, length: u64, keep: usize) -> Result<Vec<u8>, Fault> {
        let keep = length.min(keep as u64);
        let mut block = Vec::new();
        let kept = Read::take(&mut self.0, keep).read_to_end(&mut block)? as u64;
        let dropped = io::copy(&mut Read::take(&mut self.0, length - keep), &mut io::sink())?;
        if kept + dropped == length { Ok(block) } else { Err(Fault::closed()) }
    }
}

fn config() -> Result<ClientConfig, rustls::Error> {
    let builder = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?; // TLS 1.2 and 1.3
    #[cfg(test)]
    if let Some(roots) = fake::trusted() {
        return Ok(builder.with_root_certificates(roots).with_no_client_auth());
    }
    Ok(builder.with_platform_verifier()?.with_no_client_auth())
}

#[cfg(test)]
pub mod fake;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, with_lang};

    #[test]
    fn every_problem_is_a_sentence_in_both_languages() {
        let server = |text: &str| Text::new(text).into();
        for (fault, english, german) in [
            (Fault::Certificate("x".into()), "sent a certificate that could not be verified (x)", "ein Zertifikat"),
            (Fault::Tls(server("the server does not offer STARTTLS")), "TLS with the", "bietet kein STARTTLS an."),
            (Fault::Late, "did not answer in time.", "nicht rechtzeitig"),
            (
                Fault::closed(),
                "Could not reach the IMAP server h:1: the server closed",
                "hat die Verbindung geschlossen.",
            ),
            (Fault::refused("no.\r\n"), "refused a command: no.", "abgelehnt: no."),
            (Fault::Refused(server("it offers no login that Unlist knows")), "it offers no login", "keine Anmeldung"),
            (Fault::Refused(server("it only accepts addresses in plain letters")), "plain letters.", "mit Umlauten"),
            (Fault::TooMuch, "sent more than Unlist accepts.", "mehr geschickt"),
            (Fault::Odd, "does not understand.", "nicht versteht."),
        ] {
            let text = fault.text("IMAP", "h", 1);
            assert!(text.to_string().contains(english), "{text}");
            with_lang(Lang::De, || assert!(text.to_string().contains(german), "{text}"));
        }
    }

    #[test]
    fn the_cause_of_an_error_is_found() {
        let found = |error: io::Error| Fault::from(error).text("IMAP", "h", 1).to_string();
        assert!(found(io::Error::other(rustls::Error::DecryptError)).starts_with("TLS with"));
        let unknown = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(found(io::Error::new(io::ErrorKind::InvalidData, unknown)).contains("could not be verified"));
        assert!(found(io::ErrorKind::WouldBlock.into()).contains("in time"));
        let refused = found(io::Error::from_raw_os_error(if cfg!(windows) { 10061 } else { 61 }));
        assert!(refused.starts_with("Could not reach") && !refused.contains("os error"), "{refused}");
    }
}
