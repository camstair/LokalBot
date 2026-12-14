"""CPU diarization benchmark. Use a separate venv per sherpa-onnx version.

Dependencies: sherpa-onnx, numpy, scipy. No network requests or transcription.
Input: PCM16 mono 16 kHz WAV and optional RTTM or JSON {"turns": [...]}.
"""
import argparse
import importlib.metadata
import itertools
import json
from pathlib import Path
import time
import wave

import numpy as np
from scipy.optimize import linear_sum_assignment
import sherpa_onnx as sherpa


def read_reference(path):
    if path.suffix == ".json":
        return json.loads(path.read_text(encoding="utf-8"))["turns"]
    rows = []
    for line in path.read_text(encoding="utf-8").splitlines():
        fields = line.split()
        if fields and fields[0] == "SPEAKER":
            start = float(fields[3])
            rows.append(dict(start=start, end=start + float(fields[4]), speaker=fields[7]))
    return rows


def score(ref, hyp, end):
    """Zero collar, count overlapped speech, one-to-one global speaker mapping."""
    def clipped(rows):
        return [(max(0, r["start"]), min(end, r["end"]), r["speaker"])
                for r in rows if min(end, r["end"]) > max(0, r["start"])]

    ref, hyp = clipped(ref), clipped(hyp)
    ref_index = {s: i for i, s in enumerate(sorted({s for _, _, s in ref}))}
    hyp_index = {s: i for i, s in enumerate(sorted({s for _, _, s in hyp}))}
    overlap = np.zeros((len(ref_index), len(hyp_index)))
    ref_time = miss = false_alarm = common = 0.0
    edges = sorted({0.0, end, *(t for a, b, _ in ref + hyp for t in (a, b))})
    for start, stop in itertools.pairwise(edges):
        left = {ref_index[s] for a, b, s in ref if a < stop and b > start}
        right = {hyp_index[s] for a, b, s in hyp if a < stop and b > start}
        duration = stop - start
        ref_time += duration * len(left)
        miss += duration * max(0, len(left) - len(right))
        false_alarm += duration * max(0, len(right) - len(left))
        common += duration * min(len(left), len(right))
        if left and right:
            overlap[np.ix_(list(left), list(right))] += duration
    ii, jj = linear_sum_assignment(overlap, maximize=True)
    confusion = max(0.0, common - overlap[ii, jj].sum())
    return dict(scored_seconds=end, reference_speakers=len(ref_index),
                scored_predicted_speakers=len(hyp_index), reference_speaker_seconds=ref_time,
                missed_speaker_seconds=miss, false_alarm_speaker_seconds=false_alarm,
                confused_speaker_seconds=confusion,
                der_pct=100 * (miss + false_alarm + confusion) / ref_time if ref_time else None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("wav", type=Path)
    parser.add_argument("--segmentation", type=Path, required=True)
    parser.add_argument("--embedding", type=Path, required=True)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--score-until", type=float)
    parser.add_argument("--threshold", type=float, default=0.75)
    parser.add_argument("--expected-speakers", type=int, help="Benchmark override only; not an app setting.")
    parser.add_argument("--threads", type=int, default=2, choices=range(1, 5))
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if not 0 < args.threshold <= 2 or args.expected_speakers is not None and args.expected_speakers < 1:
        parser.error("invalid threshold or expected speaker count")
    with wave.open(str(args.wav), "rb") as wav:
        if (wav.getframerate(), wav.getnchannels(), wav.getsampwidth()) != (16000, 1, 2):
            parser.error("WAV must be mono PCM16 at 16 kHz")
        samples = np.frombuffer(wav.readframes(wav.getnframes()), dtype="<i2").astype(np.float32) / 32768
    duration = len(samples) / 16000
    if args.score_until is not None and not (args.reference and 0 < args.score_until <= duration):
        parser.error("--score-until requires a reference and a time within the audio")
    segmentation = sherpa.OfflineSpeakerSegmentationModelConfig(
        sherpa.OfflineSpeakerSegmentationPyannoteModelConfig(str(args.segmentation)),
        num_threads=args.threads, provider="cpu")
    embedding = sherpa.SpeakerEmbeddingExtractorConfig(
        str(args.embedding), num_threads=args.threads, provider="cpu")
    clustering = sherpa.FastClusteringConfig(
        num_clusters=args.expected_speakers or -1, threshold=args.threshold, compute_confidence=False)
    config = sherpa.OfflineSpeakerDiarizationConfig(segmentation, embedding, clustering, 0.3, 0.5)
    engine = sherpa.OfflineSpeakerDiarization(config)
    started = time.monotonic()
    turns = [dict(start=r.start, end=r.end, speaker=r.speaker)
             for r in engine.process(samples).sort_by_start_time() if r.end > r.start]
    summary = dict(version=importlib.metadata.version("sherpa-onnx"), file=args.wav.name,
                   seconds=duration, threshold=args.threshold, expected_speakers=args.expected_speakers,
                   predicted_speakers=len({r["speaker"] for r in turns}),
                   inference_seconds=round(time.monotonic() - started, 2))
    if args.reference:
        summary.update(score(read_reference(args.reference), turns, args.score_until or duration))
    args.out.write_text(json.dumps(dict(summary=summary, turns=turns), indent=2) + "\n", encoding="utf-8")
    print(json.dumps(summary))


if __name__ == "__main__":
    main()
