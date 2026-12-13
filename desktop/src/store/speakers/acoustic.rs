//! Explicit experimental acoustic grouping, not identity recognition.
//! Use the actual audio aligned to each transcript interval. Never create
//! alternating labels from text, retain a voiceprint or infer real names.
use super::*;
use crate::transcription::acoustic::{Features, RATE, cluster};

pub(super) fn interval(row: &Row) -> Option<(usize, usize)> {
    crate::transcription::track::interval(&row.stamp)
}

fn range(row: &Row) -> Option<(usize, usize)> {
    interval(row).filter(|&(from, to)| to - from >= RATE / 3)
}

pub(super) fn suggest(
    path: &Path,
    rows: &[Row],
    k: usize,
    stop: &AtomicBool,
) -> Result<Vec<Option<usize>>> {
    check(stop)?;
    let mut spans = vec![];
    for (i, row) in rows.iter().enumerate() {
        if let Some((a, b)) = range(row) {
            if spans.last().is_some_and(|&(_, _, end)| a < end) {
                return Err("时间范围重叠，请先手动复核".into());
            }
            spans.push((i, a, b));
        }
    }
    if !matches!(k, 0 | 2..=6) || spans.len() < k.max(2) * 2 {
        return Err("每组至少需要两段带起止时间的语音".into());
    }
    let mut features: Vec<_> = spans.iter().map(|_| Features::default()).collect();
    let mut first = 0;
    let mut decoded_end = 0;
    crate::transcription::decode(path, stop, |at, pcm| {
        let end = at + pcm.len();
        decoded_end = end;
        for (index, &(_, a, b)) in spans.iter().enumerate().skip(first) {
            check(stop)?;
            if a >= end {
                break;
            }
            if b > at {
                features[index].observe(&pcm[a.max(at) - at..b.min(end) - at]);
            }
            if b <= end {
                first = index + 1;
            }
        }
        Ok(())
    })?;
    let mut indices = Vec::new();
    let mut vectors = zeroize::Zeroizing::new(Vec::new());
    for ((i, a, b), feature) in spans.into_iter().zip(features) {
        // Timestamps are in milliseconds. A 48 kHz AAC ending at exactly
        // 4.000 s can decode to 63,994 samples at 16 kHz. Clip only a
        // sub-millisecond overhang at EOF. Never fill gaps or infer samples.
        let b = if b > decoded_end && b - decoded_end < RATE / 1000 {
            decoded_end
        } else {
            b
        };
        if let Some(vector) = feature.finish(b - a) {
            indices.push(i);
            vectors.push(vector);
        }
    }
    let labels = cluster(&mut vectors, k, stop)?;
    let mut result = vec![None; rows.len()];
    for (i, label) in indices.into_iter().zip(labels) {
        result[i] = Some(label);
    }
    Ok(result)
}
