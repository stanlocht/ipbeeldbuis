use crate::cast_probe::StreamKind;
use anyhow::{Result, anyhow};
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
    use rust_cast::CastDevice as RustCastDevice;
    use rust_cast::ChannelMessage;
    use rust_cast::channels::connection::ConnectionResponse;
    use rust_cast::channels::heartbeat::HeartbeatResponse;
    use rust_cast::channels::media::{
        GenericMediaMetadata, IdleReason, Media, MediaResponse, Metadata, PlayerState, StreamType,
    };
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
    let dev = RustCastDevice::connect_without_host_verification(device.addr.as_str(), device.port)
        .map_err(|e| anyhow!("Connect failed: {e}"))?;
    dev.connection
        .connect("receiver-0")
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
        .connect(app.transport_id.as_str())
        .map_err(|e| anyhow!("App transport connect failed: {e}"))?;

    let stream_type = if kind == StreamKind::Hls || kind == StreamKind::MpegTs {
        StreamType::Live
    } else {
        StreamType::Buffered
    };
    emit(&format!(
        "Loading stream as {} ({stream_type:?})",
        kind.content_type()
    ));
    let status = dev.media.load(
        app.transport_id.as_str(),
        app.session_id.as_str(),
        &Media {
            content_id: url.to_string(),
            stream_type,
            content_type: kind.content_type().to_string(),
            metadata: Some(Metadata::Generic(GenericMediaMetadata {
                title: Some(title.to_string()),
                subtitle: None,
                images: Vec::new(),
                release_date: None,
            })),
            duration: None,
        },
    );
    let status = match status {
        Ok(st) => st,
        Err(rust_cast::errors::Error::Io(e)) => {
            // The Chromecast sometimes drops the control connection while it
            // starts a stream, and plays it anyway. Ask it what it's doing.
            emit(&format!(
                "Connection dropped while loading ({e}); reconnecting to check"
            ));
            return Ok(recovered_outcome(device, &mut emit));
        }
        Err(e) => return Err(anyhow!("The Chromecast refused the stream: {e}")),
    };

    let media_session_id = status
        .entries
        .first()
        .ok_or_else(|| anyhow!("No media session in load response"))?
        .media_session_id;
    let session = CastSession {
        device_name: device.name.clone(),
        addr: device.addr.clone(),
        port: device.port,
        transport_id: app.transport_id.clone(),
        media_session_id,
    };

    // The LOAD reply only means "accepted". Keep listening: the Chromecast
    // sends status updates (and a heartbeat PING every ~5 s, which also lets
    // this loop notice the timeout).
    let describe_entry = |e: &rust_cast::channels::media::StatusEntry| {
        let mut s = match &e.extended_status {
            Some(ext) => format!("{} ({})", e.player_state, ext.player_state),
            None => e.player_state.to_string(),
        };
        if let Some(r) = e.idle_reason {
            s.push_str(&format!(", reason {r:?}"));
        }
        s
    };
    let mut last_state = status
        .entries
        .first()
        .map(describe_entry)
        .unwrap_or_else(|| "LOADING".into());
    emit(&format!("Chromecast: {last_state}"));
    let mut last_error: Option<String> = None;
    let mut seen_running = false;
    let mut last_app_text = String::new();

    let outcome = loop {
        if started.elapsed() > timeout {
            emit(&format!(
                "Still not playing after {}s; the player is stuck.",
                timeout.as_secs()
            ));
            break CastOutcome::TimedOut(last_state.clone());
        }
        let msg = match dev.receive() {
            Ok(m) => m,
            Err(e) => {
                emit(&format!("Connection dropped ({e}); reconnecting to check"));
                let (_, outcome) = recovered_outcome(device, &mut emit);
                break outcome;
            }
        };
        match msg {
            ChannelMessage::Heartbeat(HeartbeatResponse::Ping) => {
                // Answer straight away. Never wait for anything else here: a
                // player stuck loading doesn't answer requests, and the
                // Chromecast drops us after ~15 s of unanswered pings.
                let _ = dev.heartbeat.pong();
                if verbose {
                    emit("(heartbeat)");
                }
            }
            ChannelMessage::Media(MediaResponse::Status(st)) => {
                // Ignore statuses of other (older) media sessions.
                let Some(e) = st
                    .entries
                    .iter()
                    .find(|e| e.media_session_id == media_session_id)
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
            ChannelMessage::Media(MediaResponse::LoadFailed(_)) => {
                break CastOutcome::Failed("The Chromecast failed to load the stream.".into());
            }
            ChannelMessage::Receiver(ReceiverResponse::Status(rs)) => {
                // Statuses buffered while the player was starting can predate
                // it, so only treat "our player is gone" as closed once a
                // status has shown it running.
                let running = rs
                    .applications
                    .iter()
                    .any(|a| a.transport_id == app.transport_id);
                if let Some(a) = rs
                    .applications
                    .iter()
                    .find(|a| a.transport_id == app.transport_id)
                    && a.status_text != last_app_text
                {
                    last_app_text = a.status_text.clone();
                    emit(&format!("Player says: \"{}\"", a.status_text));
                }
                if running {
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
