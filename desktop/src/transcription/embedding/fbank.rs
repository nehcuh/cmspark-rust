//! Reproduce the shipped fbank.ts preprocessor. Window, twiddle and
//! accumulated products round at the same Float32Array boundaries.
use super::*;
use std::f64::consts::TAU;
use std::sync::OnceLock;
const N: usize = 512;
const WINDOW: usize = 400;
const STEP: usize = 160;
const BINS: usize = 80;

struct Filters {
    win: [f32; WINDOW],
    bank: [Vec<(usize, f32)>; BINS],
    twiddles: Vec<(f64, f64)>,
}
impl Filters {
    fn new() -> Self {
        let mel = |hz: f64| 2595. * (1. + hz / 700.).log10();
        let low = mel(20.);
        let interval = mel(8000.) - low;
        let position = |i: f64| low + interval * i / BINS as f64;
        let win = std::array::from_fn(|i| {
            (0.5 - 0.5 * (TAU * i as f64 / (WINDOW - 1) as f64).cos()).powf(0.85) as f32
        });
        let bank = std::array::from_fn(|b| {
            let b = b as f64;
            let (l, c, r) = (position(b), position(b + 0.5), position(b + 1.));
            (0..=N / 2)
                .filter_map(|i| {
                    let x = mel(i as f64 * 16000. / N as f64);
                    if x <= l || x >= r {
                        return None;
                    }
                    Some((
                        i,
                        if x <= c {
                            (x - l) / (c - l)
                        } else {
                            (r - x) / (r - c)
                        } as f32,
                    ))
                })
                .collect()
        });
        let mut twiddles = Vec::with_capacity(N - 1);
        for bits in 1..=N.ilog2() {
            let width = 1usize << bits;
            let (wi, wr) = (-TAU / width as f64).sin_cos();
            let (mut cr, mut ci) = (1., 0.);
            for _ in 0..width / 2 {
                twiddles.push((cr, ci));
                (cr, ci) = (cr * wr - ci * wi, cr * wi + ci * wr);
            }
        }
        Self {
            win,
            bank,
            twiddles,
        }
    }
    fn row(&self, pcm: &[f32], out: &mut [f32]) {
        let mut re = Zeroizing::new([0f32; N]);
        let mut im = Zeroizing::new([0f32; N]);
        for (i, (v, w)) in pcm.iter().zip(self.win.iter()).enumerate() {
            re[i.reverse_bits() >> (usize::BITS - N.ilog2())] = *v * *w;
        }
        for bits in 1..=N.ilog2() {
            let width = 1usize << bits;
            let half = width / 2;
            for start in (0..N).step_by(width) {
                for k in 0..half {
                    let a = start + k;
                    let b = a + half;
                    let (cr, ci) = self.twiddles[half - 1 + k];
                    let vr = re[b] as f64 * cr - im[b] as f64 * ci;
                    let vi = re[b] as f64 * ci + im[b] as f64 * cr;
                    let (ur, ui) = (re[a] as f64, im[a] as f64);
                    re[a] = (ur + vr) as f32;
                    re[b] = (ur - vr) as f32;
                    im[a] = (ui + vi) as f32;
                    im[b] = (ui - vi) as f32;
                }
            }
        }
        for (bin, weights) in out.iter_mut().zip(&self.bank) {
            let energy = weights
                .iter()
                .map(|&(i, w)| {
                    let (r, j) = (f64::from(re[i]), f64::from(im[i]));
                    (r * r + j * j) * f64::from(w)
                })
                .sum::<f64>();
            *bin = energy.max(1e-10).ln() as f32;
        }
    }
}
pub(super) fn normalized(pcm: &[f32], stop: &AtomicBool) -> Result<Zeroizing<Vec<f32>>, String> {
    static FILTERS: OnceLock<Filters> = OnceLock::new();
    let filters = FILTERS.get_or_init(Filters::new);
    if pcm.is_empty()
        || pcm.len() > MAX_SAMPLES
        || !pcm.iter().all(|v| v.is_finite() && v.abs() <= 1.)
    {
        return Err(INVALID.into());
    }
    let frames = 1 + pcm.len().saturating_sub(WINDOW) / STEP;
    let mut flat = Zeroizing::new(vec![0.; frames * BINS]);
    let mut sum = Zeroizing::new([0f64; BINS]);
    for (i, row) in flat.as_chunks_mut::<BINS>().0.iter_mut().enumerate() {
        check(stop)?;
        filters.row(&pcm[i * STEP..], row);
        for (s, x) in sum.iter_mut().zip(row) {
            *s += f64::from(*x);
        }
    }
    for row in flat.as_chunks_mut::<BINS>().0.iter_mut() {
        for (x, s) in row.iter_mut().zip(sum.iter()) {
            *x = (f64::from(*x) - s / frames as f64) as f32;
        }
    }
    Ok(flat)
}
