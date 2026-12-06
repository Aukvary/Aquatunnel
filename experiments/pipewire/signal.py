"""Generate test tones and check captures from the isolated graph."""

import argparse
import json
import math
import struct
import wave
from pathlib import Path


def generate(directory, rate, seconds=8):
    for name, frequencies in (("mic", (500,)), ("playback", (700, 900))):
        with wave.open(str(directory / f"{name}.wav"), "wb") as audio:
            audio.setparams((len(frequencies), 2, rate, 0, "NONE", ""))
            samples = bytearray()
            for frame in range(rate * seconds):
                for frequency in frequencies:
                    value = round(5000 * math.sin(math.tau * frequency * frame / rate))
                    samples.extend(struct.pack("<h", value))
            audio.writeframes(samples)


def amplitude(samples, frequency, rate):
    phase_step = math.tau * frequency / rate
    real = sum(sample * math.cos(i * phase_step) for i, sample in enumerate(samples))
    imag = sum(sample * math.sin(i * phase_step) for i, sample in enumerate(samples))
    return 2 * math.hypot(real, imag) / len(samples)


def check_capture(directory, name, channels, rate):
    data = (directory / f"{name}.raw").read_bytes()
    frame_bytes = 2 * len(channels)
    frames = list(struct.iter_unpack("<" + "h" * len(channels),
                                    data[:len(data) // frame_bytes * frame_bytes]))
    window = rate // 10
    for start in range(0, len(frames) - window + 1, window):
        block = frames[start:start + window]
        measured = [
            {tone: amplitude(samples, tone, rate) for tone in (500, 700, 900)}
            for samples in zip(*block)
        ]
        if all(
            3500 <= level <= 6500 if tone in expected else level < 500
            for expected, channel in zip(channels, measured)
            for tone, level in channel.items()
        ):
            print(f"{name}: {measured}")
            return
    raise SystemExit(f"{name}: expected tones and channel separation not detected")


def node_serials(directory, snapshot):
    return {
        props["node.name"]: props["object.serial"]
        for obj in json.loads((directory / f"{snapshot}.json").read_text())
        if obj["type"] == "PipeWire:Interface:Node"
        for props in [obj["info"]["props"]]
    }


def verify(directory, rate):
    initial, detached, restored = (
        node_serials(directory, snapshot)
        for snapshot in ("initial", "detached", "restored")
    )
    for name in ("aq-source", "aq-sink", "aq-probe"):
        if not initial[name] == detached[name] == restored[name]:
            raise SystemExit(f"{name}: node serial changed")
    if "aq-out-b" in detached or initial["aq-out-b"] == restored["aq-out-b"]:
        raise SystemExit("output B was not removed and replaced")
    print("Virtual endpoint and DSP node serials survived output replacement")
    check_capture(directory, "source", ((500,),), rate)
    for name in ("out-a", "out-b", "restored"):
        check_capture(directory, name, ((500, 700), (500, 900)), rate)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("generate", "verify"))
    parser.add_argument("directory", type=Path)
    parser.add_argument("rate", type=int)
    parser.add_argument("--seconds", type=int, default=8)
    args = parser.parse_args()
    if args.operation == "generate":
        generate(args.directory, args.rate, args.seconds)
    else:
        verify(args.directory, args.rate)
