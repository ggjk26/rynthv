#!/usr/bin/env python3
"""Compare two dry vocal WAV exports of the same score (NumPy + SciPy).

Use: python scripts/compare_vocal_timbre.py reference.wav candidate.wav
The report is diagnostic only; no automatic EQ or model-weight changes.
A global envelope alignment cannot correct phoneme-level timing differences.
"""
import argparse
import json
import math
from pathlib import Path

import numpy as np
from scipy import signal
from scipy.io import wavfile

RATE = 24000
HOP = 240
WINDOW = 960
FFT = 2048
EPS = 1e-12
BANDS = [(100, 250), (250, 500), (500, 1000), (1000, 2000),
         (2000, 4000), (4000, 8000), (8000, 10000)]


def read_audio(path):
    rate, x = wavfile.read(path)
    if np.issubdtype(x.dtype, np.unsignedinteger):
        half = (np.iinfo(x.dtype).max + 1) / 2
        x = (x.astype(np.float64) - half) / half
    elif np.issubdtype(x.dtype, np.signedinteger):
        x = x.astype(np.float64) / (abs(int(np.iinfo(x.dtype).min)))
    else:
        x = x.astype(np.float64)
    if x.ndim == 2:
        x = x.mean(axis=1)
    if x.ndim != 1 or not np.isfinite(x).all() or rate <= 0:
        raise ValueError(f"Invalid WAV data: {path}")
    g = math.gcd(rate, RATE)
    if rate != RATE:
        x = signal.resample_poly(x, RATE // g, rate // g)
    return x


def envelope(x):
    frames = len(x) // HOP
    if frames < 5:
        raise ValueError("Audio is too short")
    return np.sqrt(np.mean(x[:frames * HOP].reshape(-1, HOP) ** 2, axis=1))


def align(reference, candidate, max_lag_ms):
    a, b = envelope(reference), envelope(candidate)
    a, b = a - a.mean(), b - b.mean()
    if np.linalg.norm(a) < EPS or np.linalg.norm(b) < EPS:
        raise ValueError("Cannot align silent or constant-energy audio")
    corr = signal.correlate(b, a, method="fft")
    lags = signal.correlation_lags(len(b), len(a))
    max_frames = int(max_lag_ms / 10)
    valid = np.abs(lags) <= max_frames
    # Prefer zero lag when the two envelopes tie.
    scores = corr[valid]
    offsets = lags[valid]
    best = np.flatnonzero(scores >= scores.max() - EPS)
    index = best[np.argmin(np.abs(offsets[best]))]
    lag = int(offsets[index])
    offset = lag * HOP
    a0, b0 = max(0, -offset), max(0, offset)
    length = min(len(reference) - a0, len(candidate) - b0)
    if length < WINDOW:
        raise ValueError("Too little overlapping audio after alignment")
    return (reference[a0:a0 + length], candidate[b0:b0 + length],
            lag * 10, float(scores[index] / (np.linalg.norm(a) * np.linalg.norm(b))))


def spectra(x):
    frames = np.lib.stride_tricks.sliding_window_view(x, WINDOW)[::HOP]
    freq = np.fft.rfftfreq(FFT, 1 / RATE)
    # Bounded chunks avoid allocating a whole-song complex STFT at once.
    rms, bands, high, centroid, flatness = [], [], [], [], []
    for start in range(0, len(frames), 512):
        rows = frames[start:start + 512]
        rms.extend(np.sqrt(np.mean(rows ** 2, axis=1)))
        power = np.abs(np.fft.rfft(rows * np.hanning(WINDOW), n=FFT)) ** 2
        total = power[:, (freq >= 80) & (freq <= 10000)].sum(axis=1)
        bands.extend(np.stack([power[:, (freq >= lo) & (freq < hi)].sum(axis=1)
                              for lo, hi in BANDS], axis=1) /
                     np.maximum(total[:, None], EPS))
        high.append(power[:, (freq >= 4000) & (freq <= 10000)].sum(axis=1)
                    / np.maximum(total, EPS))
        p = power[:, (freq >= 80) & (freq <= 10000)]
        f = freq[(freq >= 80) & (freq <= 10000)]
        centroid.append((p * f).sum(axis=1) / np.maximum(total, EPS))
        flatness.append(np.exp(np.log(np.maximum(p, EPS)).mean(axis=1))
                        / np.maximum(p.mean(axis=1), EPS))
    return (np.asarray(rms), np.asarray(bands), np.concatenate(high),
            np.concatenate(centroid), np.concatenate(flatness))


def db(x):
    return 20 * np.log10(np.maximum(x, EPS))


def compare(reference, candidate, max_lag_ms=1000):
    a, b, lag, confidence = align(reference, candidate, max_lag_ms)
    ar, ab, ah, ac, af = spectra(a)
    br, bb, bh, bc, bf = spectra(b)
    # Compare only shared active frames, independently of track gain.
    a_active = ar > max(ar.max() * 0.025, EPS)
    b_active = br > max(br.max() * 0.025, EPS)
    shared = a_active & b_active
    if shared.sum() < 5:
        raise ValueError("Too few shared active frames; check score alignment")
    band_delta = 10 * np.log10(np.maximum(bb[shared], EPS) /
                               np.maximum(ab[shared], EPS))
    loudness = db(br[shared]) - db(ar[shared])
    loudness -= np.median(loudness)
    med = lambda x: float(np.median(x[shared]))
    return {
        "analysis_sample_rate": RATE,
        "candidate_delay_ms": lag,
        "envelope_alignment_correlation": confidence,
        "shared_active_frames": int(shared.sum()),
        "reference_only_active_frames": int((a_active & ~b_active).sum()),
        "candidate_only_active_frames": int((b_active & ~a_active).sum()),
        "candidate_minus_reference_band_db": {
            f"{lo}-{hi}_Hz": float(np.median(band_delta[:, i]))
            for i, (lo, hi) in enumerate(BANDS)
        },
        "median_absolute_band_error_db": float(np.median(np.abs(band_delta))),
        "gain_independent_envelope_error_db": float(np.median(np.abs(loudness))),
        "high_band_fraction_4_to_10_khz": {
            "reference": med(ah), "candidate": med(bh)},
        "spectral_centroid_hz": {"reference": med(ac), "candidate": med(bc)},
        "spectral_flatness": {"reference": med(af), "candidate": med(bf)},
        "warning": ("Global alignment only: differences can include F0, phonemes, "
                    "timing or performance; not a perceptual quality score.")
    }


def self_test():
    t = np.arange(RATE * 2) / RATE
    env = np.sin(np.pi * t / 2) ** 2
    x = env * (np.sin(2 * np.pi * 220 * t) + 0.2 * np.sin(2 * np.pi * 4400 * t))
    y = np.concatenate([np.zeros(HOP * 5), x * 0.5, np.zeros(HOP * 2)])
    r = compare(x, y)
    assert r["candidate_delay_ms"] == 50, r
    assert r["median_absolute_band_error_db"] < 0.01, r
    z = env * (np.sin(2 * np.pi * 220 * t) + 0.6 * np.sin(2 * np.pi * 4400 * t))
    r = compare(x, z)
    assert r["high_band_fraction_4_to_10_khz"]["candidate"] > r["high_band_fraction_4_to_10_khz"]["reference"], r
    print("Synthetic alignment, gain invariance and high-band checks passed.")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("reference", type=Path, nargs="?")
    p.add_argument("candidate", type=Path, nargs="?")
    p.add_argument("--max-lag-ms", type=int, default=1000)
    p.add_argument("--self-test", action="store_true")
    args = p.parse_args()
    if args.self_test:
        self_test()
        return
    if args.reference is None or args.candidate is None or args.max_lag_ms < 0:
        p.error("Provide two WAV files and a nonnegative maximum lag")
    print(json.dumps(compare(read_audio(args.reference), read_audio(args.candidate),
                             args.max_lag_ms), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
