//! Read which codecs an MPEG-TS stream uses, from its first few hundred KB.
//!
//! The stream's program table (PMT) lists the video and audio formats; the
//! first video frame's header gives the picture size. That is enough to tell
//! whether a Chromecast can decode it: older models only play H.264 up to
//! 1080p, so an H.265/HEVC or 4K channel hangs on the cast logo there.

const PACKET: usize = 188;
/// Video bytes to collect when looking for the frame header.
const VIDEO_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VideoCodec {
    H264,
    Hevc,
    Mpeg2,
    Mpeg4Part2,
    Other(u8),
}

impl VideoCodec {
    fn from_stream_type(t: u8) -> Option<Self> {
        Some(match t {
            0x1B => Self::H264,
            0x24 => Self::Hevc,
            0x01 | 0x02 => Self::Mpeg2,
            0x10 => Self::Mpeg4Part2,
            0x20 | 0x42 | 0xD1 | 0xEA => Self::Other(t),
            _ => return None,
        })
    }

    pub fn label(self) -> String {
        match self {
            Self::H264 => "H.264".into(),
            Self::Hevc => "H.265/HEVC".into(),
            Self::Mpeg2 => "MPEG-2 video".into(),
            Self::Mpeg4Part2 => "MPEG-4 Part 2 video".into(),
            Self::Other(t) => format!("video type 0x{t:02X}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AudioCodec {
    Aac,
    /// MPEG-1/2 audio (MP2 or MP3; the stream type doesn't say which).
    Mpeg,
    Ac3,
    Eac3,
    Other(u8),
}

impl AudioCodec {
    pub fn label(self) -> String {
        match self {
            Self::Aac => "AAC".into(),
            Self::Mpeg => "MPEG audio (MP2/MP3)".into(),
            Self::Ac3 => "Dolby Digital (AC-3)".into(),
            Self::Eac3 => "Dolby Digital Plus (E-AC-3)".into(),
            Self::Other(t) => format!("audio type 0x{t:02X}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Codecs {
    pub video: Option<VideoCodec>,
    pub audio: Vec<AudioCodec>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// H.264 profile name, e.g. "High".
    pub profile: Option<&'static str>,
    /// H.264 level, e.g. 4.0 as 40.
    pub level: Option<u8>,
}

impl Codecs {
    /// One line for the probe report, e.g. "H.264 High 4.0, 1920x1080 + AAC".
    pub fn summary(&self) -> String {
        let mut video = self
            .video
            .map_or("no video found".to_string(), VideoCodec::label);
        if let Some(p) = self.profile {
            video.push(' ');
            video.push_str(p);
        }
        if let Some(l) = self.level {
            video.push_str(&format!(" {}.{}", l / 10, l % 10));
        }
        if let (Some(w), Some(h)) = (self.width, self.height) {
            video.push_str(&format!(", {w}x{h}"));
        }
        let audio: Vec<String> = self.audio.iter().map(|a| a.label()).collect();
        if audio.is_empty() {
            video
        } else {
            format!("{video} + {}", audio.join(", "))
        }
    }

    /// Why a Chromecast (any model, or older ones) can't play this, if so.
    pub fn problem(&self) -> Option<CodecProblem> {
        match self.video {
            Some(VideoCodec::Hevc) => {
                return Some(CodecProblem::NeedsNewerChromecast(format!(
                    "The video is H.265/HEVC{}. Only a Chromecast Ultra or Chromecast with \
                     Google TV can decode that; older Chromecasts hang on the cast logo.",
                    self.size_note()
                )));
            }
            Some(VideoCodec::H264) if self.height.is_some_and(|h| h > 1088) => {
                return Some(CodecProblem::NeedsNewerChromecast(format!(
                    "The video is H.264{}. Older Chromecasts play at most 1080p; \
                     this needs a Chromecast Ultra or Chromecast with Google TV.",
                    self.size_note()
                )));
            }
            Some(VideoCodec::H264)
                if self
                    .profile
                    .is_some_and(|p| p.starts_with("High ") || p.starts_with("(other")) =>
            {
                return Some(CodecProblem::Unplayable(format!(
                    "The video is H.264 {}. Chromecasts only play up to the High profile \
                     (8-bit 4:2:0).",
                    self.profile.unwrap_or_default()
                )));
            }
            Some(VideoCodec::Mpeg2 | VideoCodec::Mpeg4Part2 | VideoCodec::Other(_)) => {
                return Some(CodecProblem::Unplayable(format!(
                    "The video is {}, which no Chromecast can decode.",
                    self.video.map(VideoCodec::label).unwrap_or_default()
                )));
            }
            _ => {}
        }
        let playable = |a: &AudioCodec| matches!(a, AudioCodec::Aac | AudioCodec::Mpeg);
        if !self.audio.is_empty() && !self.audio.iter().any(playable) {
            let dolby = self
                .audio
                .iter()
                .all(|a| matches!(a, AudioCodec::Ac3 | AudioCodec::Eac3));
            return Some(CodecProblem::Audio(if dolby {
                "The only audio is Dolby (AC-3/E-AC-3). A Chromecast passes it to the TV, \
                 so it only plays if your TV or receiver decodes Dolby."
                    .into()
            } else {
                format!(
                    "The audio ({}) isn't a format a Chromecast plays.",
                    self.audio
                        .iter()
                        .map(|a| a.label())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }));
        }
        None
    }

    fn size_note(&self) -> String {
        match (self.width, self.height) {
            (Some(w), Some(h)) => format!(" at {w}x{h}"),
            _ => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CodecProblem {
    /// Plays only on a Chromecast Ultra / with Google TV (4K, HEVC).
    NeedsNewerChromecast(String),
    /// No Chromecast plays it.
    Unplayable(String),
    /// Video is fine; audio might not play.
    Audio(String),
}

/// Codecs of the MPEG-TS data in `data`, or `None` if no program table was found.
pub fn detect(data: &[u8]) -> Option<Codecs> {
    let start = sync_offset(data)?;
    let packets = || {
        let (packets, _) = data[start..].as_chunks::<PACKET>();
        packets
            .iter()
            .map(|p| p.as_slice())
            .filter(|p| p[0] == 0x47)
    };

    // PAT → PMT PID.
    let pmt_pid = packets().find_map(|p| {
        let (pid, pusi, payload) = split(p)?;
        (pid == 0 && pusi).then(|| parse_pat(payload)).flatten()
    })?;
    // PMT → elementary streams.
    let streams = packets().find_map(|p| {
        let (pid, pusi, payload) = split(p)?;
        (pid == pmt_pid && pusi)
            .then(|| parse_pmt(payload))
            .flatten()
    })?;

    let mut c = Codecs::default();
    let mut video_pid = None;
    for (stream_type, pid, descriptors) in streams {
        if let Some(v) = VideoCodec::from_stream_type(stream_type) {
            if c.video.is_none() {
                c.video = Some(v);
                video_pid = Some(pid);
            }
        } else if let Some(a) = audio_codec(stream_type, &descriptors) {
            c.audio.push(a);
        }
    }

    if let Some(pid) = video_pid {
        let es = video_es(packets(), pid);
        match c.video {
            Some(VideoCodec::H264) => {
                if let Some(sps) = h264_sps(&es) {
                    c.width = Some(sps.width);
                    c.height = Some(sps.height);
                    c.profile = Some(sps.profile);
                    c.level = Some(sps.level);
                }
            }
            Some(VideoCodec::Hevc) => {
                if let Some((w, h)) = hevc_size(&es) {
                    c.width = Some(w);
                    c.height = Some(h);
                }
            }
            Some(VideoCodec::Mpeg2) => {
                if let Some(i) = find(&es, &[0, 0, 1, 0xB3]) {
                    let b = &es[i + 4..];
                    if b.len() >= 3 {
                        c.width = Some(((b[0] as u32) << 4) | (b[1] as u32 >> 4));
                        c.height = Some((((b[1] & 0x0F) as u32) << 8) | b[2] as u32);
                    }
                }
            }
            _ => {}
        }
    }
    Some(c)
}

fn sync_offset(data: &[u8]) -> Option<usize> {
    (0..PACKET.min(data.len())).find(|&i| {
        data.get(i) == Some(&0x47)
            && data.get(i + PACKET) == Some(&0x47)
            && data.get(i + 2 * PACKET).is_none_or(|&b| b == 0x47)
    })
}

/// (PID, payload_unit_start, payload) of a TS packet.
fn split(p: &[u8]) -> Option<(u16, bool, &[u8])> {
    let pid = (((p[1] & 0x1F) as u16) << 8) | p[2] as u16;
    let pusi = p[1] & 0x40 != 0;
    let afc = (p[3] >> 4) & 0x3;
    if afc & 0x1 == 0 {
        return None; // no payload
    }
    let start = if afc & 0x2 != 0 { 5 + p[4] as usize } else { 4 };
    (start < PACKET).then(|| (pid, pusi, &p[start..]))
}

/// The section a PSI payload starts, after its pointer field.
fn section(payload: &[u8], table_id: u8) -> Option<&[u8]> {
    let t = payload.get(1 + *payload.first()? as usize..)?;
    if *t.first()? != table_id || t.len() < 3 {
        return None;
    }
    let len = ((((t[1] & 0x0F) as usize) << 8) | t[2] as usize).min(t.len() - 3);
    // Without the 4-byte CRC.
    t.get(..(3 + len).saturating_sub(4))
}

fn parse_pat(payload: &[u8]) -> Option<u16> {
    let t = section(payload, 0x00)?;
    t.get(8..)?.as_chunks::<4>().0.iter().find_map(|e| {
        let program = ((e[0] as u16) << 8) | e[1] as u16;
        (program != 0).then_some((((e[2] & 0x1F) as u16) << 8) | e[3] as u16)
    })
}

/// (stream_type, PID, descriptor tags) of each stream in a PMT.
fn parse_pmt(payload: &[u8]) -> Option<Vec<(u8, u16, Vec<u8>)>> {
    let t = section(payload, 0x02)?;
    let info_len = (((*t.get(10)? & 0x0F) as usize) << 8) | *t.get(11)? as usize;
    let mut i = 12 + info_len;
    let mut out = Vec::new();
    while i + 5 <= t.len() {
        let stream_type = t[i];
        let pid = (((t[i + 1] & 0x1F) as u16) << 8) | t[i + 2] as u16;
        let es_len = (((t[i + 3] & 0x0F) as usize) << 8) | t[i + 4] as usize;
        let desc = t.get(i + 5..(i + 5 + es_len).min(t.len())).unwrap_or(&[]);
        let mut tags = Vec::new();
        let mut d = 0;
        while d + 2 <= desc.len() {
            tags.push(desc[d]);
            d += 2 + desc[d + 1] as usize;
        }
        out.push((stream_type, pid, tags));
        i += 5 + es_len;
    }
    Some(out)
}

fn audio_codec(stream_type: u8, descriptors: &[u8]) -> Option<AudioCodec> {
    Some(match stream_type {
        0x0F | 0x11 => AudioCodec::Aac,
        0x03 | 0x04 => AudioCodec::Mpeg,
        0x81 => AudioCodec::Ac3,
        0x87 => AudioCodec::Eac3,
        // DVB carries Dolby as private data with a descriptor.
        0x06 if descriptors.contains(&0x7A) => AudioCodec::Eac3,
        0x06 if descriptors.contains(&0x6A) => AudioCodec::Ac3,
        0x06 if descriptors.contains(&0x7C) => AudioCodec::Aac,
        0x82..=0x86 | 0x0E => AudioCodec::Other(stream_type),
        _ => return None, // subtitles, teletext, data
    })
}

/// The video elementary stream (PES headers removed), from its first PES
/// packet on, up to `VIDEO_BYTES`.
fn video_es<'a>(packets: impl Iterator<Item = &'a [u8]>, pid: u16) -> Vec<u8> {
    let mut es = Vec::new();
    let mut started = false;
    for p in packets {
        let Some((p_pid, pusi, payload)) = split(p) else {
            continue;
        };
        if p_pid != pid {
            continue;
        }
        if pusi {
            // PES header: 00 00 01 id len(2) flags(2) header_len.
            if payload.len() < 9 || payload[..3] != [0, 0, 1] {
                continue;
            }
            started = true;
            let skip = 9 + payload[8] as usize;
            es.extend_from_slice(payload.get(skip..).unwrap_or(&[]));
        } else if started {
            es.extend_from_slice(payload);
        }
        if es.len() >= VIDEO_BYTES {
            break;
        }
    }
    es
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// NAL units (without start codes) in an Annex B byte stream.
fn nal_units(es: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= es.len() {
        if es[i] == 0 && es[i + 1] == 0 && es[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let ends: Vec<usize> = starts
        .iter()
        .skip(1)
        .map(|&s| s - 3)
        .chain(std::iter::once(es.len()))
        .collect();
    starts
        .into_iter()
        .zip(ends)
        .map(move |(s, e)| &es[s..e.max(s)])
}

/// Remove emulation-prevention bytes (00 00 03 → 00 00).
fn unescape(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let b = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(b as u32)
    }
    fn bits(&mut self, n: u32) -> Option<u32> {
        (0..n).try_fold(0, |acc, _| Some((acc << 1) | self.bit()?))
    }
    fn skip(&mut self, n: usize) {
        self.pos += n;
    }
    /// Unsigned Exp-Golomb.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }
    /// Signed Exp-Golomb.
    fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        Some(if k % 2 == 1 {
            k.div_ceil(2) as i32
        } else {
            -((k / 2) as i32)
        })
    }
}

struct H264Sps {
    width: u32,
    height: u32,
    profile: &'static str,
    level: u8,
}

fn h264_sps(es: &[u8]) -> Option<H264Sps> {
    let nal = nal_units(es).find(|n| n.first().is_some_and(|b| b & 0x1F == 7))?;
    parse_h264_sps(&unescape(&nal[1..]))
}

fn parse_h264_sps(d: &[u8]) -> Option<H264Sps> {
    let mut r = Bits::new(d);
    let profile_idc = r.bits(8)?;
    r.skip(8); // constraint flags
    let level = r.bits(8)? as u8;
    r.ue()?; // seq_parameter_set_id
    let mut chroma = 1;
    let mut separate_planes = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma = r.ue()?;
        if chroma == 3 {
            separate_planes = r.bit()? == 1;
        }
        r.ue()?; // bit_depth_luma
        r.ue()?; // bit_depth_chroma
        r.bit()?; // qpprime_y_zero_transform_bypass
        if r.bit()? == 1 {
            for i in 0..if chroma == 3 { 12 } else { 8 } {
                if r.bit()? == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i32, 8i32);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + r.se()? + 256) % 256;
                        }
                        if next != 0 {
                            last = next;
                        }
                    }
                }
            }
        }
    }
    r.ue()?; // log2_max_frame_num
    match r.ue()? {
        0 => {
            r.ue()?;
        }
        1 => {
            r.bit()?;
            r.se()?;
            r.se()?;
            for _ in 0..r.ue()?.min(255) {
                r.se()?;
            }
        }
        _ => {}
    }
    r.ue()?; // max_num_ref_frames
    r.bit()?; // gaps_in_frame_num_allowed
    let w_mbs = r.ue()? + 1;
    let h_units = r.ue()? + 1;
    let frame_mbs_only = r.bit()?;
    if frame_mbs_only == 0 {
        r.bit()?; // mb_adaptive_frame_field
    }
    r.bit()?; // direct_8x8_inference
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.bit()? == 1 {
        cl = r.ue()?;
        cr = r.ue()?;
        ct = r.ue()?;
        cb = r.ue()?;
    }
    let chroma = if separate_planes { 0 } else { chroma };
    let (crop_x, crop_y) = match chroma {
        1 => (2, 2 * (2 - frame_mbs_only)),
        2 => (2, 2 - frame_mbs_only),
        _ => (1, 2 - frame_mbs_only),
    };
    let width = (w_mbs * 16).checked_sub((cl + cr) * crop_x)?;
    let height = ((2 - frame_mbs_only) * h_units * 16).checked_sub((ct + cb) * crop_y)?;
    let profile = match profile_idc {
        66 => "Baseline",
        77 => "Main",
        88 => "Extended",
        100 => "High",
        110 => "High 10",
        122 => "High 4:2:2",
        244 => "High 4:4:4",
        _ => "",
    };
    Some(H264Sps {
        width,
        height,
        profile,
        level,
    })
    .filter(|s| s.width > 0 && s.height > 0)
    .map(|s| H264Sps {
        profile: if s.profile.is_empty() {
            "(other profile)"
        } else {
            s.profile
        },
        ..s
    })
}

/// Picture size from an HEVC SPS.
fn hevc_size(es: &[u8]) -> Option<(u32, u32)> {
    let nal = nal_units(es).find(|n| n.first().is_some_and(|b| (b >> 1) & 0x3F == 33))?;
    let d = unescape(nal.get(2..)?);
    let mut r = Bits::new(&d);
    r.skip(4); // sps_video_parameter_set_id
    let max_sub_layers = r.bits(3)?;
    r.skip(1); // temporal_id_nesting
    // profile_tier_level
    r.skip(2 + 1 + 5 + 32 + 4 + 43 + 1 + 8);
    let mut profile_present = Vec::new();
    let mut level_present = Vec::new();
    for _ in 0..max_sub_layers {
        profile_present.push(r.bit()?);
        level_present.push(r.bit()?);
    }
    if max_sub_layers > 0 {
        r.skip(2 * (8 - max_sub_layers as usize));
    }
    for i in 0..max_sub_layers as usize {
        if profile_present[i] == 1 {
            r.skip(88);
        }
        if level_present[i] == 1 {
            r.skip(8);
        }
    }
    r.ue()?; // sps_seq_parameter_set_id
    let chroma = r.ue()?;
    if chroma == 3 {
        r.bit()?;
    }
    let mut w = r.ue()?;
    let mut h = r.ue()?;
    if r.bit()? == 1 {
        let (sub_w, sub_h) = match chroma {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        let (l, rt, t, b) = (r.ue()?, r.ue()?, r.ue()?, r.ue()?);
        w = w.checked_sub((l + rt) * sub_w)?;
        h = h.checked_sub((t + b) * sub_h)?;
    }
    (w > 0 && h > 0).then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_golomb() {
        // 1 → 0, 010 → 1, 011 → 2, 00100 → 3
        let data = [0b1010_0110, 0b0100_0000];
        let mut r = Bits::new(&data);
        assert_eq!(r.ue(), Some(0));
        assert_eq!(r.ue(), Some(1));
        assert_eq!(r.ue(), Some(2));
        assert_eq!(r.ue(), Some(3));
    }

    #[test]
    fn unescape_removes_emulation_bytes() {
        assert_eq!(unescape(&[0, 0, 3, 1, 0, 0, 3, 0]), vec![0, 0, 1, 0, 0, 0]);
    }

    /// Start of real ffmpeg output (tests/fixtures/ts).
    fn fixture(name: &str) -> Codecs {
        let path = format!("{}/tests/fixtures/ts/{name}.ts", env!("CARGO_MANIFEST_DIR"));
        detect(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn h264_hd_with_scaling_matrices() {
        let c = fixture("h264_1080");
        assert_eq!(c.summary(), "H.264 High 4.0, 1920x1080 + AAC");
        assert_eq!(c.problem(), None);
    }

    #[test]
    fn h264_uhd_needs_newer_chromecast() {
        let c = fixture("h264_2160");
        assert_eq!((c.width, c.height), (Some(3840), Some(2160)));
        assert_eq!(c.level, Some(51));
        assert!(matches!(
            c.problem(),
            Some(CodecProblem::NeedsNewerChromecast(_))
        ));
    }

    #[test]
    fn h264_interlaced_with_mp2() {
        let c = fixture("h264_720_main_interlaced");
        assert_eq!(
            c.summary(),
            "H.264 Main 3.2, 1280x720 + MPEG audio (MP2/MP3)"
        );
    }

    #[test]
    fn hevc_sizes() {
        let c = fixture("hevc_2160");
        assert_eq!(c.video, Some(VideoCodec::Hevc));
        assert_eq!((c.width, c.height), (Some(3840), Some(2160)));
        assert_eq!(c.audio, vec![AudioCodec::Eac3]);
        let c = fixture("hevc_1080");
        assert_eq!((c.width, c.height), (Some(1920), Some(1080)));
        assert!(matches!(
            c.problem(),
            Some(CodecProblem::NeedsNewerChromecast(_))
        ));
    }

    #[test]
    fn mpeg2_and_dolby() {
        let c = fixture("mpeg2_576");
        assert_eq!(c.summary(), "MPEG-2 video, 720x576 + Dolby Digital (AC-3)");
        assert!(matches!(c.problem(), Some(CodecProblem::Unplayable(_))));
        // DVB-style AC-3: private stream type with an AC-3 descriptor.
        let c = fixture("h264_1080_dvbac3");
        assert_eq!(c.audio, vec![AudioCodec::Ac3]);
        assert!(matches!(c.problem(), Some(CodecProblem::Audio(_))));
    }

    #[test]
    fn garbage_is_not_detected() {
        assert_eq!(detect(&[0u8; 4096]), None);
        assert_eq!(detect(b"#EXTM3U\n"), None);
    }

    #[test]
    fn problems() {
        let hd = Codecs {
            video: Some(VideoCodec::H264),
            audio: vec![AudioCodec::Aac],
            width: Some(1920),
            height: Some(1080),
            ..Default::default()
        };
        assert_eq!(hd.problem(), None);
        let uhd = Codecs {
            height: Some(2160),
            width: Some(3840),
            ..hd.clone()
        };
        assert!(matches!(
            uhd.problem(),
            Some(CodecProblem::NeedsNewerChromecast(_))
        ));
        let hevc = Codecs {
            video: Some(VideoCodec::Hevc),
            ..hd.clone()
        };
        assert!(matches!(
            hevc.problem(),
            Some(CodecProblem::NeedsNewerChromecast(_))
        ));
        let mpeg2 = Codecs {
            video: Some(VideoCodec::Mpeg2),
            ..hd.clone()
        };
        assert!(matches!(mpeg2.problem(), Some(CodecProblem::Unplayable(_))));
        let dolby = Codecs {
            audio: vec![AudioCodec::Ac3],
            ..hd.clone()
        };
        assert!(matches!(dolby.problem(), Some(CodecProblem::Audio(_))));
        let both = Codecs {
            audio: vec![AudioCodec::Ac3, AudioCodec::Aac],
            ..hd
        };
        assert_eq!(both.problem(), None);
    }
}
