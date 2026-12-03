# Vocal to MIDI

Settings → Vocal to MIDI accepts isolated mono or stereo vocal files using the existing audio decoder (WAV, FLAC, MP3, Ogg Vorbis, AIFF). No Python, GPU or model download is required. The offline YIN-style periodicity detector uses a 12 kHz mono signal, 10 ms frame step, silence rejection, short-gap bridging, median smoothing and sustained pitch-change segmentation. Adjust BPM (MIDI export tempo, not automatic beat detection), minimum note duration and periodicity threshold. Analysis runs in a worker; cancellation is checked per pitch frame and after decoding.

Export a standard single-track MIDI with optional UTF-8 lyric events, or import into an existing project as a new vocal track through the standard MIDI import dialog. Existing project tempo is not changed; note times are remapped in seconds. Changes are undoable through the existing MIDI import operation.

## Optional external ASR / alignment

Use your preferred local ASR/forced aligner and export a UTF-8 JSON array of non-overlapping syllable intervals, in seconds relative to the audio start:

    [{"start":0.12,"end":0.42,"text":"你"},{"start":0.42,"end":0.80,"text":"好"}]

Select the JSON along with the audio. Each note receives the text of its greatest-overlap interval; subsequent notes within the same interval receive a melisma marker. Unmatched intervals are reported. This is an interchange format, not an automatic ASR launcher. Supply syllables rather than long word/phrase segments for singing synthesis. No text is sent to an external service by RynthV.

## Limits

One lead voice, maximum 15 minutes after decoding, no source separation, no polyphonic transcription, no automatic BPM or key estimation, no continuous pitch-bend export, and no automatic word-boundary-based rearticulation of same-pitch notes. Strong vibrato, breaths, octave errors and noisy material may require manual corrections. Cancellation does not interrupt the existing decoder mid-call. Stereo is averaged, so out-of-phase recordings can lose signal. The interface is localized in Chinese, English and Japanese; core diagnostics are currently in English.
