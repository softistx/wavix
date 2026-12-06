#!/usr/bin/env python3
"""Generates the speech-to-text fixtures under crates/wavix-agent/fixtures/stt/.

Each clip is a short sentence synthesised by eSpeak NG (a formant synthesiser,
GPL-3.0; the audio it produces is not covered by that licence), resampled to
16 kHz mono 16-bit with 0.4 s of silence around it. The reference text sits
beside it as `<name>.txt`. No recording of a person is used, so there is no
third-party licence to carry. Needs `espeak-ng` on the PATH.

    python3 scripts/gen-stt-fixtures.py [out-dir]
"""
import math
import struct
import subprocess
import sys
import wave

CLIPS = {
    "en": ("en-us", "The weather is nice today, so we will walk to the market and buy some fresh bread."),
    "fr": ("fr-fr", "Il fait beau aujourd'hui, alors nous allons marcher jusqu'au marché pour acheter du pain frais."),
}
RATE = 16_000
SPEED_WPM = "150"


def read_wav(data):
    import io

    with wave.open(io.BytesIO(data)) as w:
        assert w.getnchannels() == 1 and w.getsampwidth() == 2
        raw = w.readframes(w.getnframes())
        return w.getframerate(), struct.unpack("<%dh" % (len(raw) // 2), raw)


def resample(samples, src, dst):
    """Windowed-sinc resampling (Hann, 16 zero crossings)."""
    ratio = src / dst
    cutoff = min(1.0, dst / src) * 0.95
    half = 16
    out = []
    for i in range(int(len(samples) / ratio)):
        centre = i * ratio
        lo = int(math.floor(centre)) - half
        acc = 0.0
        for j in range(lo, lo + 2 * half + 1):
            if 0 <= j < len(samples):
                x = (j - centre) * cutoff
                s = 1.0 if x == 0 else math.sin(math.pi * x) / (math.pi * x)
                win = 0.5 + 0.5 * math.cos(math.pi * (j - centre) / (half + 1))
                acc += samples[j] * s * win * cutoff
        out.append(acc)
    return out


def main():
    out_dir = sys.argv[1] if len(sys.argv) > 1 else "crates/wavix-agent/fixtures/stt"
    for name, (voice, text) in CLIPS.items():
        wav = subprocess.run(
            ["espeak-ng", "-v", voice, "-s", SPEED_WPM, "--stdout", text],
            check=True,
            capture_output=True,
        ).stdout
        rate, samples = read_wav(wav)
        pcm = resample(samples, rate, RATE)
        pad = [0.0] * int(0.4 * RATE)
        pcm = pad + pcm + pad
        peak = max(abs(s) for s in pcm) or 1.0
        data = struct.pack("<%dh" % len(pcm), *[int(max(-1.0, min(1.0, s / peak * 0.7)) * 32767) for s in pcm])
        with wave.open(f"{out_dir}/{name}.wav", "wb") as w:
            w.setnchannels(1)
            w.setsampwidth(2)
            w.setframerate(RATE)
            w.writeframes(data)
        with open(f"{out_dir}/{name}.txt", "w") as f:
            f.write(text + "\n")
        print(name, len(pcm) / RATE, "s")


main()
