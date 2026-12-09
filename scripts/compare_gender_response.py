#!/usr/bin/env python3
"""Compare *changes* caused by Gender in two engines, relative to their own neutral WAVs.

Use dry, matching voice/version, score, phonemes, pitch, vocal modes and
export settings. Change only Gender. Example:
  python scripts/compare_gender_response.py --reference-zero sv_0.wav --candidate-zero rv_0.wav --pair -1 sv_m1.wav rv_m1.wav --pair 0.5 sv_p05.wav rv_p05.wav

Requires NumPy + SciPy. This diagnostic does not automatically modify weights
or infer the proprietary engine's implementation.
"""
import argparse
import json
from pathlib import Path

import numpy as np
from compare_vocal_timbre import RATE, HOP, WINDOW, BANDS, EPS, align, spectra, read_audio, db


def compare_level(ref_zero, cand_zero, ref_changed, cand_changed, max_lag_ms=1000):
    # Use the reference neutral export as the common time axis. Estimate
    # each offset separately but compare the very same active score frames.
    offsets = [0]
    correlations = [1.0]
    for audio in (cand_zero, ref_changed, cand_changed):
        _, _, delay, confidence = align(ref_zero, audio, max_lag_ms)
        offsets.append(round(delay * RATE / 1000))
        correlations.append(confidence)
    arrays = (ref_zero, cand_zero, ref_changed, cand_changed)
    begin = max(0, *(-offset for offset in offsets))
    end = min(len(audio) - offset for audio, offset in zip(arrays, offsets))
    if end - begin < WINDOW + 4 * HOP:
        raise ValueError("Insufficient common audio after alignment")
    features = [spectra(audio[begin+offset:end+offset]) for audio, offset in zip(arrays, offsets)]
    active = np.logical_and.reduce([r > max(r.max() * 0.025, EPS) for r, *_ in features])
    if active.sum() < 5:
        raise ValueError("Too few shared active frames")
    rz, cz, rg, cg = features
    def band_change(base, shifted):
        return 10 * np.log10(np.maximum(shifted[1][active], EPS) /
                             np.maximum(base[1][active], EPS))
    rb = band_change(rz, rg)
    cb = band_change(cz, cg)
    delta = cb - rb
    def change(index, base, shifted):
        return shifted[index][active] - base[index][active]
    def summary(a, b):
        return {"reference_change": float(np.median(a)),
                "candidate_change": float(np.median(b)),
                "median_absolute_response_error": float(np.median(np.abs(b-a)))}
    loudness_ref = db(rg[0][active]) - db(rz[0][active])
    loudness_cand = db(cg[0][active]) - db(cz[0][active])
    # Ignore bands with negligible energy in both engines and both settings.
    # Otherwise tiny FFT floors dominate the dB error of a near-silent band.
    supported = np.maximum.reduce([v[1][active] for v in features]) >= 1e-5
    bands = {}
    for i,(lo,hi) in enumerate(BANDS):
        valid = supported[:,i]
        bands[f"{lo}-{hi}_Hz"] = {
            "supported_frames": int(valid.sum()),
            **(summary(rb[valid,i],cb[valid,i]) if valid.any() else {
                "reference_change": None, "candidate_change": None,
                "median_absolute_response_error": None})
        }
    return {
        "common_active_frames": int(active.sum()),
        "delay_ms_relative_to_reference_zero": [o*1000/RATE for o in offsets],
        "envelope_alignment_correlation": correlations,
        "band_response_db": bands,
        "median_absolute_band_response_error_db": float(np.median(np.abs(delta[supported]))) if supported.any() else None,
        "centroid_response_hz": summary(change(3,rz,rg),change(3,cz,cg)),
        "high_band_fraction_response": summary(change(2,rz,rg),change(2,cz,cg)),
        "flatness_response": summary(change(4,rz,rg),change(4,cz,cg)),
        "rms_response_db": summary(loudness_ref,loudness_cand),
        "warning": "Band/centroid changes include harmonic, phoneme and timing differences; they are not measured formant locations. Verify low alignment correlations before interpreting."
    }


def self_test():
    t=np.arange(RATE*2)/RATE
    env=np.sin(np.pi*t/2)**2
    x=env*(np.sin(2*np.pi*220*t)+0.2*np.sin(2*np.pi*4400*t))
    y=env*(np.sin(2*np.pi*220*t)+0.6*np.sin(2*np.pi*4400*t))
    delay=lambda a: np.concatenate([np.zeros(5*HOP),a,np.zeros(2*HOP)])
    r=compare_level(x,delay(x*0.5),y,delay(y*0.5))
    assert r["delay_ms_relative_to_reference_zero"] == [0,50,0,50],r
    assert r["median_absolute_band_response_error_db"] < 0.01,r
    assert r["centroid_response_hz"]["median_absolute_response_error"] < 0.01,r
    r=compare_level(x,x,y,x)
    assert r["centroid_response_hz"]["reference_change"] > 0,r
    assert abs(r["centroid_response_hz"]["candidate_change"]) < 1e-6,r
    assert r["median_absolute_band_response_error_db"] > 0.1,r
    print("Gender differential response, latency, gain invariance and missing-response checks passed.")


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--reference-zero",type=Path)
    p.add_argument("--candidate-zero",type=Path)
    p.add_argument("--pair",nargs=3,action="append",metavar=("GENDER","REFERENCE","CANDIDATE"))
    p.add_argument("--max-lag-ms",type=int,default=1000)
    p.add_argument("--self-test",action="store_true")
    args=p.parse_args()
    if args.self_test:
        self_test()
        return
    if args.reference_zero is None or args.candidate_zero is None or not args.pair or not 0<=args.max_lag_ms<=10000:
        p.error("Provide both neutral WAVs, at least one pair and a lag in 0..10000 ms")
    rz,cz=read_audio(args.reference_zero),read_audio(args.candidate_zero)
    results={}
    for level,reference,candidate in args.pair:
        try:
            gender=float(level)
        except ValueError:
            p.error(f"Invalid Gender: {level}")
        if not np.isfinite(gender) or not -1<=gender<=1 or gender==0 or str(gender) in results:
            p.error(f"Expected a unique nonzero Gender in [-1,1]: {level}")
        results[str(gender)]=compare_level(rz,cz,read_audio(reference),read_audio(candidate),args.max_lag_ms)
    print(json.dumps({"scope":"Gender differential response relative to each engine's neutral export","levels":results},ensure_ascii=False,indent=2,allow_nan=False))


if __name__=="__main__":
    main()
