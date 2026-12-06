#!/usr/bin/env python3
"""Generates crates/wavix-agent/fixtures/speech-synthetic.wav.

A formant synthesiser (a glottal pulse train with vibrato, through resonators at
vowel formants, with syllable envelopes and a little breath noise): a stand-in
for a voice that a voice activity detector should call speech, and that is
entirely ours, so no recording, no licence. Deterministic: the same bytes every run.

    python3 scripts/gen-speech-fixture.py [out.wav]

Layout (16 kHz, mono, 16-bit): 0.6 s silence, a 1.4 s phrase of five syllables,
0.5 s silence, a 0.9 s phrase of three syllables, 0.8 s silence.
"""
import math
import random
import struct
import sys
import wave

RATE = 16_000
random.seed(7)

# (F1, F2, F3) in Hz of five vowels.
VOWELS = {
    "a": (800, 1200, 2500),
    "e": (500, 1800, 2500),
    "i": (300, 2300, 3000),
    "o": (500, 900, 2400),
    "u": (320, 800, 2300),
}


class Resonator:
    def __init__(self, freq, bandwidth):
        r = math.exp(-math.pi * bandwidth / RATE)
        self.b = 2 * r * math.cos(2 * math.pi * freq / RATE)
        self.c = -r * r
        self.a = 1 - self.b - self.c
        self.y1 = self.y2 = 0.0

    def __call__(self, x):
        y = self.a * x + self.b * self.y1 + self.c * self.y2
        self.y2, self.y1 = self.y1, y
        return y


def syllable(vowel, seconds, f0_start, f0_end):
    n = int(seconds * RATE)
    f1, f2, f3 = VOWELS[vowel]
    chain = [Resonator(f1, 90), Resonator(f2, 110), Resonator(f3, 170)]
    out = []
    phase = 0.0
    for i in range(n):
        t = i / n
        f0 = f0_start + (f0_end - f0_start) * t + 4.0 * math.sin(2 * math.pi * 5.5 * i / RATE)
        phase += f0 / RATE
        if phase >= 1.0:
            phase -= 1.0
        # A rough glottal flow derivative: a sawtooth with a sharp fall.
        glottal = (1.0 - 2.0 * phase) * (1.0 if phase < 0.6 else 0.4)
        x = glottal + 0.04 * random.uniform(-1, 1)
        y = x
        for r in chain:
            y = r(y)
        env = math.sin(math.pi * min(1.0, t * 1.0)) ** 0.6
        env *= min(1.0, i / (0.015 * RATE))
        out.append(y * env)
    return out


def phrase(vowels, per_syllable, pitch):
    samples = []
    f0 = pitch
    for v in vowels:
        nxt = f0 * random.uniform(0.9, 1.12)
        samples += syllable(v, per_syllable, f0, nxt)
        samples += [0.0] * int(0.05 * RATE)
        f0 = nxt
    return samples


def silence(seconds):
    return [random.uniform(-1, 1) * 0.0005 for _ in range(int(seconds * RATE))]


signal = (
    silence(0.6)
    + phrase("aeiou", 0.25, 118)
    + silence(0.5)
    + phrase("oua", 0.27, 135)
    + silence(0.8)
)
peak = max(abs(s) for s in signal) or 1.0
scale = 0.6 / peak
pcm = struct.pack("<%dh" % len(signal), *[int(max(-1.0, min(1.0, s * scale)) * 32767) for s in signal])

out = sys.argv[1] if len(sys.argv) > 1 else "crates/wavix-agent/fixtures/speech-synthetic.wav"
with wave.open(out, "wb") as w:
    w.setnchannels(1)
    w.setsampwidth(2)
    w.setframerate(RATE)
    w.writeframes(pcm)
print(out, len(signal) / RATE, "s")
