use serde::{Deserialize, Serialize};

use crate::{CommandError, Mic, Output, Parameters};

/// The target of a change to an individual mixer strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "strip", rename_all = "snake_case", deny_unknown_fields)]
pub enum Strip {
    Microphone { slot: usize },
    VirtualMic,
    Playback,
    Output { slot: usize },
}

/// The control on a strip to update.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "field", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Gain { value: f32 },
    Mute { value: bool },
    Gate { threshold: f32 },
    Compression { percent: u8 },
    Send { output: usize, enabled: bool },
    Mono { value: bool },
}

impl Edit {
    /// Apply a single control change while preserving all other settings.
    pub fn apply(self, target: Strip, parameters: &mut Parameters) -> Result<(), CommandError> {
        enum Controls<'a> {
            Mic(&'a mut Mic),
            Output(&'a mut Output),
        }

        let mut next = *parameters;
        let controls = match target {
            Strip::Microphone { slot } => Controls::Mic(
                next.microphones
                    .get_mut(slot)
                    .ok_or(CommandError::InvalidSlot)?,
            ),
            Strip::VirtualMic => Controls::Mic(&mut next.virtual_mic),
            Strip::Playback => Controls::Output(&mut next.playback),
            Strip::Output { slot } => Controls::Output(
                next.outputs
                    .get_mut(slot)
                    .ok_or(CommandError::InvalidSlot)?,
            ),
        };
        match (controls, self) {
            (Controls::Mic(mic), Self::Gain { value }) => mic.gain = value,
            (Controls::Output(output), Self::Gain { value }) => output.gain = value,
            (Controls::Mic(mic), Self::Mute { value }) => mic.mute = value,
            (Controls::Output(output), Self::Mute { value }) => output.mute = value,
            (Controls::Mic(mic), Self::Gate { threshold }) => mic.gate_threshold = threshold,
            (Controls::Mic(mic), Self::Compression { percent }) => mic.compression = percent,
            (Controls::Mic(mic), Self::Send { output, enabled }) => {
                *mic.sends.get_mut(output).ok_or(CommandError::InvalidSlot)? = enabled;
            }
            (Controls::Output(output), Self::Mono { value }) => output.mono = value,
            _ => return Err(CommandError::InvalidParameters),
        }
        if !next.valid() {
            return Err(CommandError::InvalidParameters);
        }
        *parameters = next;
        Ok(())
    }
}
