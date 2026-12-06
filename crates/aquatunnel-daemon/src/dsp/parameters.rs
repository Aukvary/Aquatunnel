use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst};

use aquatunnel_protocol::SLOTS;
pub use aquatunnel_protocol::{Mic, Output, Parameters};

const WORDS: usize = (SLOTS + 1) * (3 + 2);

fn encode(parameters: Parameters) -> [u32; WORDS] {
    let mut words = [0; WORDS];
    let (mics, outputs) = words.split_at_mut((SLOTS + 1) * 3);
    for (mic, fields) in parameters
        .microphones
        .into_iter()
        .chain([parameters.virtual_mic])
        .zip(mics.as_chunks_mut::<3>().0)
    {
        fields[0] = mic.gain.to_bits();
        fields[1] = mic.gate_threshold.to_bits();
        fields[2] = u32::from(mic.compression) | (u32::from(mic.mute) << 8);
        for (slot, enabled) in mic.sends.into_iter().enumerate() {
            fields[2] |= u32::from(enabled) << (9 + slot);
        }
    }
    for (output, fields) in parameters
        .outputs
        .into_iter()
        .chain([parameters.playback])
        .zip(outputs.as_chunks_mut::<2>().0)
    {
        fields[0] = output.gain.to_bits();
        fields[1] = u32::from(output.mute) | (u32::from(output.mono) << 1);
    }
    words
}

fn decode(words: [u32; WORDS]) -> Parameters {
    let mut parameters = Parameters::default();
    let (mics, outputs) = words.split_at((SLOTS + 1) * 3);
    for (mic, fields) in parameters
        .microphones
        .iter_mut()
        .chain([&mut parameters.virtual_mic])
        .zip(mics.as_chunks::<3>().0)
    {
        *mic = Mic {
            gain: f32::from_bits(fields[0]),
            gate_threshold: f32::from_bits(fields[1]),
            compression: fields[2] as u8,
            mute: fields[2] & (1 << 8) != 0,
            sends: std::array::from_fn(|slot| fields[2] & (1 << (9 + slot)) != 0),
        };
    }
    for (output, fields) in parameters
        .outputs
        .iter_mut()
        .chain([&mut parameters.playback])
        .zip(outputs.as_chunks::<2>().0)
    {
        *output = Output {
            gain: f32::from_bits(fields[0]),
            mute: fields[1] & 1 != 0,
            mono: fields[1] & 2 != 0,
        };
    }
    parameters
}

/// Rejected parameters. The previously published snapshot stays active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidParameters;

/// Preallocated storage for single-writer snapshots.
pub struct ParameterMailbox {
    sequence: AtomicU64,
    words: [AtomicU32; WORDS],
}

/// The unique control-plane handle used to publish snapshots.
pub struct ParameterWriter<'a>(&'a ParameterMailbox);

/// The audio-side handle used to read snapshots.
pub struct ParameterReader<'a> {
    mailbox: &'a ParameterMailbox,
    sequence: Option<u64>,
    pub(super) initial: Parameters,
}

impl ParameterMailbox {
    /// Create a mailbox after validating the initial settings.
    pub fn new(initial: Parameters) -> Result<Self, InvalidParameters> {
        if !initial.valid() {
            return Err(InvalidParameters);
        }
        Ok(Self {
            sequence: AtomicU64::new(0),
            words: encode(initial).map(AtomicU32::new),
        })
    }

    /// Borrow the mailbox for one control-plane writer and one audio reader.
    pub fn split(&mut self) -> (ParameterWriter<'_>, ParameterReader<'_>) {
        let initial = decode(std::array::from_fn(|i| *self.words[i].get_mut()));
        (
            ParameterWriter(self),
            ParameterReader {
                mailbox: self,
                sequence: None,
                initial,
            },
        )
    }
}

impl ParameterWriter<'_> {
    /// Validate settings and publish them as one snapshot.
    pub fn publish(&mut self, parameters: Parameters) -> Result<(), InvalidParameters> {
        if !parameters.valid() {
            return Err(InvalidParameters);
        }
        let words = encode(parameters);
        self.0.sequence.fetch_add(1, SeqCst);
        for (target, value) in self.0.words.iter().zip(words) {
            target.store(value, SeqCst);
        }
        self.0.sequence.fetch_add(1, SeqCst);
        Ok(())
    }
}

impl ParameterReader<'_> {
    pub(super) fn poll(&mut self) -> Option<Parameters> {
        // With a single writer and sequential consistency, equal even counters
        // bracket a complete snapshot. A concurrent write defers it one block.
        let before = self.mailbox.sequence.load(SeqCst);
        if before & 1 != 0 || self.sequence == Some(before) {
            return None;
        }
        let words = std::array::from_fn(|i| self.mailbox.words[i].load(SeqCst));
        if self.mailbox.sequence.load(SeqCst) != before {
            return None;
        }
        self.sequence = Some(before);
        Some(decode(words))
    }
}
