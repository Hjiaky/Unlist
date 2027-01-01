// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Mail servers for the tests: real sockets and real TLS, on a thread of the test.
//!
//! `tests/tls/` holds a certificate authority made for these tests, whose key was thrown away,
//! and its certificate for "localhost" (ECDSA P-256, 2020 to 2120). Only a test build can trust it.

use std::{
    cell::Cell,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use rustls::{
    RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer},
};

thread_local!(static TRUSTED: Cell<bool> = const { Cell::new(true) });

/// The roots in place of the system's, on a test's thread.
pub fn trusted() -> Option<RootCertStore> {
    TRUSTED.get().then(|| {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(&include_bytes!("../../tests/tls/ca.der")[..])).unwrap();
        roots
    })
}

/// Trust what a release build trusts, on this test's thread.
pub fn trust_the_system() {
    TRUSTED.set(false);
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

/// The server's end of a connection.
pub struct Peer {
    stream: Option<BufReader<Box<dyn Stream>>>,
    tcp: TcpStream,
    said: Arc<Mutex<Vec<String>>>,
}

pub struct Server {
    pub port: i64,
    said: Arc<Mutex<Vec<String>>>, // every line the client sent
}

impl Server {
    /// Serve every connection with `talk`, in plain text until `talk` calls `secure`.
    pub fn start(talk: impl Fn(&mut Peer) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().into();
        let said = Arc::new(Mutex::new(Vec::new()));
        let lines = said.clone();
        thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.unwrap();
                tcp.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
                let plain: Box<dyn Stream> = Box::new(tcp.try_clone().unwrap());
                talk(&mut Peer { stream: Some(BufReader::new(plain)), tcp, said: lines.clone() });
            }
        });
        Self { port, said }
    }

    /// The same with TLS from the start.
    pub fn with_tls(talk: impl Fn(&mut Peer) + Send + 'static) -> Self {
        Self::start(move |peer| {
            if peer.secure() {
                talk(peer);
            }
        })
    }

    pub fn said(&self) -> Vec<String> {
        self.said.lock().unwrap().clone()
    }
}

impl Peer {
    pub fn secure(&mut self) -> bool {
        let chain = vec![CertificateDer::from(&include_bytes!("../../tests/tls/localhost.der")[..])];
        let key = PrivatePkcs8KeyDer::from(&include_bytes!("../../tests/tls/localhost.key.der")[..]);
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, PrivateKeyDer::Pkcs8(key))
            .unwrap();
        let mut tls = ServerConnection::new(Arc::new(config)).unwrap();
        while tls.is_handshaking() {
            if tls.complete_io(&mut self.tcp).is_err() {
                return false;
            }
        }
        let stream: Box<dyn Stream> = Box::new(StreamOwned::new(tls, self.tcp.try_clone().unwrap()));
        self.stream = Some(BufReader::new(stream));
        true
    }

    /// The client's next line, or nothing when it has gone.
    pub fn hear(&mut self) -> Option<String> {
        let mut line = Vec::new();
        self.stream.as_mut()?.read_until(b'\n', &mut line).ok()?;
        let line = String::from_utf8(line).unwrap().strip_suffix("\r\n")?.to_owned();
        self.said.lock().unwrap().push(line.clone());
        Some(line)
    }

    pub fn hear_bytes(&mut self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.stream.as_mut().unwrap().read_exact(&mut bytes).unwrap();
        bytes
    }

    /// False when the client has gone.
    pub fn say(&mut self, bytes: impl AsRef<[u8]>) -> bool {
        let Some(stream) = &mut self.stream else { return false };
        stream.get_mut().write_all(bytes.as_ref()).and_then(|()| stream.get_mut().flush()).is_ok()
    }
}
