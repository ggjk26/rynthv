# Vocal to MIDI

Settings → Vocal to MIDI accepts isolated mono or stereo vocal files using the existing audio decoder (WAV, FLAC, MP3, Ogg Vorbis, AIFF). No Python, GPU or model download is required. The offline YIN-style periodicity detector uses a 12 kHz mono signal, 10 ms frame step, silence rejection, short-gap bridging, median smoothing and sustained pitch-change segmentation. Adjust BPM (MIDI export tempo, not automatic beat detection), minimum note duration and periodicity threshold. Analysis runs in a worker; cancellation is checked per pitch frame and after decoding.

Export a standard single-track MIDI with optional UTF-8 lyric events, or import into an existing project as a new vocal track through the standard MIDI import dialog. Existing project tempo is not changed; note times are remapped in seconds. Changes are undoable through the existing MIDI import operation.

## Optional external ASR / alignment

Use your preferred local ASR/forced aligner and export a UTF-8 JSON array of non-overlapping syllable intervals, in seconds relative to the audio start:

    [{"start":0.12,"end":0.42,"text":"你"},{"start":0.42,"end":0.80,"text":"好"}]

Select the JSON along with the audio. Each note receives the text of its greatest-overlap interval; subsequent notes within the same interval receive a melisma marker. Unmatched intervals are reported. This is an interchange format, not an automatic ASR launcher. Supply syllables rather than long word/phrase segments for singing synthesis. No text is sent to an external service by RynthV.

## Limits

One lead voice, maximum 15 minutes after decoding, no source separation, no polyphonic transcription, no automatic BPM or key estimation, no continuous pitch-bend export, and no automatic word-boundary-based rearticulation of same-pitch notes. Strong vibrato, breaths, octave errors and noisy material may require manual corrections. Cancellation does not interrupt the existing decoder mid-call. Stereo is averaged, so out-of-phase recordings can lose signal. The interface is localized in Chinese, English and Japanese; core diagnostics are currently in English.

## Built-in Qwen model manager

The same Settings page can now select an explicit Python executable (dedicated Python 3.12 recommended; 3.10–3.13 accepted), install qwen-asr==0.0.6 after PyTorch is installed, check Python/Torch/CUDA, and download the selected Qwen3-ASR-1.7B (default) or 0.6B plus Qwen3-ForcedAligner-0.6B from official Hugging Face repositories. Model paths and device/language settings persist in preferences. Existing local model folders can be selected separately. No shell commands are constructed from user paths. Downloads and inference run in a cancellable worker; logs are shown after completion. Model file presence is not an integrity test. Inference uses local models only; external JSON takes precedence if selected. Qwen provides words/characters, not phoneme or note boundaries; manual correction is still needed, especially Japanese/English multi-syllable words and repeated same-pitch notes. CPU and CUDA are selectable, not DirectML. No Python package or weight is bundled. Install modifies the explicitly selected environment; use an isolated venv to avoid dependency conflicts. Child-process cancellation may not stop all pip descendants. See https://github.com/QwenLM/Qwen3-ASR for upstream instructions.

## Demucs 4.1.0 and RMVPE

Enable separation only for mixed tracks. Install exactly `demucs==4.1.0` into the selected environment and download HTDemucs or HTDemucs-ft from the maintainer's Hugging Face repository. Download validates model loading on CPU and writes a cache marker; inference requests the cached HF model with offline mode enabled. Cache markers are presence checks, not complete integrity verification. Use CPU or CUDA through the shared device selector. The pipeline decodes input into temporary WAV files, separates vocals, runs Qwen if enabled, then extracts F0 via RMVPE or native YIN. Stages run sequentially in separate Python processes to release GPU memory. RMVPE uses `rmvpe-onnx==0.2.3` with a separately downloaded checkpoint, optional existing ONNX file, CPU default, and optional CUDA/DirectML providers (install a compatible ONNX Runtime variant separately). It uses 30-second chunks with 1-second context at each edge, a 10 ms grid and independent voicing threshold. Existing external lyric JSON retains precedence. No automatic fallback if an enabled backend fails. ROSVOT is not integrated in this change; its upstream Python 3.9 environment and checkpoints require separate integration and validation.
