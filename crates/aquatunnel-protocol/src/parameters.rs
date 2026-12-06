use serde::{Deserialize, Serialize};

use super::SLOTS;

/// Settings shared by the physical and virtual microphone strips.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mic {
    /// Linear amplitude gain, from 0 to 2.
    pub gain: f32,
    /// Linear peak threshold, from 0 (gate disabled) to 1.
    pub gate_threshold: f32,
    /// Compressor strength as a percentage, from 0 to 100.
    pub compression: u8,
    /// Silence this strip and every send from it.
    pub mute: bool,
    /// Enable sends to the corresponding physical outputs.
    pub sends: [bool; SLOTS],
}

impl Default for Mic {
    fn default() -> Self {
        Self {
            gain: 1.0,
            gate_threshold: 0.0,
            compression: 0,
            mute: false,
            sends: [false; SLOTS],
        }
    }
}

/// Settings shared by the virtual playback strip and physical outputs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    /// Linear amplitude gain, from 0 to 2.
    pub gain: f32,
    /// Silence this strip.
    pub mute: bool,
    /// Average the stereo channels and deliver the result on both channels.
    pub mono: bool,
}

impl Default for Output {
    fn default() -> Self {
        Self {
            gain: 1.0,
            mute: false,
            mono: false,
        }
    }
}

/// Complete mixer settings applied together at a block boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameters {
    /// Settings for each physical microphone.
    pub microphones: [Mic; SLOTS],
    /// Settings for the summed virtual microphone.
    pub virtual_mic: Mic,
    /// Settings applied to playback before fan-out.
    pub playback: Output,
    /// Settings applied after mixing each physical output.
    pub outputs: [Output; SLOTS],
}

impl Parameters {
    /// Check the supported gain, gate, and compression ranges.
    pub fn valid(self) -> bool {
        let valid_gain = |gain| (0.0..=2.0).contains(&gain);
        self.microphones
            .into_iter()
            .chain([self.virtual_mic])
            .all(|mic| {
                valid_gain(mic.gain)
                    && (0.0..=1.0).contains(&mic.gate_threshold)
                    && mic.compression <= 100
            })
            && self
                .outputs
                .into_iter()
                .chain([self.playback])
                .all(|out| valid_gain(out.gain))
    }
}
