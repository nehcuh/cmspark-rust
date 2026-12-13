//! #260 experimental anonymous speaker grouping. Only the model pinned by
//! the existing manifest is accepted. No reference voices or persistent IDs.
use super::catalog::speaker;
use std::{
    io::Cursor,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tract_onnx::prelude::{
    Framework, InferenceModelExt, IntoRunnable, Tensor, TypedRunnableModel, tvec,
};
use zeroize::Zeroizing;

mod cluster;
mod fbank;
pub(crate) use cluster::cluster;

const INVALID: &str = "音频片段无效，无法计算说话人特征。";
const FAILED: &str = "本机说话人分组模型运行失败。";
const MAX_SAMPLES: usize = 16_000 * 60;
pub(crate) type Vector = [f32; 192];

fn check(stop: &AtomicBool) -> Result<(), String> {
    if stop.load(Ordering::Acquire) {
        Err("已停止说话人分组。".into())
    } else {
        Ok(())
    }
}

pub(crate) struct Engine(Arc<TypedRunnableModel>);
impl Engine {
    pub(crate) fn open(path: &Path, stop: &AtomicBool) -> Result<Self, String> {
        check(stop)?;
        // Use the same verified bytes, never reopen the pathname in tract.
        let data = speaker::read(path, stop)?;
        check(stop)?;
        let graph = tract_onnx::onnx()
            .model_for_read(&mut Cursor::new(data))
            .and_then(|m| m.into_optimized())
            .and_then(|m| m.into_runnable())
            .map_err(|_| FAILED)?;
        check(stop)?;
        Ok(Self(graph))
    }
    pub(crate) fn vector(&self, pcm: &[f32], stop: &AtomicBool) -> Result<Vector, String> {
        check(stop)?;
        if pcm.len() < 560 || !super::audible(pcm) {
            return Err(INVALID.into());
        }
        let features = fbank::normalized(pcm, stop)?;
        check(stop)?;
        let input =
            Tensor::from_shape(&[1, features.len() / 80, 80], &features).map_err(|_| FAILED)?;
        let outputs = self.0.run(tvec!(input.into())).map_err(|_| FAILED)?;
        check(stop)?;
        if outputs.len() != 1 || outputs[0].shape() != [1, 192] {
            return Err(FAILED.into());
        }
        let values = outputs[0]
            .to_plain_array_view::<f32>()
            .map_err(|_| FAILED)?;
        let result: &Vector = values
            .as_slice()
            .and_then(|v| v.try_into().ok())
            .ok_or(FAILED)?;
        if !result.iter().all(|x| x.is_finite()) || !result.iter().any(|x| x.abs() > 1e-9) {
            return Err(FAILED.into());
        }
        Ok(*result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pcm() -> Vec<f32> {
        let mut x = 23u32;
        (0..16000)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                ((x >> 16) as i32 - 32768) as f32 / 32768.
            })
            .collect()
    }
    #[test]
    fn matches_companion_fbank_and_cmn_for_full_frames_and_zero_padding() {
        let flag = AtomicBool::new(false);
        let flat = fbank::normalized(&pcm(), &flag).unwrap();
        assert_eq!(flat.len(), 98 * 80);
        // Full-precision fixture generated with the existing fbank.ts.
        for (i, x) in [
            (2, 0.),
            (15, -1.3498164),
            (43, 0.7843711),
            (116, -2.154434),
            (505, -0.7210075),
            (1379, 1.3311104),
            (2503, 1.3389425),
            (5030, 0.4331006),
            (7839, -0.50085425),
        ] {
            assert!((flat[i] - x).abs() < 1e-5, "{i}: {}", flat[i]);
        }
        assert_eq!(
            *fbank::normalized(&[0.125; 239], &flag).unwrap(),
            vec![0.; 80]
        );
        assert!(fbank::normalized(&[f32::NAN], &flag).is_err());
        flag.store(true, Ordering::Release);
        assert!(fbank::normalized(&pcm(), &flag).is_err());
        assert!(Engine::open(Path::new("unused"), &flag).is_err());
    }
    #[test]
    #[ignore = "requires pinned speaker.onnx, synthetic PCM only"]
    fn pinned_eres2net_matches_onnxruntime_for_all_dimensions() {
        let flag = AtomicBool::new(false);
        let path = std::env::var_os("CMSPARK_TEST_SPEAKER_ONNX").unwrap();
        let model = Engine::open(Path::new(&path), &flag).unwrap();
        let expected: Vec<f32> = include_str!("embedding/test_reference.txt")
            .lines()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(expected.len(), 192);
        let actual = model.vector(&pcm(), &flag).unwrap();
        let max = actual
            .iter()
            .zip(&expected)
            .map(|(a, b)| (a - b).abs())
            .fold(0f32, f32::max);
        eprintln!("3D-Speaker synthetic PCM, 192 elements max absolute error {max}");
        assert!(max < 1e-4);
        assert!(model.vector(&[0.; 16000], &flag).is_err());
        flag.store(true, Ordering::Release);
        assert!(model.vector(&pcm(), &flag).is_err());
    }
}
