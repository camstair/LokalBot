import unittest

from diarization_bench import score


def turn(start, end, speaker):
    return dict(start=start, end=end, speaker=speaker)


class ScoreTests(unittest.TestCase):
    def test_global_mapping_does_not_hide_fragmentation(self):
        truth = [turn(0, 4, "A"), turn(4, 8, "B")]
        split = [turn(0, 2, 1), turn(2, 4, 2), turn(4, 8, 3)]
        self.assertAlmostEqual(score(truth, split, 8)["der_pct"], 25)

    def test_global_mapping_does_not_hide_merges(self):
        truth = [turn(0, 4, "A"), turn(4, 8, "B")]
        merged = [turn(0, 8, 1)]
        self.assertAlmostEqual(score(truth, merged, 8)["der_pct"], 50)

    def test_overlap_counts_per_speaker_and_coverage_interval_is_respected(self):
        truth = [turn(0, 5, "A"), turn(2, 4, "B")]
        hypothesis = [turn(0, 5, 1), turn(3, 5, 2)]
        out = score(truth, hypothesis, 4)
        self.assertEqual(out["reference_speaker_seconds"], 6)
        self.assertEqual(out["missed_speaker_seconds"], 1)
        self.assertEqual(out["false_alarm_speaker_seconds"], 0)
        self.assertEqual(out["confused_speaker_seconds"], 0)

    def test_label_values_are_arbitrary(self):
        truth = [turn(0, 4, "A"), turn(4, 8, "B")]
        correct = [turn(0, 4, 97), turn(4, 8, 9)]
        self.assertEqual(score(truth, correct, 8)["der_pct"], 0)


if __name__ == "__main__":
    unittest.main()
