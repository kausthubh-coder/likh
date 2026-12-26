//! One TLS WebSocket for a voice provider that streams over JSON (ElevenLabs).
//! The handshake blocks with a deadline; after it the socket is non-blocking,
//! so the session loop can poll it every tick next to the mic and speaker.

use rustls::ClientConfig;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::http::HeaderValue;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Connector, Error, Message, WebSocket};

const CONNECT_LIMIT: Duration = Duration::from_secs(10);

pub(crate) struct Socket(WebSocket<MaybeTlsStream<TcpStream>>);

/// What one poll found.
pub(crate) enum Polled {
    Text(String),
    Nothing,
    Closed,
}

fn tls() -> Result<Arc<ClientConfig>, String> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|error| format!("Live couldn't set up TLS: {error}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

impl Socket {
    /// Opens `url` (wss) with extra `headers`. Header values never appear in errors.
    pub(crate) fn open(url: &str, headers: &[(&str, &str)]) -> Result<Socket, String> {
        let mut request = url.into_client_request().map_err(|_| "Live was given a bad voice address.".to_owned())?;
        for (name, value) in headers {
            let value = HeaderValue::from_str(value).map_err(|_| format!("The {name} header can't be sent."))?;
            let name = tungstenite::http::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| format!("Bad header name {name}."))?;
            request.headers_mut().insert(name, value);
        }
        let host = request.uri().host().ok_or("The voice address has no host.")?.to_owned();
        let port = request.uri().port_u16().unwrap_or(443);
        let address = (host.as_str(), port)
            .to_socket_addrs()
            .map_err(|_| format!("Couldn't find {host}. Check your connection."))?
            .next()
            .ok_or_else(|| format!("Couldn't find {host}."))?;
        let tcp = TcpStream::connect_timeout(&address, CONNECT_LIMIT)
            .map_err(|_| format!("Couldn't reach {host}. Check your connection."))?;
        tcp.set_read_timeout(Some(CONNECT_LIMIT)).map_err(|error| error.to_string())?;
        tcp.set_write_timeout(Some(CONNECT_LIMIT)).map_err(|error| error.to_string())?;
        let _ = tcp.set_nodelay(true);
        let (socket, response) =
            tungstenite::client_tls_with_config(request, tcp, None, Some(Connector::Rustls(tls()?))).map_err(
                |error| match error {
                    tungstenite::HandshakeError::Failure(Error::Http(response)) => {
                        format!("The voice service refused the call (HTTP {}).", response.status().as_u16())
                    }
                    _ => format!("Couldn't open the voice connection to {host}."),
                },
            )?;
        let _ = response;
        match socket.get_ref() {
            MaybeTlsStream::Rustls(tls) => tls.sock.set_nonblocking(true),
            MaybeTlsStream::Plain(tcp) => tcp.set_nonblocking(true),
            _ => Ok(()),
        }
        .map_err(|error| error.to_string())?;
        Ok(Socket(socket))
    }

    /// Queues one text frame and pushes out what it can without waiting.
    pub(crate) fn send(&mut self, text: String) -> Result<(), String> {
        match self.0.send(Message::text(text)) {
            Ok(()) => Ok(()),
            Err(Error::Io(error)) if error.kind() == ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(lost(&error)),
        }
    }

    /// Writes anything still queued. Call every tick.
    pub(crate) fn flush(&mut self) -> Result<(), String> {
        match self.0.flush() {
            Ok(()) => Ok(()),
            Err(Error::Io(error)) if error.kind() == ErrorKind::WouldBlock => Ok(()),
            Err(error) => Err(lost(&error)),
        }
    }

    /// One message if one has fully arrived. Pings are answered by tungstenite.
    pub(crate) fn poll(&mut self) -> Result<Polled, String> {
        loop {
            return match self.0.read() {
                Ok(Message::Text(text)) => Ok(Polled::Text(text.to_string())),
                Ok(Message::Binary(bytes)) => Ok(Polled::Text(String::from_utf8_lossy(&bytes).into_owned())),
                Ok(Message::Close(_)) => Ok(Polled::Closed),
                Ok(_) => continue,
                Err(Error::Io(error)) if error.kind() == ErrorKind::WouldBlock => Ok(Polled::Nothing),
                Err(Error::ConnectionClosed | Error::AlreadyClosed) => Ok(Polled::Closed),
                Err(error) => Err(lost(&error)),
            };
        }
    }

    /// Says goodbye without waiting for the answer.
    pub(crate) fn close(mut self) {
        let _ = self.0.close(None);
        let _ = self.0.flush();
    }
}

fn lost(error: &Error) -> String {
    match error {
        Error::Io(_) | Error::Tls(_) => "The voice connection dropped.".into(),
        Error::Protocol(_) => "The voice service broke the connection's rules.".into(),
        _ => "The voice connection failed.".into(),
    }
}
