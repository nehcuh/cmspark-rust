//! Experimental acoustic features for an explicitly confirmed grouping.
//! Use only with real, time-aligned audio. Never derive names from these
//! values or serialize any per-voice feature data.
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use zeroize::{Zeroize, Zeroizing};

pub(crate) const RATE: usize = 16_000;
const FRAME: usize = 512;
const BANDS: [f32; 12] = [
    125., 180., 250., 350., 500., 700., 950., 1250., 1650., 2200., 3000., 4100.,
];
pub(crate) type Vector = [f32; 15];
const INSUFFICIENT: &str = "录音中可区分的有效语音不足，请手动署名或减少分组数";
const STOPPED: &str = "已停止分组";

#[derive(Default)]
pub(crate) struct Features {
    sum: Vector,
    voiced: usize,
    frames: usize,
    covered: usize,
}

impl Drop for Features {
    fn drop(&mut self) {
        self.sum.zeroize();
    }
}

impl Features {
    pub(crate) fn observe(&mut self, samples: &[f32]) {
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

    pub(crate) fn finish(mut self, expected: usize) -> Option<Vector> {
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

// Cluster labels are numbered 1..=6 in encounter order. Avoid collisions
// with existing names across both desktop and extension spelling variants,
// or a later bulk rename could unexpectedly change a verified attribution.
pub(crate) fn available_ids<'a>(existing: impl Iterator<Item = &'a str>) -> [usize; 6] {
    let reserved: std::collections::BTreeSet<String> = existing
        .map(|name| name.split_whitespace().collect())
        .collect();
    let mut ordinal = 0;
    std::array::from_fn(|_| {
        loop {
            ordinal += 1;
            if !reserved.contains(&format!("发言人{ordinal}")) {
                return ordinal;
            }
        }
    })
}

fn distance(a: &Vector, b: &Vector) -> f32 {
    a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
}

pub(crate) fn cluster(
    points: &mut [Vector],
    k: usize,
    stop: &AtomicBool,
) -> Result<Vec<usize>, String> {
    if stop.load(Ordering::Acquire) {
        return Err(STOPPED.into());
    }
    if !matches!(k, 0 | 2..=6)
        || points.len() < k.max(2) * 2
        || points.iter().flatten().any(|v| !v.is_finite())
    {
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
    if k != 0 {
        return assign(points, k, stop);
    }
    // Same selection criterion as Companion's audio_cluster. A silent or
    // ambiguous recording never gets a fabricated two-person fallback.
    let mut best = None;
    let mut score = 0_f32;
    for n in 2..=6.min(points.len() / 2) {
        if stop.load(Ordering::Acquire) {
            return Err(STOPPED.into());
        }
        if let Ok(labels) = assign(points, n, stop) {
            let separation = silhouette(points, &labels, n, stop)?;
            if separation > score {
                score = separation;
                best = Some(labels);
            }
        }
    }
    if stop.load(Ordering::Acquire) {
        return Err(STOPPED.into());
    }
    best.ok_or_else(|| INSUFFICIENT.into())
}

// All turns participate in the clustering. For long meetings use at most
// 128 evenly spaced anchors for scoring; no n-by-n allocation or upload.
fn silhouette(
    points: &[Vector],
    labels: &[usize],
    k: usize,
    stop: &AtomicBool,
) -> Result<f32, String> {
    let mut counts = [0usize; 6];
    for label in labels {
        counts[*label - 1] += 1;
    }
    let samples = points.len().min(128);
    let mut total = 0.;
    for i in 0..samples {
        if stop.load(Ordering::Acquire) {
            return Err(STOPPED.into());
        }
        let at = i * (points.len() - 1) / (samples - 1);
        let own = labels[at] - 1;
        let mut sums = [0.; 6];
        for (point, label) in points.iter().zip(labels) {
            sums[*label - 1] += distance(&points[at], point).sqrt();
        }
        let within = sums[own] / (counts[own] - 1) as f32;
        let next = (0..k)
            .filter(|&j| j != own)
            .map(|j| sums[j] / counts[j] as f32)
            .fold(f32::INFINITY, f32::min);
        if next.max(within) > 0. {
            total += (next - within) / next.max(within);
        }
    }
    Ok(total / samples as f32)
}

fn assign(points: &[Vector], k: usize, stop: &AtomicBool) -> Result<Vec<usize>, String> {
    let mut centers = Zeroizing::new(vec![points[0]]);
    while centers.len() < k {
        if stop.load(Ordering::Acquire) {
            return Err(STOPPED.into());
        }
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
        if stop.load(Ordering::Acquire) {
            return Err(STOPPED.into());
        }
        let mut counts = vec![0usize; k];
        let mut sums = Zeroizing::new(vec![[0.; 15]; k]);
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
    let mut final_counts = [0usize; 6];
    let mut next = 1;
    for label in &mut labels {
        if ids[*label] == 0 {
            ids[*label] = next;
            next += 1;
        }
        *label = ids[*label];
        final_counts[*label - 1] += 1;
    }
    if final_counts[..k].iter().any(|&n| n < 2) {
        return Err(INSUFFICIENT.into());
    }
    Ok(labels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auto_requires_repeatable_acoustic_groups_and_is_bounded_on_long_input() {
        let point = |x: f32| {
            let mut p = [0.; 15];
            p[0] = x;
            p
        };
        let stop = AtomicBool::default();
        for n in [2, 3, 6] {
            let expected = (0..132).map(|i| 1 + i % n).collect::<Vec<_>>();
            let mut points = expected
                .iter()
                .map(|&i| point(i as f32))
                .collect::<Vec<_>>();
            assert_eq!(cluster(&mut points, 0, &stop).unwrap(), expected);
        }
        for k in [0, 1, 2, 7, usize::MAX] {
            assert!(cluster(&mut [point(1.), point(2.), point(2.), point(2.)], k, &stop).is_err());
            assert!(cluster(&mut [point(1.); 8], k, &stop).is_err());
        }
        assert!(
            cluster(
                &mut [point(1.), point(1.), point(2.), point(f32::NAN)],
                0,
                &stop
            )
            .is_err()
        );
        assert!(
            cluster(
                &mut [point(1.), point(1.), point(2.), point(2.)],
                0,
                &AtomicBool::new(true)
            )
            .is_err()
        );
    }
}
