# Local speaker-separation pilot

This Windows/Linux candidate is based on LokalBot v0.15.2
(`6fd02aa3094374cf40c52ad074a7b2068d49c412`). It keeps the existing
Pyannote 3.0 and TitaNet-small models and switches sherpa-onnx to 2.0.4.
[Upstream change #4240](https://github.com/k2-fsa/sherpa-onnx/pull/4240)
keeps embeddings with too little clean speech out of clustering when enough
clean embeddings exist, then assigns those short examples to a nearby cluster.
The candidate also raises the complete-linkage cosine-distance threshold from
0.75 to 0.85. It still estimates the speaker count automatically. No new
settings, cloud runtime, model downloads for existing installations, or
voice-profile migration are required by the patch.

## Reproduce the speaker benchmark

Use distinct virtual environments with `sherpa-onnx==1.13.8` and
`sherpa-onnx==2.0.4`, each with NumPy and SciPy. Download the public
segmentation and embedding weights identified and checksummed in
`crates/lokalbot-speech/src/models.rs`. Use FFmpeg to convert clips to
PCM16 mono 16 kHz. The benchmark takes LokalBot's fixture reference JSON,
an RTTM reference, or converted [VoxConverse reference data][vox].
For that dataset, join each row's `timestamps_start`, `timestamps_end`,
and `speakers` arrays into objects with `start`, `end` and `speaker`
inside a top-level `turns` array. The initial benchmark uses test shard
`test-00006-of-00011.parquet`; audio and references are not bundled.

```sh
python scripts/qa/diarization_bench.py clip.wav \
  --segmentation /path/to/model.onnx --embedding /path/to/titanet.onnx \
  --reference clip.rttm --threshold 0.75 --out baseline.json
# Repeat with the second virtualenv and --threshold 0.85 --out pilot.json.
```

Compare label count **and** diarization error rate (DER). DER counts missed,
added, and misassigned speaker time after one-to-one label matching, with
overlap included and no timing collar. A correct total can still label the
wrong people. The benchmark's fixed-count option is diagnostic only, not
a setting in LokalBot.

[vox]: https://huggingface.co/datasets/diarizers-community/voxconverse

## Windows packaging and acceptance

- Use the upstream **Linux & Windows release** workflow
  (`linux-windows-release.yml`) in manual dry-run mode at the exact branch.
  Its Windows artifact is `release-windows-x86_64` (portable ZIP and setup EXE).
  The regular `linux-windows.yml` workflow produces a Windows ZIP only.
  Do not tag, publish a GitHub release, or use production keys. The setup EXE
  from the dry-run job is not production code-signed. Record the job link and
  package SHA-256. Do not install an artifact from a different commit.
- With Git Bash, MSVC build tools, Rust from `rust-toolchain.toml`, 7-Zip and
  Inno Setup 6 already installed on a Windows build machine, use the upstream
  `scripts/package.sh` followed by `scripts/package-windows-installer.ps1`.
  Run `cargo test --locked -p lokalbot-speech --lib` before packaging.
- Do not install the pilot over the working copy just to test it. Start with the
  portable ZIP and a separate `LOKALBOT_STORAGE_ROOT` on Blue Server. Close the
  existing LokalBot instance first and use a fresh test root or an authorized
  copy, with remote-inference options off and the same local ASR model/settings.
  Import and process a public sample first. Blue Server Ops owns any test on
  a private recording. Do not export the audio, transcript, or speaker voice
  embeddings. Compare against the same input and settings on stock v0.15.2.
- On the known three-person recording, look for roughly three to five labels,
  and manually check representative turns by all three people, including brief
  interjections and overlaps. Compare word omissions, gross wording changes,
  transcript timestamps, action-item ownership, runtime and peak memory. If
  results are worse or unstable, keep the old build and do not migrate the live
  library. The speaker-stage benchmark is not Windows or ASR verification.
