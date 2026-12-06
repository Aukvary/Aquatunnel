use std::{io::Write, num::NonZeroU32};

use aquatunnel_daemon::dsp::{
    Block, BlockTooLarge, MAX_FRAMES, Mic, Mixer, ParameterMailbox, Parameters, SLOTS,
};

fn main() {
    let mic = Mic {
        compression: 100,
        gate_threshold: 0.25,
        sends: [true; SLOTS],
        ..Mic::default()
    };
    let mut parameters = Parameters {
        microphones: [mic; SLOTS],
        virtual_mic: mic,
        ..Parameters::default()
    };
    let mut mailbox = ParameterMailbox::new(parameters).unwrap();
    let (mut writer, reader) = mailbox.split();
    let mut mixer = Mixer::new(reader);
    let wave = std::array::from_fn::<_, MAX_FRAMES, _>(|i| if i & 1 == 0 { 0.75 } else { -0.5 });
    let mut source = [0.0; MAX_FRAMES];
    let mut outputs = [[[0.0; MAX_FRAMES]; 2]; SLOTS];
    let mut stderr = std::io::stderr().lock();
    let audit = std::env::var_os("AQUATUNNEL_ALLOC_AUDIT").is_some();
    if audit {
        stderr
            .write_all(b"aquatunnel: begin callback audit\n")
            .unwrap();
    }
    for i in 0..128 {
        let frames = [0, 1, 256, 2048, MAX_FRAMES, MAX_FRAMES + 1][i % 6];
        let rate = [44_100, 48_000][(i / 6) % 2];
        parameters.microphones[1].compression = [0, 50, 100][(i / 12) % 3];
        parameters.outputs[0].mono = i & 1 == 0;
        parameters.virtual_mic.mute = i % 4 == 0;
        writer.publish(parameters).unwrap();
        let mut microphones = [Some(wave.as_slice()); SLOTS];
        if i % 4 == 1 {
            microphones[1] = None;
        }
        let result = mixer.process(Block {
            frames,
            rate: NonZeroU32::new(rate).unwrap(),
            microphones,
            playback: [Some(&wave), Some(&wave)],
            virtual_mic: Some(&mut source),
            outputs: outputs
                .each_mut()
                .map(|channels| channels.each_mut().map(|c| Some(c.as_mut_slice()))),
        });
        if frames > MAX_FRAMES {
            assert_eq!(result, Err(BlockTooLarge));
        } else {
            result.unwrap();
        }
        std::hint::black_box((&source, &outputs));
    }
    if audit {
        stderr
            .write_all(b"aquatunnel: end callback audit\n")
            .unwrap();
    }
}
