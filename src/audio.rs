use rodio::{
    mixer::{self, Mixer},
    source::{LimitSettings, Source, Zero},
    Decoder, DeviceSinkBuilder, MixerDeviceSink,
};
use std::{cell::OnceCell, io::Cursor, num::NonZero, time::Duration};

const HOVER_WAV: &[u8] = include_bytes!("../hover.wav");
const CLICK_WAV: &[u8] = include_bytes!("../click.wav");

struct Sounds {
    _output: MixerDeviceSink,
    mixer: Mixer,
}

impl Sounds {
    fn open() -> Option<Self> {
        let output = DeviceSinkBuilder::open_default_sink().ok()?;
        let (mixer, source) = sound_mix();
        output.mixer().add(source);
        Some(Self {
            _output: output,
            mixer,
        })
    }
}

fn sound_mix() -> (Mixer, impl Source + Send) {
    let channels = NonZero::new(2).unwrap();
    let rate = NonZero::new(44_100).unwrap();
    let (mixer, mixed) = mixer::mixer(channels, rate);
    // Keep the shared mix available between effects.
    mixer.add(Zero::new(channels, rate));
    let limiter = LimitSettings::default()
        .with_threshold(-3.0)
        .with_attack(Duration::ZERO);
    (mixer, mixed.limit(limiter))
}

thread_local! {
    static SOUNDS: OnceCell<Option<Sounds>> = const { OnceCell::new() };
}

pub fn hover() {
    play(HOVER_WAV);
}

pub fn click() {
    play(CLICK_WAV);
}

fn play(bytes: &'static [u8]) {
    SOUNDS.with(|sounds| {
        if let (Some(sounds), Ok(effect)) = (
            sounds.get_or_init(Sounds::open).as_ref(),
            Decoder::try_from(Cursor::new(bytes)),
        ) {
            sounds.mixer.add(effect);
        }
    });
}

#[test]
fn rapid_hover_keeps_both_tails_and_limits_overlaps() {
    let effect = || Decoder::try_from(Cursor::new(HOVER_WAV)).unwrap();
    let samples = effect().count();
    let offset = samples / 4;
    let (single, mut reference) = sound_mix();
    single.add(effect());
    let expected: Vec<_> = reference.by_ref().take(samples).collect();

    let (overlap, mut mix) = sound_mix();
    overlap.add(effect());
    assert_eq!(
        mix.by_ref().take(offset).collect::<Vec<_>>(),
        expected[..offset]
    );
    overlap.add(effect());
    let actual: Vec<_> = mix.take(samples).collect();
    for (i, sample) in actual.into_iter().enumerate() {
        let combined = expected[i] + expected.get(i + offset).copied().unwrap_or_default();
        assert!((sample - combined).abs() < 1e-8);
    }

    let (busy, mix) = sound_mix();
    for _ in 0..100 {
        busy.add(effect());
    }
    assert!(mix
        .take(samples)
        .all(|sample| sample.is_finite() && sample.abs() < 1.0));
}
