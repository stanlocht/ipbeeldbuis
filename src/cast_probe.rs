//! Look at a stream the way a Chromecast would, before casting it.
//!
//! The Chromecast's built-in player (the "Default Media Receiver") accepts a
//! stream and then silently hangs on the cast logo when it can't play it. The
//! usual reasons for IPTV are:
//! - the stream is raw MPEG-TS (not supported at all), or
//! - it is HLS but the server sends no CORS headers (required for HLS), or
//! - we announced the wrong content type (e.g. an MP4 announced as HLS), or
//! - the video codec is too new for the model (H.265/HEVC or 4K on an older
//!   Chromecast, which only plays H.264 up to 1080p).
//!
//! `probe` downloads the start of the stream and works out which.

use crate::redact::Redactor;
use crate::ts_codecs::{self, CodecProblem, Codecs};
use std::io::Read;
use std::time::Duration;

/// What we tell the Chromecast the stream is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StreamKind {
    Hls,
    MpegTs,
    Mp4,
    Matroska,
    WebM,
    Flv,
    Unknown,
}

impl StreamKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hls => "HLS (.m3u8)",
            Self::MpegTs => "raw MPEG-TS",
            Self::Mp4 => "MP4",
            Self::Matroska => "MKV",
            Self::WebM => "WebM",
            Self::Flv => "FLV",
            Self::Unknown => "unknown",
        }
    }

    /// MIME type for the cast LOAD request. Everything that isn't HLS is
    /// played progressively, where the Chromecast sniffs the real container,
    /// so a plain video type is the safest guess for unknown streams.
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Hls => "application/x-mpegurl",
            Self::MpegTs => "video/mp2t",
            Self::Mp4 | Self::Unknown => "video/mp4",
            Self::Matroska => "video/x-matroska",
            Self::WebM => "video/webm",
            Self::Flv => "video/x-flv",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Should play.
    Ok,
    /// Might play; tell the user what to expect.
    Unsure(String),
    /// Will most likely hang on the cast logo.
    LikelyFails(String),
    /// The Chromecast can't play this at all.
    Unsupported(String),
}

#[derive(Debug, Default, Clone)]
pub struct Probe {
    pub url: String,
    pub final_url: String,
    pub status: Option<u16>,
    /// Redirect steps before `final_url`.
    pub redirects: Vec<Hop>,
    pub content_type: Option<String>,
    /// `Access-Control-Allow-Origin` on the stream / playlist.
    pub cors: Option<String>,
    pub kind: Option<StreamKind>,
    pub error: Option<String>,
    pub hls: Option<HlsProbe>,
    /// Set when this is the provider's HLS version of a raw-TS channel link.
    pub hls_variant_of: Option<String>,
    /// Codecs of a raw MPEG-TS stream.
    pub codecs: Option<Codecs>,
}

#[derive(Debug, Default, Clone)]
pub struct HlsProbe {
    pub is_master: bool,
    pub variant_cors: Option<Option<String>>,
    pub segment_url: Option<String>,
    pub segment_status: Option<u16>,
    pub segment_kind: Option<&'static str>,
    pub segment_cors: Option<String>,
    /// Codecs read from the first segment (MPEG-TS segments only).
    pub codecs: Option<Codecs>,
    pub error: Option<String>,
}

/// User agent of a Chromecast, so the provider answers as it would to the TV.
const CHROMECAST_UA: &str = "Mozilla/5.0 (X11; Linux aarch64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/114.0.0.0 Safari/537.36 CrKey/1.56.500000";
/// Origin header, so servers that do send CORS headers include them.
const ORIGIN: &str = "https://www.gstatic.com";

fn client() -> Option<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .user_agent(CHROMECAST_UA)
        // Follow redirects ourselves, to see each step's CORS header.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()
}

/// One redirect step: HTTP status and its Access-Control-Allow-Origin.
#[derive(Debug, Clone, PartialEq)]
pub struct Hop {
    pub status: u16,
    pub cors: Option<String>,
}

struct Fetched {
    redirects: Vec<Hop>,
    final_url: String,
    status: u16,
    content_type: Option<String>,
    cors: Option<String>,
    head: Vec<u8>,
}

/// GET `url` and read at most `limit` bytes (live streams never end).
fn fetch_head(
    client: &reqwest::blocking::Client,
    url: &str,
    limit: usize,
) -> Result<Fetched, String> {
    let mut current = url.to_string();
    let mut redirects = Vec::new();
    let resp = loop {
        let resp = client
            .get(&current)
            .header("Origin", ORIGIN)
            .send()
            .map_err(|e| describe(&e))?;
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok());
        match location {
            Some(loc) if resp.status().is_redirection() => {
                if redirects.len() >= 10 {
                    return Err("too many redirects".into());
                }
                redirects.push(Hop {
                    status: resp.status().as_u16(),
                    cors: resp
                        .headers()
                        .get("access-control-allow-origin")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string),
                });
                current = join(&current, loc).ok_or("invalid redirect")?;
            }
            _ => break resp,
        }
    };
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let content_type = header("content-type");
    let cors = header("access-control-allow-origin");
    let final_url = resp.url().to_string();
    let status = resp.status().as_u16();
    let mut head = Vec::new();
    // A read error after some bytes (e.g. a timeout on a slow live stream)
    // still leaves enough to sniff.
    let _ = resp.take(limit as u64).read_to_end(&mut head);
    Ok(Fetched {
        redirects,
        final_url,
        status,
        content_type,
        cors,
        head,
    })
}

fn describe(e: &reqwest::Error) -> String {
    let mut msg = if e.is_timeout() {
        "timed out".to_string()
    } else if e.is_connect() {
        "could not connect".to_string()
    } else {
        "request failed".to_string()
    };
    let mut source = std::error::Error::source(e);
    while let Some(cause) = source {
        msg.push_str(": ");
        msg.push_str(&cause.to_string());
        source = cause.source();
    }
    msg
}

pub fn probe(url: &str) -> Probe {
    let mut p = Probe {
        url: url.to_string(),
        final_url: url.to_string(),
        ..Default::default()
    };
    let Some(client) = client() else {
        p.error = Some("could not start HTTP client".into());
        return p;
    };
    let f = match fetch_head(&client, url, 16 * 1024) {
        Ok(f) => f,
        Err(e) => {
            p.error = Some(e);
            return p;
        }
    };
    p.final_url = f.final_url.clone();
    p.redirects = f.redirects.clone();
    p.status = Some(f.status);
    p.content_type = f.content_type.clone();
    p.cors = f.cors.clone();
    let kind = sniff(&f.head, f.content_type.as_deref(), url);
    p.kind = Some(kind);
    if kind == StreamKind::Hls && f.status < 400 {
        p.hls = Some(probe_hls(&client, &f));
    } else if kind == StreamKind::MpegTs {
        p.codecs = ts_codecs::detect(&f.head);
    }
    p
}

/// Parts of an Xtream channel link `http://host/[live/]user/pass/123[.ext]`:
/// (`http://host`, user, pass, id, extension).
pub fn xtream_parts(url: &str) -> Option<(String, String, String, String, Option<String>)> {
    let scheme_end = url.find("://")? + 3;
    let path_start = scheme_end + url[scheme_end..].find('/')?;
    let base = &url[..path_start];
    let path = url[path_start..].split(['?', '#']).next()?;
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let segs = match segs.first() {
        Some(&"live") => &segs[1..],
        _ => &segs[..],
    };
    let [user, pass, last] = segs else {
        return None;
    };
    let (id, ext) = match last.rsplit_once('.') {
        Some((id, ext)) => (id, Some(ext)),
        None => (*last, None),
    };
    let reserved = ["movie", "series", "hls", "play", "timeshift", "live"];
    if id.is_empty()
        || !id.chars().all(|c| c.is_ascii_digit())
        || user.is_empty()
        || pass.is_empty()
        || reserved.contains(user)
    {
        return None;
    }
    Some((
        base.to_string(),
        user.to_string(),
        pass.to_string(),
        id.to_string(),
        ext.map(str::to_string),
    ))
}

/// The HLS address of an Xtream live channel, for links that point at the
/// raw MPEG-TS stream: `http://host/user/pass/123`, `…/123.ts` or
/// `http://host/live/user/pass/123.ts` → `http://host/live/user/pass/123.m3u8`.
pub fn xtream_hls_variant(url: &str) -> Option<String> {
    let (base, user, pass, id, ext) = xtream_parts(url)?;
    matches!(ext.as_deref(), None | Some("ts"))
        .then(|| format!("{base}/live/{user}/{pass}/{id}.m3u8"))
}

/// Probe a channel for casting. For Xtream live links, the provider's HLS
/// version is tried first: the Chromecast can't play raw MPEG-TS, and not
/// opening the TS stream saves one of the account's connections.
pub fn probe_for_cast(url: &str) -> Probe {
    if let Some(alt) = xtream_hls_variant(url) {
        let p = probe(&alt);
        if p.error.is_none() && p.status.is_some_and(|s| s < 400) && p.kind() == StreamKind::Hls {
            return Probe {
                hls_variant_of: Some(url.to_string()),
                ..p
            };
        }
    }
    probe(url)
}

fn probe_hls(client: &reqwest::blocking::Client, master: &Fetched) -> HlsProbe {
    let mut h = HlsProbe::default();
    let text = String::from_utf8_lossy(&master.head).into_owned();
    let mut base = master.final_url.clone();
    let mut playlist = text.clone();

    if text.contains("#EXT-X-STREAM-INF") {
        h.is_master = true;
        let Some(variant) = first_uri(&text).and_then(|u| join(&base, &u)) else {
            h.error = Some("master playlist lists no variants".into());
            return h;
        };
        match fetch_head(client, &variant, 64 * 1024) {
            Ok(v) => {
                h.variant_cors = Some(v.cors.clone());
                base = v.final_url.clone();
                playlist = String::from_utf8_lossy(&v.head).into_owned();
            }
            Err(e) => {
                h.error = Some(format!("variant playlist: {e}"));
                return h;
            }
        }
    }

    let Some(segment) = first_uri(&playlist).and_then(|u| join(&base, &u)) else {
        h.error = Some("playlist lists no segments".into());
        return h;
    };
    h.segment_url = Some(segment.clone());
    // Enough of the segment to reach the first video frame's header.
    match fetch_head(client, &segment, 384 * 1024) {
        Ok(s) => {
            h.segment_status = Some(s.status);
            h.segment_cors = s.cors;
            let kind = sniff(&s.head, s.content_type.as_deref(), &segment);
            if kind == StreamKind::MpegTs {
                h.codecs = ts_codecs::detect(&s.head);
            }
            h.segment_kind = Some(match kind {
                StreamKind::MpegTs => "MPEG-TS segments",
                StreamKind::Mp4 => "fMP4 segments",
                _ if s.head.starts_with(b"ID3") || s.head.starts_with(&[0xFF, 0xF1]) => {
                    "audio (AAC) segments"
                }
                _ => "unrecognised segments",
            });
        }
        Err(e) => h.error = Some(format!("first segment: {e}")),
    }
    h
}

/// First non-comment line of an M3U8 playlist.
fn first_uri(playlist: &str) -> Option<String> {
    playlist
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
}

fn join(base: &str, uri: &str) -> Option<String> {
    reqwest::Url::parse(base)
        .ok()?
        .join(uri)
        .ok()
        .map(|u| u.to_string())
}

/// Identify a stream from its first bytes, falling back to the
/// Content-Type header and then the URL.
pub fn sniff(head: &[u8], content_type: Option<&str>, url: &str) -> StreamKind {
    let text_start = String::from_utf8_lossy(&head[..head.len().min(64)]);
    if text_start
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("#EXTM3U")
    {
        return StreamKind::Hls;
    }
    // MPEG-TS: 188-byte packets starting with sync byte 0x47.
    if let Some(off) = head.iter().take(188).position(|&b| b == 0x47)
        && head.len() > off + 188 * 2
        && head[off + 188] == 0x47
        && head[off + 376] == 0x47
    {
        return StreamKind::MpegTs;
    }
    if head.len() >= 8 && &head[4..8] == b"ftyp" {
        return StreamKind::Mp4;
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let window = &head[..head.len().min(64)];
        return if window.windows(4).any(|w| w == b"webm") {
            StreamKind::WebM
        } else {
            StreamKind::Matroska
        };
    }
    if head.starts_with(b"FLV") {
        return StreamKind::Flv;
    }

    let ct = content_type.unwrap_or("").to_ascii_lowercase();
    if ct.contains("mpegurl") {
        return StreamKind::Hls;
    }
    if ct.contains("mp2t") || ct.contains("mpegts") {
        return StreamKind::MpegTs;
    }
    if ct.contains("mp4") {
        return StreamKind::Mp4;
    }
    if ct.contains("matroska") {
        return StreamKind::Matroska;
    }
    if ct.contains("webm") {
        return StreamKind::WebM;
    }

    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    match path.rsplit('.').next().unwrap_or("") {
        "m3u8" => StreamKind::Hls,
        "ts" => StreamKind::MpegTs,
        "mp4" | "m4v" => StreamKind::Mp4,
        "mkv" => StreamKind::Matroska,
        "webm" => StreamKind::WebM,
        _ => StreamKind::Unknown,
    }
}

impl Probe {
    pub fn kind(&self) -> StreamKind {
        self.kind.unwrap_or(StreamKind::Unknown)
    }

    /// For HLS the Chromecast's player needs CORS on every redirect step,
    /// not just the final response. Many IPTV providers redirect from their
    /// domain to a tokenised address on another server without it.
    pub fn redirect_lacks_cors(&self) -> bool {
        self.kind() == StreamKind::Hls && self.redirects.iter().any(|h| h.cors.is_none())
    }

    /// The address to give the Chromecast: the redirected one when a
    /// redirect step would be blocked, otherwise the original.
    pub fn cast_url(&self) -> &str {
        if self.redirect_lacks_cors() {
            &self.final_url
        } else {
            &self.url
        }
    }

    pub fn verdict(&self) -> Verdict {
        if let Some(e) = &self.error {
            return Verdict::LikelyFails(format!(
                "Couldn't open the stream from this computer ({e}). The Chromecast probably can't either."
            ));
        }
        if let Some(s) = self.status.filter(|&s| s >= 400) {
            return Verdict::LikelyFails(format!(
                "The provider answered HTTP {s}. Providers often refuse when your account's \
                 connection limit is reached (e.g. something else is still playing)."
            ));
        }
        match self.kind() {
            StreamKind::MpegTs => Verdict::Unsupported(
                "This is a raw MPEG-TS stream. The Chromecast's built-in player can't play \
                 those (it hangs on the cast logo). Ask your provider for HLS (.m3u8) links, \
                 e.g. output=m3u8 instead of output=ts in the playlist URL."
                    .into(),
            ),
            StreamKind::Flv => {
                Verdict::Unsupported("FLV streams can't be played by a Chromecast.".into())
            }
            StreamKind::Hls => {
                let h = self.hls.clone().unwrap_or_default();
                let codec_problem = h.codecs.as_ref().and_then(Codecs::problem);
                match &codec_problem {
                    Some(CodecProblem::NeedsNewerChromecast(m)) => {
                        return Verdict::LikelyFails(m.clone());
                    }
                    Some(CodecProblem::Unplayable(m)) => return Verdict::Unsupported(m.clone()),
                    _ => {}
                }
                let no_cors = self.cors.is_none()
                    || matches!(h.variant_cors, Some(None))
                    || (h.segment_url.is_some() && h.segment_cors.is_none());
                if no_cors {
                    Verdict::LikelyFails(
                        "HLS stream without CORS headers. The Chromecast's built-in player \
                         needs them for HLS, so it will probably hang on the cast logo."
                            .into(),
                    )
                } else if let Some(e) = h.error {
                    Verdict::Unsure(format!("HLS stream, but checking it failed: {e}"))
                } else if h.segment_status.is_some_and(|s| s >= 400) {
                    Verdict::LikelyFails(format!(
                        "HLS playlist works, but its first segment returns HTTP {}.",
                        h.segment_status.unwrap_or(0)
                    ))
                } else if let Some(CodecProblem::Audio(m)) = codec_problem {
                    Verdict::Unsure(m)
                } else {
                    Verdict::Ok
                }
            }
            StreamKind::Matroska => Verdict::Unsure(
                "MKV file: plays only if its codecs are Chromecast-compatible \
                 (H.264/VP9 video, AAC/MP3/Opus audio)."
                    .into(),
            ),
            StreamKind::Unknown => Verdict::Unsure(
                "Couldn't tell what kind of stream this is; casting it as a plain video.".into(),
            ),
            StreamKind::Mp4 | StreamKind::WebM => Verdict::Ok,
        }
    }

    /// Human-readable report, with secrets hidden.
    pub fn report(&self, r: &Redactor) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(orig) = &self.hls_variant_of {
            out.push(format!("Link      {}", r.url(orig)));
            out.push("          raw TS link; using the provider's HLS version instead".into());
        }
        out.push(format!("Stream    {}", r.url(&self.url)));
        if self.final_url != self.url {
            let steps: Vec<String> = self
                .redirects
                .iter()
                .map(|h| {
                    format!(
                        "HTTP {}, CORS {}",
                        h.status,
                        h.cors.as_deref().unwrap_or("none")
                    )
                })
                .collect();
            out.push(format!("Redirect  {}", r.url(&self.final_url)));
            out.push(format!("          via {}", steps.join(" → ")));
        }
        if let Some(e) = &self.error {
            out.push(format!("Error     {}", r.text(e)));
        }
        if let Some(s) = self.status {
            out.push(format!(
                "HTTP      {s}, Content-Type: {}",
                self.content_type.as_deref().unwrap_or("(none)")
            ));
            out.push(format!(
                "CORS      {}",
                self.cors
                    .as_deref()
                    .unwrap_or("none (no Access-Control-Allow-Origin)")
            ));
            out.push(format!("Format    {}", self.kind().label()));
        }
        if let Some(c) = &self.codecs {
            out.push(format!("Codecs    {}", c.summary()));
        }
        if let Some(h) = &self.hls {
            if h.is_master {
                out.push(format!(
                    "Variant   CORS {}",
                    match &h.variant_cors {
                        Some(Some(c)) => c.as_str(),
                        Some(None) => "none",
                        None => "?",
                    }
                ));
            }
            if let Some(seg) = &h.segment_url {
                out.push(format!("Segment   {}", r.url(seg)));
                out.push(format!(
                    "          HTTP {}, {}, CORS {}",
                    h.segment_status.map_or("?".into(), |s| s.to_string()),
                    h.segment_kind.unwrap_or("?"),
                    h.segment_cors.as_deref().unwrap_or("none")
                ));
            }
            if let Some(c) = &h.codecs {
                out.push(format!("Codecs    {}", c.summary()));
            }
            if let Some(e) = &h.error {
                out.push(format!("HLS error {}", r.text(e)));
            }
        }
        if self.redirect_lacks_cors() {
            out.push(
                "Fix       the redirect has no CORS header, which blocks the Chromecast; \
                 casting the redirected address instead"
                    .into(),
            );
        }
        out.push(format!(
            "Verdict   {}",
            match self.verdict() {
                Verdict::Ok => "should play".to_string(),
                Verdict::Unsure(m) => format!("might play: {m}"),
                Verdict::LikelyFails(m) => format!("will probably fail: {m}"),
                Verdict::Unsupported(m) => format!("can't cast: {m}"),
            }
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts_packets(n: usize) -> Vec<u8> {
        let mut v = Vec::new();
        for _ in 0..n {
            let mut p = vec![0u8; 188];
            p[0] = 0x47;
            v.extend(p);
        }
        v
    }

    #[test]
    fn sniffs_mpegts_without_extension() {
        // Typical Xtream live URL: no extension, wrong/missing content type.
        let kind = sniff(
            &ts_packets(4),
            Some("application/octet-stream"),
            "http://h/u/p/123",
        );
        assert_eq!(kind, StreamKind::MpegTs);
    }

    #[test]
    fn sniffs_mpegts_with_leading_garbage() {
        let mut data = vec![0u8; 10];
        data.extend(ts_packets(4));
        assert_eq!(sniff(&data, None, "http://h/x"), StreamKind::MpegTs);
    }

    #[test]
    fn sniffs_hls_even_with_misleading_extension() {
        let body = b"#EXTM3U\n#EXT-X-VERSION:3\n";
        assert_eq!(
            sniff(body, Some("video/mp2t"), "http://h/x.ts"),
            StreamKind::Hls
        );
    }

    #[test]
    fn sniffs_mp4_and_matroska() {
        let mp4 = b"\0\0\0\x20ftypisom\0\0\0\0";
        assert_eq!(sniff(mp4, None, "http://h/x"), StreamKind::Mp4);
        let mkv = [0x1A, 0x45, 0xDF, 0xA3, 0x9F, 0x42, 0x86, 0x81];
        assert_eq!(sniff(&mkv, None, "http://h/x"), StreamKind::Matroska);
    }

    #[test]
    fn falls_back_to_content_type_then_extension() {
        assert_eq!(
            sniff(b"", Some("application/vnd.apple.mpegurl"), "http://h/x"),
            StreamKind::Hls
        );
        assert_eq!(
            sniff(b"", None, "http://h/movie/u/p/1.mkv"),
            StreamKind::Matroska
        );
        assert_eq!(sniff(b"", None, "http://h/u/p/123"), StreamKind::Unknown);
    }

    #[test]
    fn mp4_is_not_announced_as_hls() {
        assert_eq!(StreamKind::Mp4.content_type(), "video/mp4");
        assert_eq!(StreamKind::Unknown.content_type(), "video/mp4");
        assert_eq!(StreamKind::Hls.content_type(), "application/x-mpegurl");
    }

    #[test]
    fn mpegts_verdict_is_unsupported() {
        let p = Probe {
            status: Some(200),
            kind: Some(StreamKind::MpegTs),
            ..Default::default()
        };
        assert!(matches!(p.verdict(), Verdict::Unsupported(_)));
    }

    #[test]
    fn hls_without_cors_likely_fails() {
        let p = Probe {
            status: Some(200),
            kind: Some(StreamKind::Hls),
            cors: None,
            hls: Some(HlsProbe::default()),
            ..Default::default()
        };
        assert!(matches!(p.verdict(), Verdict::LikelyFails(_)));
    }

    #[test]
    fn hls_with_cors_is_ok() {
        let p = Probe {
            status: Some(200),
            kind: Some(StreamKind::Hls),
            cors: Some("*".into()),
            hls: Some(HlsProbe {
                segment_url: Some("http://h/s.ts".into()),
                segment_status: Some(200),
                segment_cors: Some("*".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(p.verdict(), Verdict::Ok);
    }

    #[test]
    fn codec_problems_shape_the_verdict() {
        use crate::ts_codecs::{AudioCodec, VideoCodec};
        let hd = Codecs {
            video: Some(VideoCodec::H264),
            audio: vec![AudioCodec::Aac],
            width: Some(1920),
            height: Some(1080),
            profile: Some("High"),
            level: Some(40),
        };
        let with = |c: Codecs, segment_cors: Option<&str>| Probe {
            status: Some(200),
            kind: Some(StreamKind::Hls),
            cors: Some("*".into()),
            hls: Some(HlsProbe {
                segment_url: Some("http://h/s.ts".into()),
                segment_status: Some(200),
                segment_cors: segment_cors.map(str::to_string),
                codecs: Some(c),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(with(hd.clone(), Some("*")).verdict(), Verdict::Ok);
        // HEVC is reported even when CORS is also missing: fixing CORS
        // wouldn't help on an older Chromecast.
        let hevc = Codecs {
            video: Some(VideoCodec::Hevc),
            ..hd.clone()
        };
        match with(hevc, None).verdict() {
            Verdict::LikelyFails(m) => assert!(m.contains("HEVC"), "{m}"),
            v => panic!("{v:?}"),
        }
        let hi444 = Codecs {
            profile: Some("High 4:4:4"),
            ..hd.clone()
        };
        assert!(matches!(
            with(hi444, Some("*")).verdict(),
            Verdict::Unsupported(_)
        ));
        let dolby = Codecs {
            audio: vec![AudioCodec::Eac3],
            ..hd
        };
        assert!(matches!(
            with(dolby, Some("*")).verdict(),
            Verdict::Unsure(_)
        ));
    }

    #[test]
    fn hls_redirect_without_cors_casts_the_redirected_url() {
        let p = Probe {
            url: "http://provider/live/u/p/1.m3u8".into(),
            final_url: "http://1.2.3.4/live/play/token/1".into(),
            redirects: vec![Hop {
                status: 302,
                cors: None,
            }],
            status: Some(200),
            kind: Some(StreamKind::Hls),
            ..Default::default()
        };
        assert!(p.redirect_lacks_cors());
        assert_eq!(p.cast_url(), "http://1.2.3.4/live/play/token/1");
    }

    #[test]
    fn redirect_with_cors_keeps_original_url() {
        let p = Probe {
            url: "http://a/x.m3u8".into(),
            final_url: "http://b/x.m3u8".into(),
            redirects: vec![Hop {
                status: 302,
                cors: Some("*".into()),
            }],
            status: Some(200),
            kind: Some(StreamKind::Hls),
            ..Default::default()
        };
        assert_eq!(p.cast_url(), "http://a/x.m3u8");
    }

    #[test]
    fn xtream_live_links_map_to_hls() {
        for url in [
            "http://h:8080/user/pass/123",
            "http://h:8080/user/pass/123.ts",
            "http://h:8080/live/user/pass/123.ts",
            "http://h:8080/live/user/pass/123",
        ] {
            assert_eq!(
                xtream_hls_variant(url).as_deref(),
                Some("http://h:8080/live/user/pass/123.m3u8"),
                "{url}"
            );
        }
    }

    #[test]
    fn non_live_links_have_no_hls_variant() {
        for url in [
            "http://h/live/user/pass/123.m3u8", // already HLS
            "http://h/movie/user/pass/7.mp4",   // VOD
            "http://h/series/user/pass/9.mkv",  // VOD
            "http://h/live/play/token/91265",   // provider's redirect target
            "http://h/a/b/c/123",               // not Xtream-shaped
            "http://h/user/pass/name.ts",       // id not numeric
            "https://iptv-org.github.io/iptv/x.m3u8",
        ] {
            assert_eq!(xtream_hls_variant(url), None, "{url}");
        }
    }

    #[test]
    fn http_error_likely_fails() {
        let p = Probe {
            status: Some(403),
            kind: Some(StreamKind::Unknown),
            ..Default::default()
        };
        assert!(matches!(p.verdict(), Verdict::LikelyFails(_)));
    }

    #[test]
    fn report_hides_secrets() {
        let r = Redactor::for_playlist("http://h/get.php?username=u&password=hunter2");
        let p = Probe {
            url: "http://h/u/hunter2/123".into(),
            final_url: "http://h/u/hunter2/123".into(),
            status: Some(200),
            kind: Some(StreamKind::MpegTs),
            ..Default::default()
        };
        let text = p.report(&r).join("\n");
        assert!(!text.contains("hunter2"), "{text}");
    }
}
