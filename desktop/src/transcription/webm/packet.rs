//! Validate Opus framing before passing a packet to AudioToolbox. Reject
//! truncated and empty frames, including in code-3 CBR/VBR packets.
use super::{BAD, Result};

fn byte(rest: &mut &[u8]) -> Result<usize> {
    let (b, tail) = rest.split_first().ok_or(BAD)?;
    *rest = tail;
    Ok(usize::from(*b))
}

fn valid_size(size: usize) -> Result<usize> {
    if !(1..=1275).contains(&size) {
        return Err(BAD.into());
    }
    Ok(size)
}

pub(super) fn frames(mut rest: &[u8]) -> Result<usize> {
    let toc = byte(&mut rest)?;
    let config = toc >> 3;
    let duration = match config {
        0..=11 => [480, 960, 1920, 2880][config % 4],
        12..=15 => [480, 960][config % 2],
        _ => [120, 240, 480, 960][config % 4],
    };
    let (count, vbr) = match toc & 3 {
        0 => (1, false),
        1 => (2, false),
        2 => (2, true),
        _ => {
            let control = byte(&mut rest)?;
            if control & 0x40 != 0 {
                let mut padding = 0;
                loop {
                    let n = byte(&mut rest)?;
                    if n < 255 {
                        padding += n;
                        break;
                    }
                    padding += 254;
                }
                rest = rest
                    .get(..rest.len().checked_sub(padding).ok_or(BAD)?)
                    .ok_or(BAD)?;
            }
            (control & 0x3f, control & 0x80 != 0)
        }
    };
    if count == 0 || count * duration > 5760 {
        return Err(BAD.into());
    }
    if vbr {
        let mut used = 0;
        for _ in 1..count {
            let mut n = byte(&mut rest)?;
            if n >= 252 {
                n += 4 * byte(&mut rest)?;
            }
            used += valid_size(n)?;
        }
        valid_size(rest.len().checked_sub(used).ok_or(BAD)?)?;
    } else {
        if !rest.len().is_multiple_of(count) {
            return Err(BAD.into());
        }
        valid_size(rest.len() / count)?;
    }
    Ok(count * duration)
}
