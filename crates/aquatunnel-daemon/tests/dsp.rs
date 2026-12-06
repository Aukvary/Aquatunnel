use std::num::NonZeroU32;

use aquatunnel_daemon::dsp::*;

fn near(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.0001, "{actual} != {expected}");
}

fn render<const N: usize>(
    mixer: &mut Mixer<'_>,
    rate: u32,
    microphones: [Option<&[f32]>; SLOTS],
    playback: [Option<&[f32]>; 2],
) -> ([f32; N], [[[f32; N]; 2]; SLOTS]) {
    let mut source = [f32::NAN; N];
    let mut outputs = [[[f32::NAN; N]; 2]; SLOTS];
    mixer
        .process(Block {
            frames: N,
            rate: NonZeroU32::new(rate).unwrap(),
            microphones,
            playback,
            virtual_mic: Some(&mut source),
            outputs: outputs
                .each_mut()
                .map(|channels| channels.each_mut().map(|c| Some(c.as_mut_slice()))),
        })
        .unwrap();
    (source, outputs)
}

#[test]
fn three_microphones_overlap_and_every_mute_point() {
    let mut settings = Parameters::default();
    settings.microphones[0].sends = [true, false, false];
    settings.microphones[1].sends = [false, true, false];
    settings.microphones[2].sends = [false, false, true];
    settings.virtual_mic.sends = [true, false, true];
    let mut mailbox = ParameterMailbox::new(settings).unwrap();
    let (mut writer, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    for muted in 0..=8 {
        let mut next = settings;
        match muted {
            0..=2 => next.microphones[muted].mute = true,
            3 => next.virtual_mic.mute = true,
            4 => next.playback.mute = true,
            5..=7 => next.outputs[muted - 5].mute = true,
            _ => {}
        }
        writer.publish(next).unwrap();
        let (source, outputs) = render::<1>(
            &mut mixer,
            48_000,
            [Some(&[0.05]), Some(&[0.10]), Some(&[0.15])],
            [Some(&[0.1]), Some(&[-0.2])],
        );
        let expected_source = [0.25, 0.20, 0.15, 0.0, 0.30, 0.30, 0.30, 0.30, 0.30][muted];
        near(source[0], expected_source);
        let expected_monitor = [
            [0.25, 0.10, 0.40],
            [0.25, 0.0, 0.35],
            [0.20, 0.10, 0.15],
            [0.05, 0.10, 0.15],
            [0.35, 0.10, 0.45],
            [0.35, 0.10, 0.45],
            [0.35, 0.10, 0.45],
            [0.35, 0.10, 0.45],
            [0.35, 0.10, 0.45],
        ][muted];
        for (slot, [[left], [right]]) in outputs.into_iter().enumerate() {
            if muted == slot + 5 {
                assert_eq!([left, right], [0.0; 2]);
            } else {
                near(
                    left,
                    expected_monitor[slot] + if muted == 4 { 0.0 } else { 0.1 },
                );
                near(
                    right,
                    expected_monitor[slot] + if muted == 4 { 0.0 } else { -0.2 },
                );
            }
        }
    }
}

#[test]
fn all_mono_controls_and_output_gain() {
    let mut settings = Parameters::default();
    settings.microphones[0].sends = [true; SLOTS];
    settings.playback.gain = 0.5;
    let mut mailbox = ParameterMailbox::new(settings).unwrap();
    let (mut writer, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    for mono in 0..=SLOTS {
        let mut next = settings;
        if mono == SLOTS {
            next.playback.mono = true;
        } else {
            next.outputs[mono].mono = true;
            next.outputs[mono].gain = 2.0;
        }
        writer.publish(next).unwrap();
        let (_, outputs) = render::<1>(
            &mut mixer,
            44_100,
            [Some(&[0.05]), None, None],
            [Some(&[0.8]), Some(&[-0.2])],
        );
        for (slot, [[left], [right]]) in outputs.into_iter().enumerate() {
            let expected = if mono == SLOTS {
                [0.2, 0.2]
            } else if mono == slot {
                [0.4, 0.4]
            } else {
                [0.45, -0.05]
            };
            near(left, expected[0]);
            near(right, expected[1]);
        }
    }
}

#[test]
fn gates_use_peak_threshold_before_gain() {
    let mut settings = Parameters::default();
    settings.microphones[0].gate_threshold = 0.25;
    settings.microphones[0].gain = 2.0;
    settings.microphones[0].sends[0] = true;
    settings.virtual_mic.gate_threshold = 0.55;
    settings.virtual_mic.gain = 0.5;
    settings.virtual_mic.sends[1] = true;
    let mut mailbox = ParameterMailbox::new(settings).unwrap();
    let (_, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    let (source, outputs) = render::<256>(
        &mut mixer,
        48_000,
        [Some(&[0.24; 256]), None, None],
        [None; 2],
    );
    assert_eq!(source, [0.0; 256]);
    assert_eq!(outputs[0], [[0.0; 256]; 2]);

    let (source, outputs) = render::<256>(
        &mut mixer,
        48_000,
        [Some(&[-0.25; 256]), None, None],
        [None; 2],
    );
    assert_eq!(source, [0.0; 256]);
    near(outputs[0][0][255], -0.5);

    let (source, outputs) = render::<256>(
        &mut mixer,
        48_000,
        [Some(&[0.3; 256]), None, None],
        [None; 2],
    );
    near(source[255], 0.3);
    near(outputs[0][0][255], 0.6);
    assert_eq!(outputs[1], [source; 2]);
}

#[test]
fn gate_preserves_waveform_between_peaks_and_closes_smoothly() {
    for rate in [44_100, 48_000] {
        let waveform: [f32; 2048] = std::array::from_fn(|i| {
            0.6 * (std::f32::consts::TAU * 220.0 * i as f32 / rate as f32).sin()
        });
        let mut settings = Parameters::default();
        settings.microphones[0].gate_threshold = 0.4;
        let mut mailbox = ParameterMailbox::new(settings).unwrap();
        let (mut writer, reader) = mailbox.split();
        let mut mixer = Mixer::new(reader);
        let (source, _) =
            render::<2048>(&mut mixer, rate, [Some(&waveform), None, None], [None; 2]);
        assert_eq!(&source[256..], &waveform[256..]);

        let quiet = [0.05; 8192];
        let (source, _) = render::<8192>(&mut mixer, rate, [Some(&quiet), None, None], [None; 2]);
        assert_eq!(&source[..256], &quiet[..256]);
        assert!(
            source
                .windows(2)
                .all(|pair| { pair[0] >= pair[1] && pair[0] - pair[1] < 0.0001 })
        );
        assert_eq!(source[8191], 0.0);

        settings.microphones[0].gate_threshold = 0.0;
        writer.publish(settings).unwrap();
        let (source, _) = render::<1>(&mut mixer, rate, [Some(&quiet), None, None], [None; 2]);
        assert_eq!(source, [0.05]);
    }
}

#[test]
fn both_compressors_level_more_as_strength_increases_and_bypass_exactly() {
    let loud = [0.75; 4096];
    for rate in [44_100, 48_000] {
        for virtual_strip in [false, true] {
            let mut mailbox = ParameterMailbox::new(Parameters::default()).unwrap();
            let (mut writer, reader) = mailbox.split();
            let mut mixer = Mixer::new(reader);
            let mut last = loud[0];
            for compression in [50, 100, 0] {
                let mut settings = Parameters::default();
                if virtual_strip {
                    settings.virtual_mic.compression = compression;
                } else {
                    settings.microphones[0].compression = compression;
                }
                writer.publish(settings).unwrap();
                let (source, _) =
                    render::<4096>(&mut mixer, rate, [Some(&loud), None, None], [None; 2]);
                let end = source[4095];
                if compression == 0 {
                    assert_eq!(source, loud);
                } else {
                    assert!(end < last);
                    near(end, 0.75 - 0.5 * (f32::from(compression) * 0.00875));
                }
                last = end;
            }
        }
    }
}

#[test]
fn finite_bounded_delivery_and_missing_buffers() {
    let mic = Mic {
        gain: 2.0,
        sends: [true; SLOTS],
        ..Mic::default()
    };
    let output = Output {
        gain: 2.0,
        ..Output::default()
    };
    let settings = Parameters {
        microphones: [mic; SLOTS],
        virtual_mic: mic,
        playback: output,
        outputs: [output; SLOTS],
    };
    let mut mailbox = ParameterMailbox::new(settings).unwrap();
    let (_, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    let wave = [f32::MAX, -f32::MAX, f32::NAN, f32::INFINITY];
    let (source, outputs) = render::<4>(&mut mixer, 48_000, [Some(&wave); SLOTS], [Some(&wave); 2]);
    assert_eq!(source, [1.0, -1.0, 0.0, 0.0]);
    assert_eq!(outputs, [[source; 2]; SLOTS]);

    let mut source = [9.0; 3];
    let mut short = [9.0];
    let mut right = [9.0; 2];
    mixer
        .process(Block {
            frames: 2,
            rate: NonZeroU32::new(44_100).unwrap(),
            microphones: [Some(&[0.5]), None, None],
            playback: [None, Some(&[0.125; 2])],
            virtual_mic: Some(&mut source),
            outputs: [
                [Some(&mut short), Some(&mut right)],
                [None, None],
                [None, None],
            ],
        })
        .unwrap();
    assert_eq!(source, [0.0, 0.0, 9.0]);
    assert_eq!(short, [9.0]);
    assert_eq!(right, [0.5; 2]);
}

#[test]
fn negotiated_quantums_and_rejected_updates() {
    let initial = Parameters::default();
    let mut mailbox = ParameterMailbox::new(initial).unwrap();
    let (mut writer, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    let mut invalid = initial;
    invalid.playback.gain = f32::NAN;
    assert_eq!(writer.publish(invalid), Err(InvalidParameters));
    let samples = [0.125; MAX_FRAMES];
    let mut out = [9.0; MAX_FRAMES + 1];
    for (frames, rate) in [
        (0, 44_100),
        (1, 44_100),
        (256, 48_000),
        (2048, 44_100),
        (MAX_FRAMES, 48_000),
        (MAX_FRAMES + 1, 48_000),
    ] {
        out.fill(9.0);
        let result = mixer.process(Block {
            frames,
            rate: NonZeroU32::new(rate).unwrap(),
            microphones: [Some(&samples), None, None],
            playback: [None; 2],
            virtual_mic: Some(&mut out),
            outputs: [[None, None], [None, None], [None, None]],
        });
        if frames > MAX_FRAMES {
            assert_eq!(result, Err(BlockTooLarge));
            assert!(out.iter().all(|sample| *sample == 9.0));
        } else {
            result.unwrap();
            assert!(out[..frames].iter().all(|sample| *sample == 0.125));
            assert!(out[frames..].iter().all(|sample| *sample == 9.0));
        }
    }
}

#[test]
fn concurrent_parameter_changes_keep_each_block_coherent() {
    let mut mailbox = ParameterMailbox::new(Parameters::default()).unwrap();
    let (mut writer, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    let mut alternate = Parameters::default();
    alternate.microphones[0].gain = 2.0;
    alternate.virtual_mic.gain = 0.5;
    let signal = [0.125; 256];
    std::thread::scope(|scope| {
        let publisher = scope.spawn(move || {
            for _ in 0..20_000 {
                writer.publish(alternate).unwrap();
                writer.publish(Parameters::default()).unwrap();
            }
            alternate.virtual_mic.mute = true;
            writer.publish(alternate).unwrap();
        });
        for i in 0..4096 {
            let rate = if i % 2 == 0 { 44_100 } else { 48_000 };
            let (source, _) =
                render::<256>(&mut mixer, rate, [Some(&signal); SLOTS], [Some(&signal); 2]);
            assert!([0.375, 0.25, 0.0].contains(&source[0]));
            assert!(source.iter().all(|value| *value == source[0]));
        }
        publisher.join().unwrap();
        let (source, _) = render::<256>(
            &mut mixer,
            48_000,
            [Some(&signal); SLOTS],
            [Some(&signal); 2],
        );
        assert_eq!(source, [0.0; 256]);
    });
}
