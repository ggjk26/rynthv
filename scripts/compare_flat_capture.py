#!/usr/bin/env python3
"""Compare local Flat native NPZ captures with RynthV's isolated vocoder.

Requires NumPy and an authorized matching voice. Capture files remain local.
Without --strict this is a diagnostic report, not a pass/fail equivalence claim.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import numpy as np

SHAPES = {"input": 72, "normalized": 72, "shape": 1,
          "modulation_parameters": 10, "spectra0": 512, "spectra1": 512,
          "spectra2": 512, "samples": 240, "periodic": 240, "aperiodic": 240}


def metric(expected, actual):
    a, b = (np.asarray(x, dtype=np.float64).reshape(-1) for x in (expected, actual))
    if a.shape != b.shape or not a.size or not (np.isfinite(a).all() and np.isfinite(b).all()):
        raise ValueError("Invalid or mismatched capture tensors")
    error = b - a
    return {"count": a.size, "max_abs": float(np.max(np.abs(error))),
            "rmse": float(np.sqrt(np.mean(error**2))),
            "relative_l2": float(np.linalg.norm(error) / max(np.linalg.norm(a), 1e-12))}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("capture", type=Path)
    p.add_argument("--binary", type=Path)
    p.add_argument("--voice", type=Path)
    p.add_argument("--flat-models", type=Path)
    p.add_argument("--flat-timing", type=Path)
    p.add_argument("--strict", action="store_true")
    p.add_argument("--inspect-only", action="store_true")
    args = p.parse_args()
    with np.load(args.capture, allow_pickle=False) as cap:
        ref = {key: np.asarray(cap[key], dtype=np.float32) for key in SHAPES}
    rows = ref["input"].shape[0]
    if rows == 0 or rows > 2048:
        p.error("Expected 1..2048 acoustic frames")
    for key, width in SHAPES.items():
        if ref[key].shape != (rows, width) or not np.isfinite(ref[key]).all():
            p.error(f"Invalid tensor: {key}")
    if np.any(ref["input"][:, 1] <= 0):
        p.error("Input F0 must be positive")
    report = {"frames": rows, "seconds": rows * 0.005,
              "capture_sum": metric(ref["samples"], ref["periodic"] + ref["aperiodic"]),
              "scope": "one matching Flat voice/vocoder, not all voicebanks"}
    if args.inspect_only:
        print(json.dumps(report, indent=2))
        return
    if not args.binary or not args.voice:
        p.error("--binary and --voice are required outside --inspect-only")
    env = os.environ.copy()
    env["RYNTHV_INFERENCE"] = "cpu"
    for family in ("SV1", "SV2_COMPAT", "SV2"):
        for name in ("SHAPE", "VOICING", "NOISE_DB"):
            env[f"RYNTHV_{family}_{name}"] = "0"
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        frames = work / "frames.json"
        frames.write_text(json.dumps(ref["input"].reshape(-1).tolist()), encoding="utf-8")
        common = [str(args.binary.resolve()), "render-vocoder",
                  "--voice", str(args.voice.resolve()), "--input", str(frames)]
        for opt, path in (("--flat-models", args.flat_models), ("--flat-timing", args.flat_timing)):
            if path is not None:
                common.extend([opt, str(path.resolve())])
        dumps = []
        for chunk in (None, 17):
            stem = "full" if chunk is None else "chunked"
            dump = work / (stem + ".json")
            cmd = common + ["--wav", str(work / (stem + ".wav")),
                            "--dump-stages", str(dump),
                            "--output", str(work / (stem + "-report.json"))]
            if chunk is not None:
                cmd += ["--chunk-frames", str(chunk)]
            subprocess.run(cmd, env=env, check=True)
            dumps.append(json.loads(dump.read_text(encoding="utf-8")))
    # Capture contains the pre-sigmoid shape logits, not Rd itself.
    ref["rd"] = (0.1 + 2.9 / (1.0 + np.exp(-ref["shape"].astype(np.float64)))).astype(np.float32)
    keys = ["normalized", "rd", "modulation_parameters", "spectra0", "spectra1",
            "spectra2", "periodic", "aperiodic", "samples"]
    report["reference_comparison"] = {k: metric(ref[k], dumps[0][k]) for k in keys}
    report["chunk_comparison"] = {k: metric(dumps[0][k], dumps[1][k])
                                  for k in ("periodic", "aperiodic", "samples")}
    report["strict_pcm_pass"] = all(
        report["reference_comparison"][k]["max_abs"] < 1e-5
        and report["reference_comparison"][k]["relative_l2"] < 2e-5
        for k in ("periodic", "aperiodic", "samples"))
    print(json.dumps(report, indent=2))
    if args.strict and not report["strict_pcm_pass"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
