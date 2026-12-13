//! Decode one bounded packet to mono 16 kHz. The Opus decoder handles
//! stereo downmix and band limiting. No subprocess, plugins or network I/O.
use super::*;
use opus_pure::OpusDecoder;

pub(super) fn decode(
    mut stream: Stream<'_>,
    stop: &AtomicBool,
    mut emit: impl FnMut(usize, &[f32]) -> Result<()>,
) -> Result<()> {
    if !matches!(stream.header.channels, 1 | 2) {
        return Err(BAD.into());
    }
    let mut decoder = OpusDecoder::new(RATE as i32, 1).map_err(|_| BAD)?;
    let mut output = Output::new(&stream, 0);
    let mut pcm = [0f32; TAIL];
    while let Some(frames) = stream.next()? {
        check(stop)?;
        let expected = frames as usize / 3;
        if stream.packet.is_empty() || !(1..=pcm.len()).contains(&expected) {
            return Err(BAD.into());
        }
        let count = decoder
            .decode(&stream.packet, expected, &mut pcm)
            .map_err(|_| BAD)?;
        if count != expected {
            return Err(BAD.into());
        }
        output.push(&mut stream, &pcm[..count], &mut emit)?;
    }
    output.finish(&mut stream, stop, emit)
}
