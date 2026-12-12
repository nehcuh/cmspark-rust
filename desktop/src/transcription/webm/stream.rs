//! Iterative Cluster reader. Closed containers must consume exactly their
//! declared extent. Only an open Cluster may terminate on a sibling header.
use super::{
    BAD, CLUSTER, MAX_FRAMES, MAX_MS, Result, TOO_LONG,
    clock::Clock,
    header::{self, Header},
    input::{Element, Input},
    packet,
};
use std::{path::Path, sync::atomic::AtomicBool};

pub(super) struct Stream<'a> {
    input: Input<'a>,
    cluster: Option<Cluster>,
    video_end_ms: Option<usize>,
    video_start_ms: Option<usize>,
    pub header: Header,
    pub packet: Vec<u8>,
    pub clock: Clock,
    pub frames: usize, // 48 kHz
    pub discard: usize,
    done: bool,
}

struct Cluster {
    element: Element,
    time: Option<usize>,
    used: bool,
}

struct Block {
    relative: i16,
    audio: bool,
    padding_ns: u64,
    duration_ms: Option<u64>,
}

impl<'a> Stream<'a> {
    pub fn open(path: &'a Path, stop: &'a AtomicBool) -> Result<Self> {
        let mut input = Input::new(path, stop)?;
        let header = header::parse(&mut input)?;
        Ok(Self {
            input,
            header,
            cluster: None,
            video_end_ms: None,
            video_start_ms: None,
            packet: Vec::new(),
            clock: Clock::default(),
            frames: 0,
            discard: 0,
            done: false,
        })
    }

    fn close_cluster(&mut self) -> Result<()> {
        if self.cluster.take().is_some_and(|c| !c.used) {
            return Err(BAD.into());
        }
        Ok(())
    }

    fn next_block(&mut self) -> Result<Option<(usize, Block)>> {
        while self.input.pos < self.input.end {
            if self
                .cluster
                .as_ref()
                .is_some_and(|c| c.element.end == self.input.pos)
            {
                self.close_cluster()?;
            }
            let bound = self
                .cluster
                .as_ref()
                .map_or(self.input.end, |c| c.element.end);
            let e = self.input.element(bound)?;
            if self.cluster.as_ref().is_some_and(|c| c.element.unknown)
                && matches!(e.id, CLUSTER | 0x1c53_bb6b | 0x1254_c367)
            {
                self.close_cluster()?;
            }
            if e.id == 0xec {
                self.input.skip(e.end)?;
                continue;
            }
            let Some(c) = self.cluster.as_mut() else {
                match e.id {
                    CLUSTER => {
                        self.cluster = Some(Cluster {
                            element: e,
                            time: None,
                            used: false,
                        })
                    }
                    0x1c53_bb6b | 0x1254_c367 => self.input.skip(e.end)?,
                    _ => return Err(BAD.into()),
                }
                continue;
            };
            match e.id {
                0xe7 if c.time.is_none() => {
                    let start = self.input.uint(e.end)?;
                    if start > MAX_MS as u64 {
                        return Err(TOO_LONG.into());
                    }
                    c.time = Some(start as usize);
                }
                0xa3 | 0xa0 => {
                    let time = c.time.ok_or(BAD)?;
                    c.used = true;
                    let b = if e.id == 0xa3 {
                        self.block(e.end)?
                    } else {
                        self.group(e.end)?
                    };
                    let pts = time.checked_add_signed(b.relative as isize).ok_or(BAD)?;
                    if pts > MAX_MS {
                        return Err(TOO_LONG.into());
                    }
                    if b.audio {
                        return Ok(Some((pts, b)));
                    }
                    let duration = b
                        .duration_ms
                        .unwrap_or(self.header.video_default_ms.unwrap_or(0) as u64);
                    if duration > (MAX_MS - pts) as u64 {
                        return Err(TOO_LONG.into());
                    }
                    self.video_start_ms = Some(self.video_start_ms.unwrap_or(pts).min(pts));
                    self.video_end_ms =
                        Some(self.video_end_ms.unwrap_or(0).max(pts + duration as usize));
                }
                0xa7 | 0xab => self.input.skip(e.end)?,
                _ => return Err(BAD.into()),
            }
        }
        self.close_cluster()?;
        Ok(None)
    }

    fn block(&mut self, end: u64) -> Result<Block> {
        let [track, hi, lo, flags] = self.input.bytes(end)?;
        // Chrome writes a one-byte track VINT and a single unlaced packet.
        if track & 0x80 == 0 || flags & 0x76 != 0 || self.input.pos == end {
            return Err(BAD.into());
        }
        let id = track & 0x7f;
        let size = (end - self.input.pos) as usize;
        let audio = id == self.header.audio;
        if audio && size <= 8192 && flags & 0x08 == 0 {
            self.packet.resize(size, 0);
            self.input.read(end, &mut self.packet)?;
        } else if Some(id) == self.header.video && size <= 16 * 1024 * 1024 {
            self.input.skip(end)?;
        } else {
            return Err(BAD.into());
        }
        Ok(Block {
            relative: i16::from_be_bytes([hi, lo]),
            audio,
            padding_ns: 0,
            duration_ms: None,
        })
    }

    fn group(&mut self, end: u64) -> Result<Block> {
        let mut block = None;
        let mut padding = None;
        let mut duration = None;
        let mut video_extra = false;
        let mut reference = false;
        while self.input.pos < end {
            let f = self.input.element(end)?;
            match f.id {
                0xa1 if block.is_none() => block = Some(self.block(f.end)?),
                0x9b if duration.is_none() => duration = Some(self.input.uint(f.end)?),
                // Chrome's transparent VP8 canvas carries alpha in
                // BlockAdditions. Neither this nor a video ReferenceBlock is
                // audio, a seek instruction or a source of codec data.
                0x75a1
                    if !video_extra
                        && (1..=16 * 1024 * 1024).contains(&(f.end - self.input.pos)) =>
                {
                    video_extra = true;
                    self.input.skip(f.end)?;
                }
                0xfb if !reference => {
                    reference = true;
                    self.input.uint(f.end)?;
                }
                0x75a2 if padding.is_none() => {
                    let width = (f.end - self.input.pos) * 8;
                    let ns = self.input.uint(f.end)?;
                    if (width != 0 && ns >= (1_u64 << (width - 1))) || ns > 120_000_000 {
                        return Err(BAD.into());
                    }
                    padding = Some(ns);
                }
                0xec => self.input.skip(f.end)?,
                _ => return Err(BAD.into()),
            }
        }
        let mut b = block.ok_or(BAD)?;
        if (b.audio && (video_extra || reference)) || (!b.audio && padding.is_some()) {
            return Err(BAD.into());
        }
        b.padding_ns = padding.unwrap_or(0);
        b.duration_ms = duration;
        Ok(b)
    }

    pub fn next(&mut self) -> Result<Option<u32>> {
        if self.done {
            return Ok(None);
        }
        let Some((pts, b)) = self.next_block()? else {
            let start = self.clock.first_ms.ok_or(BAD)?;
            let length = self
                .frames
                .checked_sub(self.discard + self.header.preskip)
                .filter(|n| *n > 0)
                .ok_or(BAD)?;
            let end = self.clock.end(length)?;
            if end > MAX_FRAMES * 3 || start * 48 + length > MAX_FRAMES * 3 {
                return Err(TOO_LONG.into());
            }
            // A video's declared block duration counts as part of its tail.
            // Never let the presence of an unrelated video frame excuse a
            // declared recording duration longer than the verified audio.
            let mut extent = end;
            if self.header.video.is_some() {
                let video_end = self.video_end_ms.ok_or(BAD)? * 48;
                if video_end > end + self.clock.last_count
                    || start > self.video_start_ms.ok_or(BAD)? + 120
                {
                    return Err(BAD.into());
                }
                extent = extent.max(video_end);
            }
            // Account for Opus pre-roll and two rounded ms boundaries.
            if let Some(ms) = self.header.duration_ms {
                let declared = ms * 48.;
                let rounding = (self.header.preskip + 96) as f64;
                if (declared - extent as f64).abs() > rounding
                    || (self.header.video.is_some() && (declared - end as f64).abs() > 5760.)
                {
                    return Err(BAD.into());
                }
            }
            self.input.finish()?;
            self.done = true;
            return Ok(None);
        };
        let count = packet::frames(&self.packet)?;
        if self.discard != 0 {
            return Err(BAD.into());
        }
        self.clock
            .observe(pts, self.frames, count, self.header.preskip == 0)?;
        self.discard = ((b.padding_ns * 48_000 + 500_000_000) / 1_000_000_000) as usize;
        if self.discard >= count
            || b.duration_ms
                .is_some_and(|n| n != ((count - self.discard + 24) / 48) as u64)
        {
            return Err(BAD.into());
        }
        self.frames += count;
        // A final packet may extend beyond the audible end by the pre-skip
        // and at most one packet of DiscardPadding.
        if self.clock.first_ms.ok_or(BAD)? * 48 + self.frames
            > MAX_FRAMES * 3 + self.header.preskip + 5760
            || pts * 48 + count > MAX_FRAMES * 3 + self.header.preskip + self.discard
        {
            return Err(TOO_LONG.into());
        }
        Ok(Some(count as u32))
    }

    pub fn finish(&self) -> Result<()> {
        if !self.done {
            return Err(BAD.into());
        }
        self.input.finish()
    }
}
