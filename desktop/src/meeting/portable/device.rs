use super::*;
use cpal::{
    ErrorKind, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};

fn reason(error: cpal::Error) -> String {
    match error.kind() {
        ErrorKind::PermissionDenied => "系统未允许麦克风访问，请检查系统隐私设置。".into(),
        ErrorKind::DeviceBusy => "当前录音设备正被占用。".into(),
        _ => INPUT.into(),
    }
}

fn stream<T: SizedSample>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    sink: Sender,
) -> Result<cpal::Stream, String>
where
    f32: FromSample<T>,
{
    let channels = config.channels as usize;
    let failed = sink.failed.clone();
    device
        .build_input_stream::<T, _, _>(
            config,
            move |samples, _| sink.push(samples, channels),
            move |e| {
                // Never silently continue on a changed endpoint or known overrun.
                if e.kind() != ErrorKind::RealtimeDenied {
                    failed.store(true, Ordering::Release);
                }
            },
            Some(STALL),
        )
        .map_err(reason)
}

pub(super) fn open(stop: Arc<AtomicBool>) -> Result<(Input, cpal::Stream), String> {
    let device = cpal::default_host()
        .default_input_device()
        .filter(|d| d.supports_input())
        .ok_or(INPUT)?;
    let cfg = device.default_input_config().map_err(reason)?;
    if !matches!(cfg.channels(), 1 | 2) {
        return Err(FORMAT.into());
    }
    let (input, sink) = pipe(cfg.sample_rate(), stop.clone())?;
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, cfg.config(), sink),
        SampleFormat::F64 => stream::<f64>(&device, cfg.config(), sink),
        SampleFormat::I16 => stream::<i16>(&device, cfg.config(), sink),
        SampleFormat::I24 => stream::<cpal::I24>(&device, cfg.config(), sink),
        SampleFormat::I32 => stream::<i32>(&device, cfg.config(), sink),
        SampleFormat::U16 => stream::<u16>(&device, cfg.config(), sink),
        SampleFormat::U8 => stream::<u8>(&device, cfg.config(), sink),
        _ => return Err(FORMAT.into()),
    }?;
    if stop.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    stream.play().map_err(reason)?;
    Ok((input, stream))
}
