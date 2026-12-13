//! Explicit experimental acoustic grouping, not identity recognition.
//! Use the actual audio aligned to each transcript interval. Never create
//! alternating labels from text, retain a voiceprint or infer real names.
use super::*;
use std::f32::consts::TAU;

const RATE: usize = 16_000;
const FRAME: usize = 512;
const BANDS: [f32; 12] = [
    125., 180., 250., 350., 500., 700., 950., 1250., 1650., 2200., 3000., 4100.,
];
type Vector = [f32; 15];
const INSUFFICIENT: &str = "录音中可区分的有效语音不足，请手动署名或减少分组数";

fn frame(stamp: &str) -> Option<usize> {
    let (clock, millis) = stamp.split_once('.')?;
    let mut parts = clock.split(':');
    let h = parts.next()?.parse::<usize>().ok()?;
    let m = parts.next()?.parse::<usize>().ok()?;
    let s = parts.next()?.parse::<usize>().ok()?;
    let ms = millis.parse::<usize>().ok()?;
    if h > 99 || m >= 60 || s >= 60 || ms >= 1000 || millis.len() != 3 || parts.next().is_some() {
        return None;
    }
    Some((h * 3600 + m * 60 + s) * RATE + ms * 16)
}

pub(super) fn interval(row: &Row) -> Option<(usize, usize)> {
    let (from, to) = row
        .stamp
        .strip_prefix('[')?
        .strip_suffix(']')?
        .split_once('–')?;
    let (from, to) = (frame(from)?, frame(to)?);
    (to > from).then_some((from, to))
}

fn range(row: &Row) -> Option<(usize, usize)> {
    interval(row).filter(|&(from, to)| to - from >= RATE / 3)
}

#[derive(Default)]
struct Features {
    sum: Vector,
    voiced: usize,
    frames: usize,
    covered: usize,
}

impl Features {
    fn observe(&mut self, samples: &[f32]) {
        self.covered += samples.len();
        if samples.len() < FRAME {
            return;
        }
        // At most 32 windows per contiguous span; normalize loudness so the
        // distance is driven primarily by spectral shape and pitch.
        let steps = (samples.len() / FRAME).clamp(1, 32);
        for i in 0..steps {
            let start = (samples.len() - FRAME) * (2 * i + 1) / (2 * steps);
            let raw = &samples[start..start + FRAME];
            let mean = raw.iter().sum::<f32>() / FRAME as f32;
            let mut window = [0.; FRAME];
            let mut energy = 0.;
            let mut crossings = 0;
            for (j, x) in window.iter_mut().enumerate() {
                *x = raw[j] - mean;
                energy += *x * *x;
                if j > 0 && raw[j].is_sign_positive() != raw[j - 1].is_sign_positive() {
                    crossings += 1;
                }
            }
            let rms = (energy / FRAME as f32).sqrt();
            if !rms.is_finite() || rms < 0.001 {
                continue;
            }
            for x in &mut window {
                *x /= rms;
            }
            // Normalized autocorrelation over roughly 75–400 Hz. Require a
            // voiced peak. Unvoiced or silent windows have no invented pitch.
            let mut best = 0.;
            let mut pitch = 0.;
            for lag in (40..214).step_by(2) {
                let (mut cross, mut norm) = (0., 0.);
                for j in (lag..FRAME).step_by(4) {
                    cross += window[j] * window[j - lag];
                    norm += window[j] * window[j] + window[j - lag] * window[j - lag];
                }
                let c = 2. * cross / (norm + 1e-6);
                if c > best + 0.015 {
                    best = c;
                    pitch = RATE as f32 / lag as f32;
                }
            }
            if best > 0.45 {
                self.voiced += 1;
                self.sum[0] += pitch.ln();
            }
            self.frames += 1;
            self.sum[1] += crossings as f32 / FRAME as f32;
            let mut weighted = 0.;
            let mut power = 0.;
            // A Goertzel bank evaluates selected frequencies without a large
            // FFT allocation or a second inference runtime.
            for (index, hz) in BANDS.into_iter().enumerate() {
                let coeff = 2. * (TAU * hz / RATE as f32).cos();
                let (mut a, mut b) = (0., 0.);
                for sample in &window {
                    let next = sample + coeff * a - b;
                    b = a;
                    a = next;
                }
                let p = (a * a + b * b - coeff * a * b).max(0.);
                self.sum[3 + index] += p.ln_1p();
                weighted += p * hz;
                power += p;
            }
            self.sum[2] += weighted / (power + 1e-6);
        }
    }

    fn finish(mut self, expected: usize) -> Option<Vector> {
        if self.covered != expected || self.frames < 4 || self.voiced < 2 {
            return None;
        }
        self.sum[0] /= self.voiced as f32;
        for x in &mut self.sum[1..] {
            *x /= self.frames as f32;
        }
        self.sum.iter().all(|x| x.is_finite()).then_some(self.sum)
    }
}

fn distance(a: &Vector, b: &Vector) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

fn cluster(points: &mut [Vector], k: usize, stop: &AtomicBool) -> Result<Vec<usize>> {
    if !(2..=6).contains(&k) || points.len() < k * 2 {
        return Err(INSUFFICIENT.into());
    }
    for d in 0..points[0].len() {
        let mean = points.iter().map(|p| p[d]).sum::<f32>() / points.len() as f32;
        let scale = (points.iter().map(|p| (p[d] - mean).powi(2)).sum::<f32>()
            / points.len() as f32)
            .sqrt();
        let floor = match d {
            0 => 0.07,
            1 => 0.01,
            2 => 80.,
            _ => 0.4,
        };
        for p in points.iter_mut() {
            p[d] = (p[d] - mean) / scale.max(floor) * if d == 0 { 2.5 } else { 1. };
        }
    }
    let mut centers = vec![points[0]];
    while centers.len() < k {
        let nearest = |p: &Vector| {
            centers
                .iter()
                .map(|c| distance(c, p))
                .fold(f32::INFINITY, f32::min)
        };
        let point = points
            .iter()
            .max_by(|x, y| nearest(x).total_cmp(&nearest(y)))
            .ok_or(INSUFFICIENT)?;
        if nearest(point) < 0.5 {
            return Err(INSUFFICIENT.into());
        }
        centers.push(*point);
    }
    let mut labels = vec![usize::MAX; points.len()];
    for _ in 0..24 {
        check(stop)?;
        let mut counts = vec![0usize; k];
        let mut sums = vec![[0.; 15]; k];
        let mut changed = false;
        for (p, label) in points.iter().zip(&mut labels) {
            let nearest = centers
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| distance(a, p).total_cmp(&distance(b, p)))
                .ok_or(INSUFFICIENT)?
                .0;
            changed |= *label != nearest;
            *label = nearest;
            counts[nearest] += 1;
            for (sum, value) in sums[nearest].iter_mut().zip(p) {
                *sum += value;
            }
        }
        if counts.contains(&0) {
            return Err(INSUFFICIENT.into());
        }
        if !changed {
            break;
        }
        for i in 0..k {
            centers[i] = sums[i].map(|v| v / counts[i] as f32);
        }
    }
    let mut ids = vec![0; k];
    let mut next = 1;
    for label in &mut labels {
        if ids[*label] == 0 {
            ids[*label] = next;
            next += 1;
        }
        *label = ids[*label];
    }
    Ok(labels)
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
    if spans.len() < k * 2 {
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
    let mut vectors = Vec::new();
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
