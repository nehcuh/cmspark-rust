//! A single Opus stream with optional VP8/VP9. Keep the accepted Matroska
//! profile narrow. In particular, no per-track time scaling, content encodings,
//! codec changes, secondary audio tracks, linked segments or external sources.
use super::{BAD, EBML, MAX_MS, Result, SEGMENT, TOO_LONG, input::Input};

pub(super) struct Header {
    pub audio: u8,
    pub channels: u32,
    pub preskip: usize, // Opus always counts samples at 48 kHz.
    pub video: Option<u8>,
    pub video_default_ms: Option<usize>,
    pub duration_ms: Option<f64>,
}

pub(super) fn parse(input: &mut Input<'_>) -> Result<Header> {
    let root = input.element(input.end)?;
    if root.id != EBML {
        return Err(BAD.into());
    }
    let mut webm = false;
    while input.pos < root.end {
        let field = input.element(root.end)?;
        match field.id {
            0x4282 if !webm => {
                if input.exact::<4>(field.end)? != *b"webm" {
                    return Err(BAD.into());
                }
                webm = true;
            }
            0x4286 | 0x42f7 | 0x42f2 | 0x42f3 | 0x4287 | 0x4285 | 0xec => input.skip(field.end)?,
            _ => return Err(BAD.into()),
        }
    }
    let segment = input.element(input.end)?;
    if !webm || segment.id != SEGMENT || segment.end != input.end {
        return Err(BAD.into());
    }
    let mut info = None;
    while input.pos < input.end {
        let e = input.element(input.end)?;
        match e.id {
            0x1549_a966 if info.is_none() => info = Some(parse_info(input, e.end)?),
            0x1654_ae6b => return parse_tracks(input, e.end, info.ok_or(BAD)?),
            0x114d_9b74 | 0x1254_c367 | 0xec => input.skip(e.end)?,
            _ => return Err(BAD.into()),
        }
    }
    Err(BAD.into())
}

fn parse_info(input: &mut Input<'_>, end: u64) -> Result<Option<f64>> {
    let mut scale = false;
    let mut duration = None;
    while input.pos < end {
        let f = input.element(end)?;
        match f.id {
            0x2ad7b1 if !scale && input.uint_or(f.end, 1_000_000)? == 1_000_000 => scale = true,
            0x4489 if duration.is_none() => {
                let ms = input.float(f.end)?;
                if !ms.is_finite() || ms <= 0. {
                    return Err(BAD.into());
                }
                if ms > MAX_MS as f64 {
                    return Err(TOO_LONG.into());
                }
                duration = Some(ms);
            }
            0x4d80 | 0x5741 | 0x4461 | 0x7ba9 | 0x73a4 | 0xec => input.skip(f.end)?,
            _ => return Err(BAD.into()),
        }
    }
    Ok(duration)
}

#[derive(Default)]
struct Track {
    number: Option<u8>,
    kind: Option<u64>,
    codec: Option<[u8; 6]>,
    head: Option<[u8; 19]>,
    channels: Option<u32>,
    delay_ns: Option<u64>,
    default_ns: Option<u64>,
    video: bool,
}

fn parse_tracks(input: &mut Input<'_>, end: u64, duration_ms: Option<f64>) -> Result<Header> {
    let mut audio = None;
    let mut video = None;
    let mut video_default_ms = None;
    while input.pos < end {
        let entry = input.element(end)?;
        if entry.id == 0xec {
            input.skip(entry.end)?;
            continue;
        }
        if entry.id != 0xae {
            return Err(BAD.into());
        }
        let t = parse_track(input, entry.end)?;
        let number = t.number.filter(|n| (1..=126).contains(n)).ok_or(BAD)?;
        let codec = t.codec.ok_or(BAD)?;
        match t.kind {
            Some(1)
                if video.is_none()
                    && matches!(&codec, b"V_VP8\0" | b"V_VP9\0")
                    && t.video
                    && t.channels.is_none()
                    && t.head.is_none()
                    && t.delay_ns.is_none() =>
            {
                video = Some(number);
                video_default_ms = t.default_ns.map(|ns| ns.div_ceil(1_000_000) as usize);
            }
            Some(2) if audio.is_none() && codec == *b"A_OPUS" && !t.video => {
                let h = t.head.ok_or(BAD)?;
                let channels = t.channels.ok_or(BAD)?;
                let preskip = u16::from_le_bytes([h[10], h[11]]) as usize;
                if &h[..9] != b"OpusHead\x01"
                    || u32::from(h[9]) != channels
                    || h[16..] != [0, 0, 0]
                    || preskip > 5760
                    || t.delay_ns
                        .is_some_and(|ns| ns.abs_diff(preskip as u64 * 1_000_000_000 / 48_000) > 1)
                {
                    return Err(BAD.into());
                }
                audio = Some((number, channels, preskip));
            }
            _ => return Err(BAD.into()),
        }
    }
    let (audio, channels, preskip) = audio.ok_or(BAD)?;
    if Some(audio) == video {
        return Err(BAD.into());
    }
    Ok(Header {
        audio,
        channels,
        preskip,
        video,
        video_default_ms,
        duration_ms,
    })
}

fn parse_track(input: &mut Input<'_>, end: u64) -> Result<Track> {
    let mut t = Track::default();
    while input.pos < end {
        let f = input.element(end)?;
        match f.id {
            0xd7 if t.number.is_none() => {
                t.number = Some(u8::try_from(input.uint(f.end)?).map_err(|_| BAD)?)
            }
            0x83 if t.kind.is_none() => t.kind = Some(input.uint(f.end)?),
            0x86 if t.codec.is_none() => {
                let mut codec = [0; 6];
                let n = (f.end - input.pos) as usize;
                input.read(f.end, codec.get_mut(..n).ok_or(BAD)?)?;
                t.codec = Some(codec);
            }
            0x63a2 if t.head.is_none() => t.head = Some(input.exact(f.end)?),
            0x56aa if t.delay_ns.is_none() => t.delay_ns = Some(input.uint(f.end)?),
            0x23e383 if t.default_ns.is_none() => {
                let ns = input.uint(f.end)?;
                if !(1..=MAX_MS as u64 * 1_000_000).contains(&ns) {
                    return Err(BAD.into());
                }
                t.default_ns = Some(ns);
            }
            0xe1 if t.channels.is_none() => t.channels = Some(parse_audio(input, f.end)?),
            0xe0 if !t.video && input.pos < f.end => {
                t.video = true;
                input.skip(f.end)?;
            }
            0x73c5 | 0x9c | 0x22b59c | 0x22b59d | 0x88 | 0x56bb | 0x55ee | 0x536e | 0xec => {
                input.skip(f.end)?
            }
            _ => return Err(BAD.into()),
        }
    }
    Ok(t)
}

fn parse_audio(input: &mut Input<'_>, end: u64) -> Result<u32> {
    let mut rate = false;
    let mut channels = None;
    while input.pos < end {
        let f = input.element(end)?;
        match f.id {
            0xb5 if !rate && input.float(f.end)? == 48_000. => rate = true,
            0x9f if channels.is_none() => channels = Some(input.uint_or(f.end, 1)?),
            0x6264 | 0xec => input.skip(f.end)?,
            _ => return Err(BAD.into()),
        }
    }
    if !rate {
        return Err(BAD.into());
    }
    Ok(channels.filter(|n| matches!(n, 1 | 2)).ok_or(BAD)? as u32)
}
