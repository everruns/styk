"""Compose the intro's soundtrack from scratch: a warm pad, a soft pulse, and
cues timed to the scenes in src/Intro.tsx. Pure synthesis with numpy, so the
audio is original and needs no samples or licences.

    python3 scripts/compose.py   # writes public/soundtrack.wav
"""
import os
import wave

import numpy as np

SR = 44100
FPS = 30
FRAMES = 495
N = int(SR * FRAMES / FPS)
t = np.arange(N) / SR
out = np.zeros((N, 2))
rng = np.random.default_rng(7)


def at(frame):
    return int(SR * frame / FPS)


def note(f):
    return 440.0 * 2 ** ((f - 69) / 12)


def lowpass(x, cutoff):
    spec = np.fft.rfft(x)
    freqs = np.fft.rfftfreq(len(x), 1 / SR)
    spec *= 1 / (1 + (freqs / cutoff) ** 4)
    return np.fft.irfft(spec, len(x))


def add(sig, start, gain=1.0, pan=0.0):
    end = min(N, start + len(sig))
    sig = sig[: end - start] * gain
    out[start:end, 0] += sig * (1 - pan) / 2 * 2 ** 0.5
    out[start:end, 1] += sig * (1 + pan) / 2 * 2 ** 0.5


def env(n, attack, release):
    e = np.ones(n)
    a, r = int(attack * SR), int(release * SR)
    e[:a] = np.linspace(0, 1, a)
    e[-r:] *= np.linspace(1, 0, r)
    return e


# Pad: A minor, F, C, G; detuned saws, filtered soft, one chord per scene.
chords = [[57, 60, 64, 69], [53, 57, 60, 65], [48, 55, 60, 64], [55, 59, 62, 67]]
bounds = [0, 95, 235, 375, FRAMES]
for chord, a, b in zip(chords, bounds, bounds[1:]):
    n = at(b) - at(a) + int(0.6 * SR)
    tt = np.arange(n) / SR
    pad = np.zeros(n)
    for m in chord:
        for detune in (-0.12, 0.0, 0.12):
            f = note(m + detune)
            pad += 2 * ((tt * f) % 1) - 1
    pad = lowpass(pad, 900) / (len(chord) * 3)
    pad *= env(n, 0.5, 0.8)
    add(pad, at(a), 0.32, -0.2)
    sub = np.sin(2 * np.pi * note(chord[0] - 12) * tt) * env(n, 0.4, 0.8)
    add(sub, at(a), 0.10)

# Pulse: a soft kick on every beat at 100 bpm from the second scene on.
beat = 60 / 100
kn = int(0.35 * SR)
kt = np.arange(kn) / SR
kick = np.sin(2 * np.pi * (50 + 90 * np.exp(-kt * 30)) * kt) * np.exp(-kt * 9)
k = 95 / FPS
while k < FRAMES / FPS - 0.6:
    add(kick, int(k * SR), 0.32)
    hat = lowpass(rng.standard_normal(int(0.05 * SR)), 9000) * np.exp(-np.arange(int(0.05 * SR)) / SR * 80)
    add(hat - lowpass(hat, 4000), int((k + beat / 2) * SR), 0.06, 0.3)
    k += beat


def blip(pitch, length=0.18):
    n = int(length * SR)
    tt = np.arange(n) / SR
    f = note(pitch)
    return (np.sin(2 * np.pi * f * tt) + 0.3 * np.sin(4 * np.pi * f * tt)) * np.exp(-tt * 22)


def whoosh(length=0.7, rise=True):
    n = int(length * SR)
    noise = rng.standard_normal(n)
    shape = np.sin(np.linspace(0, np.pi, n)) ** 2
    lo, hi = lowpass(noise, 600), lowpass(noise, 3500)
    mix = np.linspace(0, 1, n) if rise else np.linspace(1, 0, n)
    return (lo * (1 - mix) + hi * mix) * shape


# The mark draws itself: three rising blips and a chime for the teal dot.
for i, p in enumerate((76, 79, 83)):
    add(blip(p), at(6 + i * 5), 0.25, -0.3 + i * 0.3)
add(blip(88, 0.9), at(24), 0.22)
# Scene changes.
for f in (90, 230, 370):
    add(whoosh(), at(f), 0.20)
# Each post lands with a blip, in the chord of its scene.
for i, p in enumerate((72, 76, 77, 81)):
    add(blip(p), at(95 + 14 + i * 20 + 4), 0.3, (-1) ** i * 0.25)
# Watch rises in, then the thread drawer slides over.
add(whoosh(0.5, rise=False), at(235 + 55), 0.18, 0.4)
# Typing the MCP command.
cmd = "claude mcp add --transport http styk https://styk.everruns.com/mcp"
for c in range(len(cmd)):
    frame = 375 + 18 + c * 52 / len(cmd)
    n = int(0.02 * SR)
    click = lowpass(rng.standard_normal(n), 6000) * np.exp(-np.arange(n) / SR * 300)
    add(click, at(frame), 0.10, rng.uniform(-0.3, 0.3))
# Sign-off chime under the ecosystem line.
for i, p in enumerate((69, 76, 81, 84)):
    add(blip(p, 1.6), at(375 + 84 + i * 3), 0.16, -0.3 + i * 0.2)

out *= env(N, 0.05, 1.2)[:, None]
out /= np.max(np.abs(out)) / 0.89
pcm = (out * 32767).astype("<i2")
path = os.path.join(os.path.dirname(__file__), "..", "public", "soundtrack.wav")
with wave.open(path, "wb") as w:
    w.setnchannels(2)
    w.setsampwidth(2)
    w.setframerate(SR)
    w.writeframes(pcm.tobytes())
print("wrote", os.path.normpath(path), f"{N / SR:.1f}s")
