//! Offline mixer for planar PipeWire-style audio buffers.

mod parameters;

use std::num::NonZeroU32;

pub use parameters::{
    InvalidParameters, Mic, Output, ParameterMailbox, ParameterReader, ParameterWriter, Parameters,
};

/// Number of physical microphone slots and of physical output slots.
pub use aquatunnel_protocol::SLOTS;
/// Maximum supported frame count per processing call.
pub const MAX_FRAMES: usize = 8192;

/// A negotiated processing cycle with optional planar channel buffers.
pub struct Block<'a> {
    /// Number of frames in this cycle.
    pub frames: usize,
    /// Negotiated graph sample rate in Hz.
    pub rate: NonZeroU32,
    /// Physical mono capture buffers by slot.
    pub microphones: [Option<&'a [f32]>; SLOTS],
    /// Virtual playback inputs in left, right order.
    pub playback: [Option<&'a [f32]>; 2],
    /// Virtual recording destination.
    pub virtual_mic: Option<&'a mut [f32]>,
    /// Physical destinations by slot, each in left, right order.
    pub outputs: [[Option<&'a mut [f32]>; 2]; SLOTS],
}

/// The requested block exceeded the supported frame count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockTooLarge;

/// Stateful DSP and routing for one audio processing thread.
pub struct Mixer<'a> {
    reader: ParameterReader<'a>,
    parameters: Parameters,
    microphones: [MicStrip; SLOTS],
    virtual_mic: MicStrip,
    rate: Option<NonZeroU32>,
    timing: Timing,
}

impl<'a> Mixer<'a> {
    /// Start with the settings present when the mailbox was split.
    pub fn new(reader: ParameterReader<'a>) -> Self {
        Self {
            parameters: reader.initial,
            reader,
            microphones: [MicStrip::default(); SLOTS],
            virtual_mic: MicStrip::default(),
            rate: None,
            timing: Timing::default(),
        }
    }

    /// Process one block in place without heap allocation or locks.
    ///
    /// An absent or short input contributes silence for the entire block.
    /// An absent or short destination is skipped. Only the first `frames`
    /// samples of each usable destination are written. Oversized blocks leave
    /// destinations and DSP state untouched.
    pub fn process(&mut self, block: Block<'_>) -> Result<(), BlockTooLarge> {
        if block.frames > MAX_FRAMES {
            return Err(BlockTooLarge);
        }
        if let Some(parameters) = self.reader.poll() {
            self.parameters = parameters;
        }
        if self.rate != Some(block.rate) {
            let rate = block.rate.get() as f32;
            self.timing = Timing {
                sample_seconds: rate.recip(),
                gate_attack: (0.002 * rate).max(1.0).recip(),
                gate_release: (0.080 * rate).max(1.0).recip(),
                compressor_attack: (0.005 * rate).max(1.0).recip(),
                compressor_release: (0.080 * rate).max(1.0).recip(),
            };
            self.rate = Some(block.rate);
        }

        let microphones = block
            .microphones
            .map(|channel| input(channel, block.frames));
        let playback = block.playback.map(|channel| input(channel, block.frames));
        let mut virtual_mic = destination(block.virtual_mic, block.frames);
        let mut outputs = block
            .outputs
            .map(|channels| channels.map(|channel| destination(channel, block.frames)));
        let parameters = self.parameters;

        for frame in 0..block.frames {
            let microphones: [f32; SLOTS] = std::array::from_fn(|slot| {
                self.microphones[slot].process(
                    parameters.microphones[slot],
                    sample(microphones[slot], frame),
                    self.timing,
                )
            });
            let full_mix = self.virtual_mic.process(
                parameters.virtual_mic,
                microphones.into_iter().sum(),
                self.timing,
            );
            write(&mut virtual_mic, frame, full_mix);

            let playback = output(
                parameters.playback,
                playback.map(|channel| sample(channel, frame)),
            );
            for (slot, channels) in outputs.iter_mut().enumerate() {
                let mut monitor = if parameters.virtual_mic.sends[slot] {
                    full_mix
                } else {
                    0.0
                };
                for (value, mic) in microphones.into_iter().zip(parameters.microphones) {
                    if mic.sends[slot] {
                        monitor += value;
                    }
                }
                let mixed = output(
                    parameters.outputs[slot],
                    playback.map(|value| value + monitor),
                );
                for (channel, value) in channels.iter_mut().zip(mixed) {
                    write(channel, frame, value);
                }
            }
        }
        Ok(())
    }
}

fn input(channel: Option<&[f32]>, frames: usize) -> Option<&[f32]> {
    channel.filter(|samples| samples.len() >= frames)
}

fn destination(channel: Option<&mut [f32]>, frames: usize) -> Option<&mut [f32]> {
    channel.filter(|samples| samples.len() >= frames)
}

fn sample(channel: Option<&[f32]>, frame: usize) -> f32 {
    let value = channel.map_or(0.0, |samples| samples[frame]);
    if value.is_finite() {
        value.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

fn write(channel: &mut Option<&mut [f32]>, frame: usize, value: f32) {
    if let Some(samples) = channel {
        samples[frame] = value.clamp(-1.0, 1.0);
    }
}

fn output(settings: Output, mut samples: [f32; 2]) -> [f32; 2] {
    if settings.mute {
        return [0.0; 2];
    }
    if settings.mono {
        samples = [(samples[0] + samples[1]) * 0.5; 2];
    }
    samples.map(|sample| sample * settings.gain)
}

#[derive(Clone, Copy, Default)]
struct Timing {
    sample_seconds: f32,
    gate_attack: f32,
    gate_release: f32,
    compressor_attack: f32,
    compressor_release: f32,
}

#[derive(Clone, Copy, Default)]
struct Gate {
    gain: f32,
    hold_seconds: f32,
}

impl Gate {
    fn process(&mut self, sample: f32, threshold: f32, timing: Timing) -> f32 {
        if threshold == 0.0 {
            *self = Self::default();
            return sample;
        }
        // Keep the entire waveform between peaks. In particular, zero
        // crossings should not close the gate on sustained speech.
        if sample.abs() >= threshold {
            self.hold_seconds = 0.040;
        }
        if self.hold_seconds > 0.0 {
            self.hold_seconds = (self.hold_seconds - timing.sample_seconds).max(0.0);
            self.gain = (self.gain + timing.gate_attack).min(1.0);
        } else {
            self.gain = (self.gain - timing.gate_release).max(0.0);
        }
        sample * self.gain
    }
}

#[derive(Clone, Copy, Default)]
struct MicStrip {
    gate: Gate,
    attenuation: f32,
}

impl MicStrip {
    fn process(&mut self, settings: Mic, sample: f32, timing: Timing) -> f32 {
        let mut sample = self.gate.process(sample, settings.gate_threshold, timing);
        if settings.compression == 0 {
            self.attenuation = 0.0;
        } else {
            const THRESHOLD: f32 = 0.25;
            let peak = sample.abs().max(THRESHOLD);
            // Above threshold the static linear-amplitude slope goes from
            // unity at bypass to 1/8 at maximum strength.
            let target = (1.0 - THRESHOLD / peak) * (f32::from(settings.compression) * 0.00875);
            let coefficient = if target > self.attenuation {
                timing.compressor_attack
            } else {
                timing.compressor_release
            };
            self.attenuation += (target - self.attenuation) * coefficient;
            sample *= 1.0 - self.attenuation;
        }
        if settings.mute {
            0.0
        } else {
            sample * settings.gain
        }
    }
}
