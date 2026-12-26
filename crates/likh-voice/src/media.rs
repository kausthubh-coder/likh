//! The call itself: WebRTC through str0m on one UDP socket, Opus in and out.
//! Sans-IO: the session loop drives it, so there is no media thread.

use opus::{Application, Channels, Decoder, Encoder};
use serde_json::Value;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Input, Output, Rtc, RtcConfig};

/// 20 ms at 48 kHz, Opus's usual frame.
pub(crate) const FRAME: usize = 960;
pub(crate) const RATE: u32 = 48_000;

/// What happened on the call since the last poll.
#[derive(Debug, PartialEq)]
pub(crate) enum Happened {
    Connected,
    ChannelOpen,
    /// A JSON event from the server's `oai-events` channel.
    Data(Value),
    /// One decoded frame of the assistant's voice, 48 kHz mono.
    Audio(Vec<i16>),
}

pub(crate) struct Media {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    mid: Mid,
    pending: Option<SdpPendingOffer>,
    encoder: Encoder,
    decoder: Decoder,
    sent: u64,
    packet: Vec<u8>,
    decoded: Vec<i16>,
    datagram: Vec<u8>,
}

impl Media {
    /// A call ready to offer: one two-way Opus track and the events channel
    /// Codex's realtime v3 expects. Returns the SDP offer.
    pub(crate) fn offer() -> Result<(Media, String), String> {
        let socket = local_socket().map_err(|_| "Live needs a network connection.".to_string())?;
        let local = socket.local_addr().map_err(|_| "Live needs a network connection.".to_string())?;
        let mut rtc = RtcConfig::new()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_opus(true, false)
            .build(Instant::now());
        let candidate = Candidate::host(local, "udp").map_err(|_| "Live couldn't use this network.".to_string())?;
        rtc.add_local_candidate(candidate).ok_or("Live couldn't use this network.")?;
        let mut change = rtc.sdp_api();
        let mid = change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None);
        change.add_channel("oai-events".into());
        let (offer, pending) = change.apply().ok_or("Live couldn't set up audio.")?;
        let encoder =
            Encoder::new(RATE, Channels::Mono, Application::Voip).map_err(|_| "Live couldn't set up audio.")?;
        let decoder = Decoder::new(RATE, Channels::Mono).map_err(|_| "Live couldn't set up audio.")?;
        let media = Media {
            rtc,
            socket,
            local,
            mid,
            pending: Some(pending),
            encoder,
            decoder,
            sent: 0,
            packet: vec![0; 2048],
            decoded: vec![0; 5760],
            datagram: vec![0; 65536],
        };
        Ok((media, offer.to_sdp_string()))
    }

    pub(crate) fn accept_answer(&mut self, sdp: &str) -> Result<(), String> {
        let pending = self.pending.take().ok_or("Codex answered the call twice.")?;
        let answer = SdpAnswer::from_sdp_string(sdp).map_err(|_| "Codex's call answer didn't parse.".to_string())?;
        self.rtc.sdp_api().accept_answer(pending, answer).map_err(|_| "Codex's call answer didn't fit.".to_string())
    }

    pub(crate) fn connected(&self) -> bool {
        self.rtc.is_connected()
    }

    pub(crate) fn alive(&self) -> bool {
        self.rtc.is_alive()
    }

    /// Sends what str0m has queued and collects what happened. Returns when
    /// str0m next wants time.
    pub(crate) fn drive(&mut self, happened: &mut Vec<Happened>) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|_| "The call failed.".to_string())? {
                Output::Transmit(transmit) => {
                    // A lost datagram is just packet loss; the call carries on.
                    let _ = self.socket.send_to(&transmit.contents, transmit.destination);
                }
                Output::Timeout(at) => return Ok(at),
                Output::Event(event) => match event {
                    str0m::Event::Connected => happened.push(Happened::Connected),
                    str0m::Event::ChannelOpen(_, _) => happened.push(Happened::ChannelOpen),
                    str0m::Event::ChannelData(data) => {
                        if let Ok(value) = serde_json::from_slice::<Value>(&data.data) {
                            happened.push(Happened::Data(value));
                        }
                    }
                    str0m::Event::MediaData(media) => {
                        if let Ok(samples) = self.decoder.decode(&media.data, &mut self.decoded, false) {
                            happened.push(Happened::Audio(self.decoded[..samples].to_vec()));
                        }
                    }
                    _ => {}
                },
            }
        }
    }

    /// Waits for one datagram until `until` (or a moment, if that has passed)
    /// and hands it to str0m. The session's loop sleeps here.
    pub(crate) fn wait(&mut self, until: Instant) -> Result<(), String> {
        let now = Instant::now();
        let wait = until.saturating_duration_since(now).max(Duration::from_millis(1));
        let _ = self.socket.set_read_timeout(Some(wait));
        let input = match self.socket.recv_from(&mut self.datagram) {
            Ok((size, source)) => {
                let Ok(contents) = self.datagram[..size].try_into() else { return Ok(()) };
                Input::Receive(
                    Instant::now(),
                    Receive { proto: Protocol::Udp, source, destination: self.local, contents },
                )
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
            {
                Input::Timeout(Instant::now())
            }
            // Windows reports an unreachable port on the next read; it isn't fatal.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => Input::Timeout(Instant::now()),
            Err(_) => return Err("The network connection dropped.".into()),
        };
        self.rtc.handle_input(input).map_err(|_| "The call failed.".to_string())
    }

    /// Encodes and sends one 20 ms frame of 48 kHz mono.
    pub(crate) fn send(&mut self, frame: &[i16; FRAME]) -> Result<(), String> {
        let size =
            self.encoder.encode(frame, &mut self.packet).map_err(|_| "Live couldn't encode audio.".to_string())?;
        let pt = self
            .rtc
            .codec_config()
            .find(|params| params.spec().codec == Codec::Opus)
            .map(|params| params.pt())
            .ok_or("Codex's call has no Opus audio.")?;
        let time = MediaTime::from_millis(self.sent * 20);
        let writer = self.rtc.writer(self.mid).ok_or("The call has no audio track.")?;
        writer
            .write(pt, Instant::now(), time, self.packet[..size].to_vec())
            .map_err(|_| "The call failed.".to_string())?;
        self.sent += 1;
        Ok(())
    }

    /// Hangs up: str0m sends nothing further, and the socket closes on drop.
    pub(crate) fn hang_up(mut self) {
        self.rtc.disconnect();
    }
}

/// A UDP socket on the address the default route uses. Connecting a UDP
/// socket only picks the route; no packet leaves.
fn local_socket() -> std::io::Result<UdpSocket> {
    let probe = UdpSocket::bind("0.0.0.0:0")?;
    probe.connect("192.0.2.1:9")?;
    UdpSocket::bind((probe.local_addr()?.ip(), 0))
}
