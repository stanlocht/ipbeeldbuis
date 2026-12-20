use crate::cast_probe::StreamKind;
use anyhow::{Result, anyhow};
use rust_cast::ChannelMessage;
use rust_cast::channels::connection::ConnectionChannel;
use rust_cast::channels::heartbeat::HeartbeatChannel;
use rust_cast::channels::media::MediaChannel;
use rust_cast::channels::receiver::ReceiverChannel;
use rust_cast::message_manager::{CastMessage, CastMessagePayload, MessageManager};
use std::rc::Rc;
use std::time::{Duration, Instant};

pub struct CastDevice {
    pub name: String,
    pub addr: String,
    pub port: u16,
}

/// Saved state from a successful cast — enough to send control commands later.
pub struct CastSession {
    pub device_name: String,
    pub addr: String,
    pub port: u16,
    pub transport_id: String,
    pub media_session_id: i32,
}

/// Discover Chromecast devices on the local network via mDNS.
pub fn discover_devices(timeout_secs: u64) -> Vec<CastDevice> {
    let Ok(mdns) = mdns_sd::ServiceDaemon::new() else {
        return Vec::new();
    };
    let Ok(receiver) = mdns.browse("_googlecast._tcp.local.") else {
        return Vec::new();
    };

    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut devices: Vec<CastDevice> = Vec::new();
    let mut seen_addrs = std::collections::HashSet::new();

    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) => {
                let name = info
                    .get_property_val_str("fn")
                    .unwrap_or("Unknown Chromecast")
                    .to_string();
                let addr = info
                    .get_addresses_v4()
                    .into_iter()
                    .next()
                    .map(|a| a.to_string());
                if let Some(addr) = addr
                    && seen_addrs.insert(addr.clone())
                {
                    devices.push(CastDevice {
                        name,
                        addr,
                        port: info.get_port(),
                    });
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let _ = mdns.stop_browse("_googlecast._tcp.local.");
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    devices
}

/// How a cast attempt ended, as seen from the Chromecast.
#[derive(Debug, Clone, PartialEq)]
pub enum CastOutcome {
    /// The Chromecast reported PLAYING.
    Playing,
    /// The Chromecast reported an error or gave up.
    Failed(String),
    /// Still not playing when we stopped waiting; last known state.
    TimedOut(String),
}

/// Our own connection to a Chromecast, built from rust_cast's parts. Unlike
/// `rust_cast::CastDevice` it gives access to the message manager, so a LOAD
/// can be sent without blocking: rust_cast's `load()` waits for the reply
/// without answering heartbeats, and the Chromecast drops connections that
/// miss two PINGs (~10 s). Slow streams (e.g. UHD) take longer than that.
struct Conn {
    mm: Rc<MessageManager<TlsStream>>,
    connection: ConnectionChannel<'static, TlsStream>,
    heartbeat: HeartbeatChannel<'static, TlsStream>,
    receiver: ReceiverChannel<'static, TlsStream>,
    media: MediaChannel<'static, TlsStream>,
}

type TlsStream = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

const SENDER_ID: &str = "sender-0";
const RECEIVER_ID: &str = "receiver-0";
const MEDIA_NAMESPACE: &str = "urn:x-cast:com.google.cast.media";

impl Conn {
    fn open(addr: &str, port: u16) -> Result<Self> {
        // Chromecasts use self-signed certificates.
        let config = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(std::sync::Arc::new(
                rust_cast::NoCertificateVerification {},
            ))
            .with_no_client_auth();
        let server_name = rustls::pki_types::ServerName::try_from(addr.to_string())
            .map_err(|e| anyhow!("Bad address {addr}: {e}"))?;
        let tcp = std::net::TcpStream::connect_timeout(
            &format!("{addr}:{port}")
                .parse()
                .map_err(|e| anyhow!("Bad address {addr}:{port}: {e}"))?,
            Duration::from_secs(5),
        )?;
        let tls = rustls::ClientConnection::new(std::sync::Arc::new(config), server_name)?;
        let mm = Rc::new(MessageManager::new(rustls::StreamOwned::new(tls, tcp)));
        Ok(Self {
            connection: ConnectionChannel::new(SENDER_ID, Rc::clone(&mm)),
            heartbeat: HeartbeatChannel::new(SENDER_ID, RECEIVER_ID, Rc::clone(&mm)),
            receiver: ReceiverChannel::new(SENDER_ID, RECEIVER_ID, Rc::clone(&mm)),
            media: MediaChannel::new(SENDER_ID, Rc::clone(&mm)),
            mm,
        })
    }

    /// Next message from the device (buffered ones first). The outer error
    /// means the connection failed; the inner one that a message couldn't be
    /// parsed (which must not end the cast).
    fn receive(
        &self,
    ) -> Result<Result<ChannelMessage, rust_cast::errors::Error>, rust_cast::errors::Error> {
        let msg = self.mm.receive()?;
        let parsed = if self.connection.can_handle(&msg) {
            self.connection.parse(&msg).map(ChannelMessage::Connection)
        } else if self.heartbeat.can_handle(&msg) {
            self.heartbeat.parse(&msg).map(ChannelMessage::Heartbeat)
        } else if self.media.can_handle(&msg) {
            self.media.parse(&msg).map(ChannelMessage::Media)
        } else if self.receiver.can_handle(&msg) {
            self.receiver.parse(&msg).map(ChannelMessage::Receiver)
        } else {
            Ok(ChannelMessage::Raw(msg))
        };
        Ok(parsed)
    }

    /// Send a LOAD request and return its request id, without waiting.
    fn send_load(
        &self,
        transport_id: &str,
        session_id: &str,
        url: &str,
        title: &str,
        kind: StreamKind,
    ) -> Result<u32> {
        let request_id = self.mm.generate_request_id().get();
        let stream_type = if matches!(kind, StreamKind::Hls | StreamKind::MpegTs) {
            "LIVE"
        } else {
            "BUFFERED"
        };
        let payload = serde_json::json!({
            "type": "LOAD",
            "requestId": request_id,
            "sessionId": session_id,
            "media": {
                "contentId": url,
                "streamType": stream_type,
                "contentType": kind.content_type(),
                // rust_cast can't parse status echoes without `images`.
                "metadata": { "metadataType": 0, "title": title, "images": [] },
            },
            "autoplay": true,
            "currentTime": 0,
            "customData": {},
        });
        self.mm.send(CastMessage {
            namespace: MEDIA_NAMESPACE.to_string(),
            source: SENDER_ID.to_string(),
            destination: transport_id.to_string(),
            payload: CastMessagePayload::String(payload.to_string()),
        })?;
        Ok(request_id)
    }
}

/// Cast `url` and watch the Chromecast until playback really starts, it
/// reports an error, or `timeout` passes. `on_event` receives a line for every
/// state change (for the UI and the cast log).
pub fn cast_and_watch(
    device: &CastDevice,
    url: &str,
    title: &str,
    kind: StreamKind,
    timeout: Duration,
    verbose: bool,
    on_event: &mut dyn FnMut(&str),
) -> Result<(CastSession, CastOutcome)> {
    use rust_cast::channels::connection::ConnectionResponse;
    use rust_cast::channels::heartbeat::HeartbeatResponse;
    use rust_cast::channels::media::{IdleReason, MediaResponse, PlayerState, StatusEntry};
    use rust_cast::channels::receiver::{CastDeviceApp, ReceiverResponse};

    let started = Instant::now();
    let mut emit = |msg: &str| {
        on_event(&format!(
            "[{:>4.1}s] {msg}",
            started.elapsed().as_secs_f32()
        ))
    };

    emit(&format!(
        "Connecting to {} ({}:{})",
        device.name, device.addr, device.port
    ));
    let dev = Conn::open(&device.addr, device.port).map_err(|e| anyhow!("Connect failed: {e}"))?;
    dev.connection
        .connect(RECEIVER_ID)
        .map_err(|e| anyhow!("Receiver connect failed: {e}"))?;
    dev.heartbeat
        .ping()
        .map_err(|e| anyhow!("Heartbeat failed: {e}"))?;

    emit("Starting the Default Media Receiver");
    let app = dev
        .receiver
        .launch_app(&CastDeviceApp::DefaultMediaReceiver)
        .map_err(|e| anyhow!("App launch failed: {e}"))?;
    dev.connection
        .connect(app.transport_id.clone())
        .map_err(|e| anyhow!("App transport connect failed: {e}"))?;

    emit(&format!("Loading stream as {}", kind.content_type()));
    let load_request = dev.send_load(&app.transport_id, &app.session_id, url, title, kind)?;

    let mut session = CastSession {
        device_name: device.name.clone(),
        addr: device.addr.clone(),
        port: device.port,
        transport_id: app.transport_id.clone(),
        media_session_id: 0,
    };
    let mut media_session_id: Option<i32> = None;
    let describe_entry = |e: &StatusEntry| {
        let mut s = match &e.extended_status {
            Some(ext) => format!("{} ({})", e.player_state, ext.player_state),
            None => e.player_state.to_string(),
        };
        if let Some(r) = e.idle_reason {
            s.push_str(&format!(", reason {r:?}"));
        }
        s
    };
    let mut last_state = "waiting for the Chromecast to accept the stream".to_string();
    let mut last_error: Option<String> = None;
    let mut seen_running = false;
    let mut last_app_text = String::new();

    // Listen until the outcome is clear. The Chromecast PINGs every ~5 s,
    // which we always answer, and which wakes this loop to check the timeout.
    let outcome = loop {
        if started.elapsed() > timeout {
            emit(&format!(
                "Still not playing after {}s; the player is stuck.",
                timeout.as_secs()
            ));
            break CastOutcome::TimedOut(last_state.clone());
        }
        let msg = match dev.receive() {
            Ok(Ok(m)) => m,
            Ok(Err(e)) => {
                emit(&format!("(skipped a message that couldn't be read: {e})"));
                continue;
            }
            Err(e) => {
                emit(&format!("Connection dropped ({e}); reconnecting to check"));
                let (recovered, outcome) = recovered_outcome(device, &mut emit);
                session = recovered;
                break outcome;
            }
        };
        match msg {
            ChannelMessage::Heartbeat(HeartbeatResponse::Ping) => {
                let _ = dev.heartbeat.pong();
                if verbose {
                    emit("(heartbeat)");
                }
            }
            ChannelMessage::Media(MediaResponse::Status(st)) => {
                // The reply to our LOAD tells us our media session.
                if media_session_id.is_none()
                    && (st.request_id == load_request
                        || st
                            .entries
                            .iter()
                            .any(|e| e.media.as_ref().is_some_and(|m| m.content_id == url)))
                {
                    media_session_id = st.entries.first().map(|e| e.media_session_id);
                    if let Some(id) = media_session_id {
                        session.media_session_id = id;
                        emit("Chromecast accepted the stream");
                    }
                }
                // Ignore statuses of other (older) media sessions.
                let Some(e) = st
                    .entries
                    .iter()
                    .find(|e| Some(e.media_session_id) == media_session_id)
                else {
                    continue;
                };
                let state = describe_entry(e);
                if state != last_state {
                    emit(&format!("Chromecast: {state}"));
                    last_state = state;
                }
                match (e.player_state, e.idle_reason) {
                    (PlayerState::Playing, _) => break CastOutcome::Playing,
                    (PlayerState::Idle, Some(IdleReason::Error)) => {
                        break CastOutcome::Failed(
                            last_error.clone().unwrap_or_else(|| {
                                "The Chromecast couldn't play the stream.".into()
                            }),
                        );
                    }
                    (PlayerState::Idle, Some(IdleReason::Cancelled | IdleReason::Interrupted)) => {
                        break CastOutcome::Failed(
                            "Playback was stopped on the Chromecast (another app or sender took over)."
                                .into(),
                        );
                    }
                    _ => {}
                }
            }
            ChannelMessage::Media(MediaResponse::Error(err)) => {
                let text = format!(
                    "Chromecast error {:?} ({})",
                    err.detailed_error_code,
                    explain_error(&format!("{:?}", err.detailed_error_code))
                );
                emit(&text);
                last_error = Some(text);
            }
            ChannelMessage::Media(MediaResponse::LoadFailed(f)) if f.request_id == load_request => {
                break CastOutcome::Failed(
                    last_error
                        .clone()
                        .unwrap_or_else(|| "The Chromecast failed to load the stream.".into()),
                );
            }
            ChannelMessage::Media(MediaResponse::LoadCancelled(f))
                if f.request_id == load_request =>
            {
                break CastOutcome::Failed("The load was cancelled by another request.".into());
            }
            ChannelMessage::Media(MediaResponse::InvalidRequest(r))
                if r.request_id == load_request =>
            {
                break CastOutcome::Failed(format!(
                    "The Chromecast rejected the request ({}).",
                    r.reason.unwrap_or_else(|| "no reason given".into())
                ));
            }
            ChannelMessage::Receiver(ReceiverResponse::Status(rs)) => {
                let ours = rs
                    .applications
                    .iter()
                    .find(|a| a.transport_id == app.transport_id);
                if let Some(a) = ours
                    && a.status_text != last_app_text
                {
                    last_app_text = a.status_text.clone();
                    emit(&format!("Player says: \"{}\"", a.status_text));
                }
                // Statuses buffered while the player was starting can predate
                // it; only a disappearance after it was seen counts.
                if ours.is_some() {
                    seen_running = true;
                } else if seen_running {
                    break CastOutcome::Failed("The media player on the Chromecast closed.".into());
                }
            }
            ChannelMessage::Connection(ConnectionResponse::Close) => {
                break CastOutcome::Failed("The Chromecast closed the connection.".into());
            }
            other => {
                if verbose {
                    emit(&format!("(message) {other:?}"));
                }
            }
        }
    };
    emit(&format!("Result: {outcome:?}"));
    Ok((session, outcome))
}

/// After the control connection dropped: reconnect and report what the
/// Chromecast's media player is doing.
fn recovered_outcome(
    device: &CastDevice,
    emit: &mut dyn FnMut(&str),
) -> (CastSession, CastOutcome) {
    use rust_cast::channels::media::PlayerState;
    let mut session = CastSession {
        device_name: device.name.clone(),
        addr: device.addr.clone(),
        port: device.port,
        transport_id: String::new(),
        media_session_id: 0,
    };
    // Give the device a moment, then ask (bounded: a stuck player may not answer).
    std::thread::sleep(Duration::from_secs(2));
    match query_player(device, Duration::from_secs(8)) {
        Some(p) => {
            session.transport_id = p.transport_id;
            session.media_session_id = p.media_session_id;
            emit(&format!("Chromecast (after reconnect): {}", p.state_text));
            let outcome = match p.player_state {
                PlayerState::Playing | PlayerState::Buffering | PlayerState::Paused => {
                    CastOutcome::Playing
                }
                PlayerState::Idle => {
                    CastOutcome::Failed(format!("The Chromecast isn't playing ({}).", p.state_text))
                }
            };
            (session, outcome)
        }
        None => {
            emit("No answer from the media player after reconnecting.");
            (
                session,
                CastOutcome::TimedOut("unknown (connection lost; check the TV)".into()),
            )
        }
    }
}

struct PlayerSnapshot {
    transport_id: String,
    media_session_id: i32,
    player_state: rust_cast::channels::media::PlayerState,
    state_text: String,
}

/// Connect fresh and read the Default Media Receiver's media status, giving
/// up after `timeout`.
fn query_player(device: &CastDevice, timeout: Duration) -> Option<PlayerSnapshot> {
    let (addr, port) = (device.addr.clone(), device.port);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let dev = rust_cast::CastDevice::connect_without_host_verification(addr, port).ok()?;
            dev.connection.connect("receiver-0").ok()?;
            let status = dev.receiver.get_status().ok()?;
            let app = status
                .applications
                .iter()
                .find(|a| a.app_id == DEFAULT_MEDIA_RECEIVER_ID)?;
            let transport_id = app.transport_id.clone();
            dev.connection.connect(transport_id.clone()).ok()?;
            let media = dev.media.get_status(transport_id.clone(), None).ok()?;
            let e = media.entries.into_iter().next()?;
            let mut state_text = e.player_state.to_string();
            if let Some(r) = e.idle_reason {
                state_text.push_str(&format!(", reason {r:?}"));
            }
            Some(PlayerSnapshot {
                transport_id,
                media_session_id: e.media_session_id,
                player_state: e.player_state,
                state_text,
            })
        })();
        let _ = tx.send(result);
    });
    rx.recv_timeout(timeout).ok().flatten()
}

const DEFAULT_MEDIA_RECEIVER_ID: &str = "CC1AD845";

/// Short explanation for the receiver's detailed error codes that IPTV
/// streams typically hit.
fn explain_error(code: &str) -> &'static str {
    match code {
        "MediaSrcNotSupported" | "MediaDecode" | "MediaUnknown" | "SourceBufferFailure" => {
            "format or codec not supported by the Chromecast"
        }
        "MediaNetwork"
        | "NetworkUnknown"
        | "SegmentNetwork"
        | "HlsNetworkMasterPlaylist"
        | "HlsNetworkPlaylist"
        | "HlsNetworkNoKeyResponse"
        | "HlsNetworkKeyLoad"
        | "HlsNetworkInvalidSegment"
        | "HlsSegmentParsing"
        | "ManifestUnknown"
        | "HlsManifestMaster"
        | "HlsManifestPlaylist" => {
            "the Chromecast couldn't download the stream (CORS, blocked or unreachable)"
        }
        "LoadFailed" => "the stream couldn't be loaded",
        _ => {
            "see https://developers.google.com/cast/docs/reference/web_receiver/cast.framework.events#.DetailedErrorCode"
        }
    }
}

/// Pause the active cast session.
pub fn pause_session(session: &CastSession) -> Result<()> {
    let dev = connect_session(session)?;
    dev.media
        .pause(session.transport_id.clone(), session.media_session_id)
        .map_err(|e| anyhow!("Pause failed: {e}"))?;
    Ok(())
}

/// Resume a paused cast session.
pub fn resume_session(session: &CastSession) -> Result<()> {
    let dev = connect_session(session)?;
    dev.media
        .play(session.transport_id.clone(), session.media_session_id)
        .map_err(|e| anyhow!("Resume failed: {e}"))?;
    Ok(())
}

/// Stop the active cast session entirely.
pub fn stop_session(session: &CastSession) -> Result<()> {
    let dev = connect_session(session)?;
    dev.media
        .stop(session.transport_id.clone(), session.media_session_id)
        .map_err(|e| anyhow!("Stop failed: {e}"))?;
    Ok(())
}

// Pass addr/transport_id as owned Strings so the returned CastDevice<'static> is unconstrained
// by the session reference lifetime.
fn connect_session(session: &CastSession) -> Result<rust_cast::CastDevice<'static>> {
    let dev = rust_cast::CastDevice::connect_without_host_verification(
        session.addr.clone(),
        session.port,
    )
    .map_err(|e| anyhow!("Connect failed: {e}"))?;

    dev.connection
        .connect("receiver-0")
        .map_err(|e| anyhow!("Receiver connect failed: {e}"))?;

    dev.connection
        .connect(session.transport_id.clone())
        .map_err(|e| anyhow!("Transport connect failed: {e}"))?;

    Ok(dev)
}
