"""Tests of frames.py: python3 -m unittest discover -s scripts/bench"""

import io
import math
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stdout

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import frames  # noqa: E402


def write(dir_, name, text):
    path = os.path.join(dir_, name)
    with open(path, "w", newline="") as f:
        f.write(text)
    return path


def times_file(dir_, name, frame_ms, start_us=0):
    """A VICTORY_FRAMETIME file whose frames take `frame_ms` each, in order."""
    lines = ["frame,at_us,frame_us"]
    at = start_us
    for i, ms in enumerate(frame_ms):
        at += int(ms * 1000)
        lines.append(f"{i + 2},{at},{int(ms * 1000)}")
    return write(dir_, name, "\n".join(lines) + "\n")


class Times(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()

    def test_warm_up_and_span_are_cut(self):
        # 20 s at 10 ms a frame: 2000 frames; skip 10 s and keep 5 s.
        path = times_file(self.dir, "t.csv", [10.0] * 2000)
        kept = frames.read_times(path, skip_s=10, seconds=5)
        self.assertEqual(len(kept), 501)  # at_s from 10.00 to 15.00, both ends
        self.assertTrue(all(t == 10.0 for t in kept))

    def test_a_cut_off_last_line_is_left_out(self):
        # Without its line end a last line is cut off, even when it parses.
        path = write(self.dir, "cut.csv", "frame,at_us,frame_us\n2,16000,16000\n3,33000,170")
        self.assertEqual(frames.read_times(path, skip_s=0), [16.0])
        path = write(self.dir, "whole.csv", "frame,at_us,frame_us\r\n2,16000,16000\r\n3,33000,17000\r\n")
        self.assertEqual(frames.read_times(path, skip_s=0), [16.0, 17.0])

    def test_another_file_is_refused(self):
        path = write(self.dir, "other.csv", "a,b\n1,2\n")
        with self.assertRaises(ValueError):
            frames.read_times(path)

    def test_summary_numbers(self):
        # 990 frames of 10 ms and 10 of 100 ms.
        s = dict(frames.summarize([10.0] * 990 + [100.0] * 10))
        self.assertEqual(s["frames"], 1000)
        self.assertAlmostEqual(s["seconds"], 10.9)
        self.assertAlmostEqual(s["fps"], 1000 / 10.9)
        self.assertEqual(s["median_ms"], 10.0)
        self.assertEqual(s["p99_ms"], 10.0)  # rank 990
        self.assertEqual(s["p99.9_ms"], 100.0)  # rank 999
        self.assertEqual(s["low_1%_fps"], 10.0)  # the slowest 10 are all 100 ms
        self.assertEqual(s["low_0.1%_fps"], 10.0)
        self.assertEqual((s["over_50ms"], s["over_100ms"]), (10, 0))

    def test_percentiles_by_nearest_rank(self):
        values = list(map(float, range(1, 101)))
        self.assertEqual(frames.percentile(values, 50), 50.0)
        self.assertEqual(frames.percentile(values, 95), 95.0)
        self.assertEqual(frames.percentile(values, 100), 100.0)
        self.assertEqual(frames.percentile(values, 0), 1.0)
        self.assertTrue(math.isnan(frames.percentile([], 50)))

    def test_compare_means_ranges_and_change(self):
        a = [[20.0] * 100, [25.0] * 100]
        b = [[10.0] * 100]
        rows = {r[0]: r for r in frames.compare(a, b)}
        name, am, (alo, ahi), bm, _, change = rows["median_ms"]
        self.assertEqual((am, alo, ahi, bm), (22.5, 20.0, 25.0, 10.0))
        self.assertAlmostEqual(change, (10.0 - 22.5) / 22.5 * 100)
        self.assertAlmostEqual(rows["fps"][3], 100.0)

    def test_cli_runs(self):
        a = times_file(self.dir, "a.csv", [16.0] * 1000)
        b = times_file(self.dir, "b.csv", [8.0] * 2000)
        out = io.StringIO()
        with redirect_stdout(out):
            frames.main(["summary", a, "--skip", "0"])
            frames.main(["compare", "--a", a, "--b", b, "--skip", "0"])
        text = out.getvalue()
        self.assertIn("median_ms", text)
        self.assertIn("-50.0%", text)  # median 16 -> 8 ms


class Windows(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()

    def test_means_are_frame_weighted_and_memory_peaks(self):
        text = (
            "at_s,frames,fps,frame_ms,card_busy_pct,ram_resident_mb,vram_used_mb\n"
            "11,30,30,33.3,50,1000,8000\n"
            "12,90,90,11.1,100,1200,9000\n"
            "13,60,60,16.7,80,1100,8500\n"
            "1"  # cut off
        )
        path = write(self.dir, "w.csv", text)
        rows = frames.read_windows(path, skip_s=10)
        self.assertEqual(len(rows), 3)
        means, peaks = frames.window_means(rows)
        means, peaks = dict(means), dict(peaks)
        self.assertAlmostEqual(means["frame_ms"], (33.3 * 30 + 11.1 * 90 + 16.7 * 60) / 180)
        self.assertAlmostEqual(means["fps"], 60.0)  # plain mean: a rate per window
        self.assertAlmostEqual(means["card_busy_pct"], (50 + 100 + 80) / 3)
        self.assertEqual(peaks, {"ram_resident_mb": 1200.0, "vram_used_mb": 9000.0})

    def test_skip_drops_early_windows(self):
        path = write(self.dir, "w2.csv", "at_s,frames\n1,10\n5,10\n10,10\n")
        self.assertEqual([r["at_s"] for r in frames.read_windows(path, skip_s=5)], [5.0, 10.0])


if __name__ == "__main__":
    unittest.main()
