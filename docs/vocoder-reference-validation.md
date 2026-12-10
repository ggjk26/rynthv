# Vocoder reference validation

The TrainSV repository's current main branch (`pyproject.toml` version 1.0.0)
contains a differentiable NHV implementation in `opensv_train/vocoder.py`.
It is an independent reference, not an official Synthesizer V Studio
implementation. TrainSV 1.3.1 and the supplied TrainSV2 2.1 implementation files have now
been reviewed. No matching SV2 model or native SV2 capture was supplied. Keep the supported model and family contracts separate.

## Confirmed comparisons

| Area | TrainSV main | RynthV | Status |
| --- | --- | --- | --- |
| Physical frame layout | 72 channels, log of positive F0 at index 1 | Same | Shared diagnostic input |
| _vocfv2 overwrite flag | Explicitly sets voicing to one for source and neural conditions | Supports 0/1 model flag on both paths | Implemented; other values rejected |
| Range normalization | Legacy NHV clamps denominator and final bounds; SV2 clips ratio to [-1,1] with epsilon | Model-topology-specific normalization now matches these separate conventions | Verify actual normalized activations on matching model |
| LF source | Binary voicing, cumulative phase, integer count normalization | Continuous source confidence, trapezoidal voiced phase, continuous count and Nyquist taper | Intentional/experimental differences; listening and same-input evidence required |
| Final spectral overlap | Exactly one analysis window per acoustic frame | Last spectral response held for residual overlap | Boundary difference; check end-of-phrase samples |
| Residual analysis/synthesis bank | Analysis begins at -33; initial synthesis impulses held at zero | Legacy 13-child program uses the reference boundary; positional SV2 unchanged | Direct convolution tests added; matching-model capture still required |
| Native SV2 positional condition | TrainSV2 2.1 projects 64 spectral channels and appends sin/cos before torch GRU | Same structural layout; different arithmetic implementation | Compare actual recurrent output |
| Root noise gain / sample-domain normalizer | Not applied by this reference | Parsed, not applied | No verified semantics; do not apply arbitrary gain |

## Local reproduction (no model uploads)

Use the same authorized voice revision and exact vocoder model in both tools.
For repeatable CPU comparisons, unset `RYNTHV_INFERENCE` or set it to
`cpu` and set all family calibration environment variables to zero. The
headless command has no track effects. Use a short score so the acoustic
dump is within 16 MiB.

```powershell
rynthv-synth render-score --voice VOICE_PATH --input SCORE.json --wav score.wav --dump-acoustic frames.json
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav rynthv.wav --output rynthv.json
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav rynthv-chunked.wav --chunk-frames 17
python scripts/compare_trainsv_vocoder.py --trainsv TRAIN_SV_CHECKOUT --model MATCHING_VOCODER.dnni --frames frames.json --output-dir reference --rynthv-wav rynthv.wav
python scripts/compare_vocal_timbre.py rynthv.wav rynthv-chunked.wav
```

The first command may require the regular saved voice-specific duration
conditioning for SV2; the isolated vocoder commands do not use duration
conditioning. All input rows include the actual pre-vocoder physical acoustic
features, including model context outside the visible crop. Compare the two
isolated outputs, not the cropped score WAV. The Python reference adapter
targets the supported 13-child NHV API only and must be updated for newer
TrainSV versions if their APIs differ.

Metrics are diagnostic, not a perceptual or bit-exact equivalence claim.
Always compare the same model weights, frame clock, calibration, and inputs.
Do not commit voice files, intermediate acoustic frames, or private recordings
to the repository.

## TrainSV 1.3.1 capture comparison

The provided `tests1.3.1/test_flat_vocoder.py` describes a native Flat
capture for the SOLARIA/TSTS vocoder identifier
`b0dbc93ad9636601a8a24425788a884e`. Keep the supplied NPZ files local.
The capture has 160 physical frames, normalized features, shape logits,
three 512-channel spectral heads, modulation parameters, and two PCM
components plus their sum. The native test uses maximum absolute PCM error
below 1e-5 and relative L2 below 2e-5 for CPU. These strict criteria are not
yet achieved or verified by RynthV.

```powershell
python scripts/compare_flat_capture.py PATH_TO_LOCAL_CAPTURE.npz --inspect-only
python scripts/compare_flat_capture.py PATH_TO_LOCAL_CAPTURE.npz --binary PATH_TO_RYNTHV_SYNTH.exe --voice MATCHING_VOICE --flat-models MODELS_DIR
```

Use `--strict` to fail on the reference CPU PCM thresholds. The script also
compares the whole render with 17-frame chunks without shifting or
normalizing their PCM. The native capture shape logits are converted to Rd
for comparison with RynthV's source values. The intermediate parameter
dump uses a separate full inference pass and does not measure chunked
intermediate state. It is limited to 2048 frames.

The supplied SV2 2.1 tests import `trainsv2.sv2_acoustic`,
`trainsv2.sv2_encoder`, `trainsv2.sv2_pitch`, `trainsv2.vocoder`,
`trainsv2.layers` and `trainsv2.sv2_train`. Those implementation files
are the next useful reference; tests alone do not establish the native
SV2 GRU computation. Do not extrapolate legacy source boundaries or
fixed-point/activation behavior to the native positional program.

## TrainSV2 2.1 reference arithmetic (experimental)

The supplied `layers.py` implements fixed-point products with round-to-even
input quantization using the model's second header word, per-product rounded
multiplication and signed 16-bit saturation after each addition. This differs
from the existing dynamic Fixed14 preview kernel. The new opt-in
`render-vocoder --quantization native` scope preserves original 8/16-bit
weight codes, uses ordered convolution taps and the reference FMA/reciprocal
activation grid. Normal editor rendering does not select this scope.
Native SV2 diagnostics also use the reference filterbank boundary convention.
The reference's positional projection and GRU use floating point; they are
excluded from the new fixed-point path. Transposed convolution remains float.

The new path is a CPU numerical experiment, not a native CUDA backend.
The explicit reference scope now also selects binary LF voicing, float32 hop
increments with a cumulative float64 phase (including unvoiced F0), integer
harmonic normalization, float32 chirp angles and modulation phase, and a
finite set of separately transformed cepstral analysis windows. Ordinary
rendering retains continuous voicing, trapezoidal phase, Nyquist taper, and
last-response tail extension. The LF spectrum evaluation and FFT backend
still differ from the Python implementation; matching-model parity has not
been established. The reference path intentionally removes the preview
smoothing so each strategy can be assessed independently.
GRU arithmetic and reference-level numerical parity remain unverified.

```powershell
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav candidate.wav --dump-stages candidate.json --quantization native
python scripts/compare_trainsv_vocoder.py --family sv2 --trainsv PATH_TO_TRAINSV2 --model LOCAL_SUPPORTED_MODEL_DIRECTORY --frames frames.json --reference-quantization native --rynthv-stages candidate.json --rynthv-wav candidate.wav --output-dir reference
```

The local supported reference model directory must already contain the matching
model's manifest and property files. This workflow does not acquire, decrypt
or redistribute voice models. The original uploaded source and capture files
are not included in the RynthV repository.

## Dual acoustic-noise regression

The supplied TrainSV2 2.1 `sv2_noise.seeded_rows` was run on a 24-frame
synthetic timeline with three note seeds, four phone contexts (including
UTF-8), two salts, width 3, and stride 4. The resulting 36 Gaussian values
are embedded as a small synthetic Rust regression fixture. The test also
checks that replaying a cropped context yields the identical retained rows.
This validates the seed/draw schedule independently of any voice weights.
Zero-duration seed events and optional seed spreading remain RynthV-specific
semantics; the fixture deliberately avoids those cases.

## Independent DSP and neural arithmetic comparisons

`render-vocoder` now accepts `--dsp smooth|reference` independently of
`--quantization float|native`. Omitting the DSP flag retains the previous
default: reference DSP with native quantization, smooth DSP otherwise.
This is a diagnostic-only choice, not a global editor preference.

Use the same locally generated physical feature dump in both tools:
```powershell
python scripts/compare_trainsv_vocoder.py --family sv2 --trainsv TRAINSV2_DIR --model MODEL_DIR --frames frames.json --reference-quantization native --dump-stages --output-dir reference
python scripts/compare_vocoder_modes.py --binary RYNTHV_SYNTH --voice VOICE_PATH --frames frames.json --reference reference/reference_stages.npz --output comparisons.json
```

The runner performs all four combinations with CPU inference and zero
calibration overrides. It reports per-tensor maximum absolute error, RMSE
and relative L2, raw component levels and render time. It does not align or
normalize PCM or rank perceptual quality. All comparisons require identical
weights and acoustic inputs. The original reference source is not bundled.

## Acoustic A/B separation and vocal-mode routing

TrainSV2 2.1's `sv2_acoustic.py` has a distinct 16-child acoustic_a
full-rate graph and 19-child acoustic_b downsampled graph. RynthV now
dispatches by the prepared acoustic root type. Acoustic A uses the identity
in its note/phone feature encoder, full-rate timbre conditioning and
two U-Net sampler operators. Its prior concatenates first latent, metadata,
two controls, speaker identity and pronunciation. The second sampler
uses the prior mean projection, not acoustic B's time/noise condition.
The final 64+7 outputs use the shared 71-channel output normalizer and
physical F0 insertion. A's metadata is consumed by its prior; no
unverified metadata fields are passed to the vocoder.

The first acoustic A editor implementation computes the complete owner
acoustic tensor once, shares it across cursors, and publishes bounded rows.
It disables the approximate acoustic/PCM incremental reuse and starts the
vocoder at the actual phrase origin. This increases initial latency and
retained memory versus B's demand-driven acoustic stream, but avoids
inventing missing U-Net context. This is implementation-level support;
no matching A voice has been exercised yet.

For acoustic B, the first sampler receives timbre weights and the
refinement prior receives pronunciation weights. The old engine passed
them in the opposite order. Both full and progressive render requests
now use the correct SV2 order (DDS order unchanged). Records use the
model's own stride and both noise widths. Upsampler output is clipped
to the true source end or holds its final row if needed. The shared
note frontend recognizes an explicit rest kind regardless of phone count.
Odd sinusoidal embedding widths are rejected.

Regression tests cover A header/embedding, output partitioning, B's tail
cropping/extension and note rest classification. They are synthetic;
actual A/B model weights and native acoustic capture are still necessary
to establish intermediate or PCM equivalence.

## Source voicing isolation (articulation / vocal strength)

The TrainSV NHV implementation in `opensv_train/vocoder.py` derives its LF
voiced flag from physical channel 0 >= 0.5, while passing the original
physical features to its learned normalization. The RynthV source now uses
that threshold by default on both NHV topologies; the existing reference
scope ignores calibration bias as before. The positional SV2 default is an
experimental transfer of the reference gate, not a verified native SV2
capture match. Hann overlap, LF shape, F0 and all learned gains are unchanged.
Android also preserves continuous legacy neural voicing and uses the prior
voiced frequency for the first non-reference release hop of modulation.

For a controlled desktop A/B with the same pre-vocoder acoustic frames and
voice, compare the default source to the previous soft-confidence source:

```powershell
Remove-Item Env:RYNTHV_VOCODER_SOFT_VOICING -ErrorAction SilentlyContinue
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav gate.wav
$env:RYNTHV_VOCODER_SOFT_VOICING = '1'
rynthv-synth render-vocoder --voice VOICE_PATH --input frames.json --wav soft.wav
Remove-Item Env:RYNTHV_VOCODER_SOFT_VOICING
python scripts/compare_vocal_timbre.py gate.wav soft.wav
```

The environment switch is process-local and read at stream construction;
it changes the LF gate alone, not the old Android neural conditioning or
release clock. It does not override reference DSP. A value of 1 restores
soft source confidence conversion, including for the legacy NHV topology.
Do not infer improved perceptual quality solely from larger periodic RMS.

## Independent spectral transforms in quality mode

Precise rendering now transforms the real excitation and real learned
cepstrum independently. Fixed14 retains the packed FFT fast path when
its existing input balance test permits. CUDA forward staging uses the
same captured policy as CPU processing; it must not pack the cepstrum
when the downstream response is independently computed. The desktop
independent learned-response cache remains valid across voice automation.
No gain, EQ, excitation or learned model coefficients are changed here.
There may be an additional FFT per changing filter response in quality
mode; performance and actual listening differences require measurement.

The desktop `render-score` JSON report also includes native primary /
secondary correlation, actual mixed RMS, mixed-to-incoherent power and
normalized first-difference energy for each component. The latter is a
broadband high-frequency proxy, not a calibrated spectral band or
perceptual sharpness metric. Negative correlation can reveal cancellation
but is not automatically a bug: compare the same voice and score against
a trusted reference before altering the learned branch balance.
