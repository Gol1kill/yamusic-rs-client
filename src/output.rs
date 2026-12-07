
use crate::config::log;
use rodio::cpal::traits::{DeviceTrait, StreamTrait};
use rodio::cpal::{self, FromSample, SampleFormat, SizedSample, StreamConfig, SupportedStreamConfig};
use rodio::dynamic_mixer::{self, DynamicMixer, DynamicMixerController};
use rodio::queue::SourcesQueueOutput;
use rodio::{Sink, Source, StreamError};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const TAP_LEN: usize = 32;

pub struct Tap {
    on: AtomicBool,
    ring: [AtomicU32; TAP_LEN],
    pos: AtomicUsize,
    writes: AtomicU32,
    rate: AtomicU32,
}

pub static TAP: Tap = Tap {
    on: AtomicBool::new(false),
    ring: [const { AtomicU32::new(0) }; TAP_LEN],
    pos: AtomicUsize::new(0),
    writes: AtomicU32::new(0),
    rate: AtomicU32::new(44_100),
};

#[cfg_attr(target_os = "android", allow(dead_code))]
impl Tap {
    pub fn listen(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> (u32, [f32; TAP_LEN], u32) {
        let pos = self.pos.load(Ordering::Relaxed);
        let samples = std::array::from_fn(|i| f32::from_bits(self.ring[(pos + i) % TAP_LEN].load(Ordering::Relaxed)));
        (self.writes.load(Ordering::Relaxed), samples, self.rate.load(Ordering::Relaxed))
    }
}

fn fill<T: SizedSample + FromSample<f32>>(data: &mut [T], mixer: &mut DynamicMixer<f32>, channels: usize) {
    if !TAP.on.load(Ordering::Relaxed) {
        data.iter_mut().for_each(|d| *d = T::from_sample(mixer.next().unwrap_or(0.0)));
        return;
    }
    let from = (data.len() / channels).saturating_sub(TAP_LEN);
    let mut pos = TAP.pos.load(Ordering::Relaxed);
    for (i, frame) in data.chunks_mut(channels).enumerate() {
        let mut sum = 0.0;
        for d in frame {
            let s = mixer.next().unwrap_or(0.0);
            sum += s;
            *d = T::from_sample(s);
        }
        if i >= from {
            TAP.ring[pos].store((sum / channels as f32).to_bits(), Ordering::Relaxed);
            pos = (pos + 1) % TAP_LEN;
        }
    }
    TAP.pos.store(pos, Ordering::Relaxed);
    TAP.writes.fetch_add(1, Ordering::Relaxed);
}

pub struct Output {
    _stream: cpal::Stream,
    mixer: Arc<DynamicMixerController<f32>>,
    channels: u16,
    sample_rate: u32,
    broken: Arc<AtomicBool>,
}

impl Output {
    pub fn open(dev: &cpal::Device) -> Result<Output, StreamError> {
        let default = dev.default_output_config().map_err(StreamError::DefaultStreamConfigError)
            .and_then(|config| Output::open_with(dev, config));
        default.or_else(|e| {
            dev.supported_output_configs()
                .map_err(StreamError::SupportedStreamConfigsError)?
                .flat_map(fallback_formats)
                .find_map(|config| Output::open_with(dev, config).ok())
                .ok_or(e)
        })
    }

    pub fn open_with(dev: &cpal::Device, config: SupportedStreamConfig) -> Result<Output, StreamError> {
        let cfg = config.config();
        #[cfg(windows)]
        {
            let mut buffered = cfg.clone();
            buffered.buffer_size = cpal::BufferSize::Fixed(cfg.sample_rate.0 / 10);
            Self::open_config(dev, config.sample_format(), &buffered)
                .or_else(|_| Self::open_config(dev, config.sample_format(), &cfg))
        }
        #[cfg(not(windows))]
        Self::open_config(dev, config.sample_format(), &cfg)
    }

    fn open_config(dev: &cpal::Device, format: SampleFormat, cfg: &StreamConfig) -> Result<Output, StreamError> {
        let sample_rate = cfg.sample_rate.0;
        let (mixer, out) = dynamic_mixer::mixer::<f32>(cfg.channels, sample_rate);
        let broken = Arc::new(AtomicBool::new(false));
        let stream = match format {
            SampleFormat::F32 => build::<f32>(dev, cfg, out, &broken),
            SampleFormat::F64 => build::<f64>(dev, cfg, out, &broken),
            SampleFormat::I8 => build::<i8>(dev, cfg, out, &broken),
            SampleFormat::I16 => build::<i16>(dev, cfg, out, &broken),
            SampleFormat::I32 => build::<i32>(dev, cfg, out, &broken),
            SampleFormat::I64 => build::<i64>(dev, cfg, out, &broken),
            SampleFormat::U8 => build::<u8>(dev, cfg, out, &broken),
            SampleFormat::U16 => build::<u16>(dev, cfg, out, &broken),
            SampleFormat::U32 => build::<u32>(dev, cfg, out, &broken),
            SampleFormat::U64 => build::<u64>(dev, cfg, out, &broken),
            _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
        }
        .map_err(StreamError::BuildStreamError)?;
        stream.play().map_err(StreamError::PlayStreamError)?;
        TAP.rate.store(sample_rate, Ordering::Relaxed);
        Ok(Output { _stream: stream, mixer, channels: cfg.channels, sample_rate, broken })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn sink(&self) -> Sink {
        attach_sink(&self.mixer, self.channels, self.sample_rate)
    }

    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }
}

fn attach_sink(mixer: &DynamicMixerController<f32>, channels: u16, sample_rate: u32) -> Sink {
    let (sink, queue) = Sink::new_idle();
    mixer.add(DeviceQueue {
        queue,
        channels,
        sample_rate,
        channel: 0,
        source_channels: 0,
        first: 0.0,
    });
    sink
}

struct DeviceQueue {
    queue: SourcesQueueOutput<f32>,
    channels: u16,
    sample_rate: u32,
    channel: u16,
    source_channels: u16,
    first: f32,
}

impl Iterator for DeviceQueue {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        let sample = match self.channel {
            0 => {
                self.first = self.queue.next()?;
                self.source_channels = self.queue.channels();
                self.first
            }
            channel if channel < self.source_channels => self.queue.next()?,
            1 => self.first,
            _ => 0.0,
        };
        self.channel += 1;
        if self.channel == self.channels {
            self.channel = 0;
            for _ in self.channels..self.source_channels {
                self.queue.next();
            }
        }
        Some(sample)
    }
}

impl Source for DeviceQueue {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn build<T: SizedSample + FromSample<f32>>(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    mut mixer: DynamicMixer<f32>,
    broken: &Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let broken = broken.clone();
    let channels = cfg.channels.max(1) as usize;
    dev.build_output_stream::<T, _, _>(
        cfg,
        move |data, _| fill(data, &mut mixer, channels),
        move |e| {
            if !broken.swap(true, Ordering::Relaxed) {
                log(format!("аудиовыход: {e}"));
            }
        },
        None,
    )
}

fn fallback_formats(config: cpal::SupportedStreamConfigRange) -> impl Iterator<Item = SupportedStreamConfig> {
    let min = config.min_sample_rate();
    let max = config.max_sample_rate();
    let cd = cpal::SampleRate(44_100);
    let studio = cpal::SampleRate(48_000);
    [
        Some(max),
        (min < cd && cd < max).then_some(cd),
        (min < studio && studio < max).then_some(studio),
        (min != max).then_some(min),
    ].into_iter().flatten().map(move |rate| config.with_sample_rate(rate))
}

#[cfg(test)]
#[test]
fn output_rate_fallback_keeps_cd_rate_and_lower_bound() {
    let rates = |min, max| {
        let range = cpal::SupportedStreamConfigRange::new(2, cpal::SampleRate(min), cpal::SampleRate(max),
            cpal::SupportedBufferSize::Unknown, SampleFormat::F32);
        fallback_formats(range).map(|cfg| cfg.sample_rate().0).collect::<Vec<_>>()
    };
    assert_eq!(rates(32_000, 192_000), [192_000, 44_100, 48_000, 32_000]);
    assert_eq!(rates(44_100, 48_000), [48_000, 44_100]);
    assert_eq!(rates(48_000, 48_000), [48_000]);
}

#[cfg(test)]
#[test]
fn idle_sink_preserves_the_first_track_frame() {
    use rodio::buffer::SamplesBuffer;

    let formats = [(44_100, 2), (48_000, 2), (192_000, 2), (48_000, 6), (48_000, 8)];
    for (rate, channels) in formats {
        let (input, mut mixer) = dynamic_mixer::mixer(channels, rate);
        let sink = attach_sink(&input, channels, rate);
        let channels = usize::from(channels);
        fill(&mut vec![0.0f32; 2111 * channels], &mut mixer, channels);
        let samples: Vec<f32> = (0..4096)
            .flat_map(|frame| {
                let amplitude = 0.25 + frame as f32 / 8192.0;
                [amplitude, -amplitude]
            })
            .collect();
        sink.append(SamplesBuffer::new(2, rate, samples.clone()));
        let mut rendered = vec![0.0f32; 4096 * channels];
        fill(&mut rendered, &mut mixer, channels);
        let mut frames = rendered
            .chunks_exact(channels)
            .skip_while(|frame| frame.iter().all(|&sample| sample == 0.0));
        for expected in samples.as_chunks::<2>().0.iter().take(1000) {
            let frame = frames.next().expect("track did not reach the mixer");
            assert_eq!(&frame[..2], expected, "{rate} Hz, {channels} output channels");
            assert!(frame[2..].iter().all(|&sample| sample == 0.0));
        }
    }
}
