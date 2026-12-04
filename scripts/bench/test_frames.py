"""Tests of frames.py: python3 -m unittest discover -s scripts/bench"""

import contextlib
import io
import math
import os
import re
import sys
import tempfile
import time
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


def traced(level, target, message, **fields):
    """A line of the layer's log as play.sh captures it: coloured, the
    message then its fields."""
    f = "".join(f" \x1b[3m{k}\x1b[0m\x1b[2m=\x1b[0m{v}" for k, v in fields.items())
    return (
        f"\x1b[2m2026-11-29T08:00:00.000000Z\x1b[0m \x1b[32m{level:>5}\x1b[0m "
        f"\x1b[2m{target}\x1b[0m\x1b[2m:\x1b[0m {message}{f}"
    )


class Report(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.dir.cleanup()

    def run_report(self, lines, defaults=None):
        path = write(self.dir.name, "play.log", "\n".join(lines) + "\n")
        return "\n".join(frames.report(path, defaults or {}))

    def test_a_run_reads_back(self):
        frame = lambda fps, ms, dropped: traced(  # noqa: E731
            "INFO", "victory_gpu::host",
            f"{fps} fps, {ms} ms/frame (120.0 preparing: copies 90.0 ms 300.0 MB, textures 1.0 ms 2.0 MB; 5.0 on the "
            f"GPU; 1.0 copying back 0.1 MB), 4500 draws/frame, dropped {dropped} without a host pipeline (3 being made) and "
            "0 indirect (0 of all these left out on purpose: ray-tracing passes without the structure builder)",
        )
        lines = [
            "# 2026-11-29T08:00:00+00:00 victory-linux play.sh, ec775115 Merge pull request #30",
            "# proton /media/someone/steam/GE-Proton11-14/proton (GE-Proton11-14), prefix /media/someone/pfx, console x",
            "# VICTORY_FRAMELOG=/media/someone/logs/play.framelog.csv",
            "# VICTORY_LOOPS_WAVE=1",
            "# VICTORY_PIPELINE_PIECES=1",
            "fixme:ntdll:NtQuerySystemInformation info_class SYSTEM_PERFORMANCE_INFORMATION",
            frame(6.0, 166.0, 40),
            frame(6.4, 156.0, 30),
            frame(6.2, 160.0, 35),
            traced("WARN", "victory_gpu::pipeline::host",
                   "host mesh pipeline refused", error="The parameter is incorrect. (0x80070057)", shaders="[x]"),
            traced("WARN", "victory_gpu::pipeline::host", "host pipeline refused", error="E_FAIL", shaders="[y]"),
            traced("WARN", "victory_gpu::device",
                   "a pipeline creation method that is not implemented: the title goes without this pipeline",
                   slot="0x1c8", calls=1024),
            traced("WARN", "victory_gpu::device",
                   "a pipeline is not made from its pieces: a stage that does not translate (logged once for this "
                   "reason; counted on the frame line)", slot="0x1c8", calls=7),
            traced("INFO", "victory_gpu::pipeline::pieces",
                   "pipelines from pieces: 12 graphics and 0 compute made, 7 refused (most: 7 a stage that does not "
                   "translate); since the start 40 + 0 made, 9 refused, 3 with dropped draws"),
            traced("WARN", "victory_gpu::pipeline", "a pipeline from pieces has no host pipeline, its draw is dropped: x"),
            traced("INFO", "victory_gpu::memory",
                   "title memory by address: 10 pages (1 MB) in 2 arenas (1 MB on the card of at most 4096, 0 MB in "
                   "shared memory), 812 copies in all; per frame 3 dispatches that read, 0 that build"),
            traced("INFO", "victory_gpu::host",
                   "title bytes put in under flights' shader writes per frame (VICTORY_LATE_WAIT=2): 0 pages looked at, "
                   "0 changed runs, 0.00 MB"),
            traced("INFO", "victory_gpu::host",
                   "preparing per frame, the submitting thread: 100.0 ms in its submissions: 2.0 asking the write watch "
                   "(1.0 of them finding what to ask), 0.0 putting the title's bytes under flights' writes, 50.0 in the "
                   "lists' steps (refreshes 40.0 in 300 flushes of 900, 10 of them known to copy nothing)"),
            traced("ERROR", "victory_gpu::host", "something failed reading /media/someone/game/file.bin"),
            "thread 'victory-pipelines-3' panicked at crates\\victory-gpu\\src\\x.rs:1:1:",
        ]
        text = self.run_report(lines, {"VICTORY_LOOPS_WAVE": "1"})
        self.assertIn("build: ec775115 Merge pull request #30", text)
        self.assertIn("proton: GE-Proton11-14", text)
        self.assertIn("switches beyond the defaults: VICTORY_PIPELINE_PIECES=1\n", text)
        self.assertIn("median of the last 3): 6.2 fps, 160.0 ms/frame, 4500 draws/frame, dropped 35", text)
        self.assertIn("3 being made at the end", text)
        self.assertIn("pipelines refused by the host: 1 mesh, 1 other; 1 lines with 0x80070057", text)
        self.assertIn("0x1c8 1024+", text)
        self.assertIn("pieces: 12 graphics and 0 compute made", text)
        self.assertIn("  refused: a stage that does not translate\n", text)
        self.assertIn("named with dropped draws: 1", text)
        self.assertIn("R1 memory by address: 812 copies in all, 3 dispatches that read per frame", text)
        self.assertIn("R2 merges: 0 pages looked at per frame", text)
        self.assertIn("R3 refreshes: 40.0 in 300 flushes of 900 per frame", text)
        self.assertIn("errors: 1 ERROR lines, 1 lines with a panic or a device removal", text)
        # Nothing of where things are on the tester's disk.
        self.assertNotIn("/media", text)
        self.assertNotIn("someone", text)
        self.assertNotIn("\x1b", text)

    def test_the_heap_the_run_was_on_is_named(self):
        # The line heap.rs logs once, as it stands there: its last word on the heap wins, a
        # switch left off shows as such, and a log without the line says so.
        mi = traced("INFO", "victory_gpu::heap", "the process's allocator: mimalloc (VICTORY_HEAP=mi)")
        self.assertIn("\nheap: mimalloc (VICTORY_HEAP=mi)\n", self.run_report(["# VICTORY_HEAP=mi", mi]))
        off = traced("WARN", "victory_gpu::heap",
                     "the process's allocator: the system's heap; VICTORY_HEAP=mi is left off: this build has no "
                     "mimalloc (build-xwin.sh --mimalloc)")
        text = self.run_report(["# VICTORY_HEAP=mi", off])
        self.assertIn("switches beyond the defaults: VICTORY_HEAP=mi\n", text)
        self.assertIn("\nheap: the system's heap; VICTORY_HEAP=mi is left off: this build has no mimalloc "
                      "(build-xwin.sh --mimalloc)\n", text)
        self.assertIn("\nheap: no line (a build before VICTORY_HEAP, or no frame line)\n",
                      self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"]))

    def test_the_heap_line_read_is_the_one_the_layer_logs(self):
        # heap.rs builds every form of its line from this beginning.
        here = os.path.dirname(os.path.abspath(__file__))
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "heap.rs")) as f:
            source = f.read()
        self.assertIn('format!("' + frames.HEAP_LINE + '{}", heap.name())', source)
        self.assertIn('"the system\'s heap"', source)
        self.assertIn('"mimalloc"', source)
        # And the frame meter says it where it makes its line a second (a run that reached a frame has it).
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "host.rs")) as f:
            host = f.read()
        said = host.index("crate::heap::say();")
        self.assertLess(said, host.index("crate::wincount::line(&wine, frames);"))
        self.assertLess(host.rindex("fn ", 0, said), host.index("let card_clock = card_clock_line(frames, ms);"))

    def test_a_run_that_never_drew_says_so(self):
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("frame line: none", text)
        self.assertIn("R1 memory by address: no line", text)
        self.assertIn("switches beyond the defaults: none", text)
        self.assertNotIn("pieces:", text)

    def test_wines_wait_settings_are_named(self):
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x", "# WINEDEBUG=-all"])
        self.assertIn("wine wait settings: none set", text)
        text = self.run_report([
            "# proton /p/q (GE-Proton10-34), prefix /p/r, console x",
            "# WINEFSYNC=1", "# WINENTSYNC=1", "# WINEESYNC=1", "# WINEPREFIX=/p/r/pfx",
        ])
        self.assertIn("wine wait settings: WINEESYNC=1 WINEFSYNC=1 WINENTSYNC=1\n", text)
        self.assertNotIn("/p/r", text)

    def test_wines_calls_and_the_waits_per_frame_come_from_the_framelog_beside(self):
        cols = ["at_s", "frames", "frame_ms", "flights_wait_ms", "gpu_wait_ms"]
        for name in frames.WINE_CALLS:
            cols += [f"{name}_n", f"{name}_ms"]
        def row(at, n_frames, protect_n, protect_ms):  # noqa: E306
            values = {c: 0 for c in cols}
            values.update(at_s=at, frames=n_frames, frame_ms=150, flights_wait_ms=20, gpu_wait_ms=5,
                          protect_n=protect_n, protect_ms=protect_ms, faults_n=10, faults_ms=1.5)
            return ",".join(str(values[c]) for c in cols)
        # The run's last minute counts, and not the 2 s of quitting after it, nor what came long before: in it,
        # two windows of 6 and 2 frames, weighted by frames.
        csv_text = "\n".join([",".join(cols), row(1, 6, 9999, 9999), row(70, 6, 100, 4.0), row(71, 2, 300, 8.0),
                              row(72, 1, 9999, 9999), row(73, 1, 9999, 9999)]) + "\n"
        write(self.dir.name, "play.framelog.csv", csv_text)
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("Wine calls per frame (last 2 s, ending 2 s before the end): protect 150 (5.0 ms, 33 us each); faults 10 (1.5 ms, "
                      "150 us each); watch 0 (0.0 ms)", text)
        self.assertIn("ms per frame (last 2 s, ending 2 s before the end): frame 150.0, flights_wait 20.0, gpu_wait 5.0", text)
        # The span the report had before (60 s after 10 s) is still there to ask for: 70 s in, it ends.
        before = frames.per_frame(os.path.join(self.dir.name, "play.log"), last=None)
        self.assertIn("Wine calls per frame (1 s after 10 s): protect 100 (4.0 ms", before[0])
        # Counting off: the columns are there, all zero.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,protect_n,protect_ms,frame_ms\n11,5,0,0,90\n12,1,0,0,9\n13,1,0,0,9\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("Wine calls per frame (last 1 s, ending 2 s before the end): not counted (VICTORY_WINE_COUNT=1", text)
        self.assertIn("ms per frame (last 1 s, ending 2 s before the end): frame 90.0", text)
        # A run shorter than the span it ends with: what there is, said so.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,protect_n,protect_ms,frame_ms\n1,5,0,0,90\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("per frame: no framelog lines in the last 60 s ending 2 s before the end", text)

    def test_what_is_counted_beside_wines_calls_is_reported(self):
        cols = ["at_s", "frames", "frame_ms", "copy_mb", "protect_n", "protect_ms"]
        new = ["sync_wake_n", "sync_wake_ms", "sync_reset_n", "sync_reset_ms", "sync_wait_n", "heap_alloc_n", "heap_free_n"]
        for name in frames.LOCK_WAITS:
            new += [f"{name}_wait_n", f"{name}_wait_ms"]
        new.append("refresh_asked_mb")
        def row(at, n_frames, **values):  # noqa: E306
            line = {c: 0 for c in cols + new}
            line.update(at_s=at, frames=n_frames, frame_ms=150, protect_n=100, protect_ms=4, **values)
            return ",".join(str(line[c]) for c in cols + new)
        steady = dict(sync_reset_n=12, sync_reset_ms=0.036, sync_wait_n=800, heap_alloc_n=52000, heap_free_n=51900,
                      guards_wait_n=450, guards_wait_ms=58, journal_read_wait_n=3, journal_read_wait_ms=0.1,
                      journal_note_wait_n=1, journal_note_wait_ms=0.05, copy_mb=94)
        # The run's last minute counts, not before it nor the 2 s of quitting: in it, two windows of 6 and 2
        # frames, weighted by frames.
        noise = dict(sync_wake_n=9999, sync_wake_ms=9999, refresh_asked_mb=9999)
        csv_text = "\n".join([
            ",".join(cols + new),
            row(1, 6, **noise),
            row(70, 6, sync_wake_n=400, sync_wake_ms=2.0, ranges_wait_n=16, ranges_wait_ms=3.0, refresh_asked_mb=3900, **steady),
            row(71, 2, sync_wake_n=480, sync_wake_ms=2.4, ranges_wait_n=32, ranges_wait_ms=7.0, refresh_asked_mb=4040, **steady),
            row(72, 1, **noise),
            row(73, 1, **noise),
        ]) + "\n"
        write(self.dir.name, "play.framelog.csv", csv_text)
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("kernel objects per frame (last 2 s, ending 2 s before the end): wakes 420 (2.1 ms, 5 us each); resets 12 (0.0 ms, "
                      "3 us each); waits 800 (not timed)\n", text)
        self.assertIn("heap calls per frame (last 2 s, ending 2 s before the end): 52000 allocations, 51900 frees\n", text)
        self.assertIn("lock waits per frame, all threads (last 2 s, ending 2 s before the end): guards 450 (58.00 ms); journal_read 3 "
                      "(0.10 ms); journal_note 1 (0.05 ms); ranges 20 (4.00 ms)\n", text)
        self.assertIn("refresh asked for per frame (last 2 s, ending 2 s before the end): 3935.0 MB, copied 94.0 MB\n", text)
        self.assertNotIn("not in this framelog", text)
        # The lines come after Wine's calls and before the waits.
        order = [text.index(part) for part in ("Wine calls per frame", "kernel objects per frame", "heap calls per frame",
                                               "lock waits per frame", "refresh asked for per frame", "ms per frame (")]
        self.assertEqual(order, sorted(order))
        # Calls that were never made have no time each.
        write(self.dir.name, "play.framelog.csv", ",".join(cols + new) + "\n" + "\n".join([row(11, 5), row(12, 1), row(13, 1)]) + "\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("kernel objects per frame (last 1 s, ending 2 s before the end): wakes 0 (0.0 ms); resets 0 (0.0 ms); waits 0 (not timed)", text)

    def test_a_framelog_of_a_build_before_the_new_columns_says_so(self):
        # Counted, by a build that had Wine's calls on memory only.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,protect_n,protect_ms,frame_ms,copy_mb\n11,5,100,4,90,94\n12,1,0,0,0,0\n13,1,0,0,0,0\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("Wine calls per frame (last 1 s, ending 2 s before the end): protect 100 (4.0 ms, 40 us each)\n", text)
        self.assertIn("kernel objects, heap calls, lock waits, refresh asked for: not in this framelog (a build before "
                      "these columns)\n", text)
        self.assertNotIn("kernel objects per frame", text)
        # Not counted at all: the one line says so, and none of the others is there.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,protect_n,protect_ms,sync_wake_n,frame_ms\n11,5,0,0,0,90\n12,1,0,0,0,90\n13,1,0,0,0,90\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("Wine calls per frame (last 1 s, ending 2 s before the end): not counted (VICTORY_WINE_COUNT=1", text)
        self.assertNotIn("kernel objects", text)
        self.assertNotIn("heap calls", text)

    def test_the_columns_the_report_reads_are_the_layers(self):
        here = os.path.dirname(os.path.abspath(__file__))
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "framelog.rs")) as f:
            source = f.read()
        block = re.search(r"pub\(crate\) const COLUMNS: \[&str; (\d+)\] = \[(.*?)^\];", source, re.S | re.M)
        columns = re.findall(r'^\s*"([a-z0-9_]+)",$', block.group(2), re.M)
        self.assertEqual(len(columns), int(block.group(1)))
        read = [f"{name}_{kind}" for name in frames.WINE_CALLS for kind in ("n", "ms")]
        read += [f"{name}_{kind}" for _, name in frames.SYNC_CALLS for kind in ("n", "ms")]
        read += [f"{name}_wait_{kind}" for name in frames.LOCK_WAITS for kind in ("n", "ms")]
        read += ["sync_wait_n", "heap_alloc_n", "heap_free_n", "refresh_asked_mb", "copy_mb"]
        read += list(frames.WAIT_COLUMNS) + list(frames.MEMORY_COLUMNS)
        read += list(frames.SUBMIT_COLUMNS) + list(frames.FINER_COLUMNS) + list(frames.LINE_COLUMNS)
        read += list(frames.STANDIN_COLUMNS) + list(frames.STANDIN_CAUSE_COLUMNS)
        self.assertEqual([name for name in read if name not in columns], [])
        # What was added last is at the end: an older file's columns keep their places.
        self.assertEqual(columns[62], "vram_textures_mb")
        self.assertEqual(columns[63], "sync_wake_n")
        self.assertEqual(columns[78], "refresh_asked_mb")
        self.assertEqual(columns[79], "line_busy_ms")
        self.assertEqual(columns[90], "line_busy_copy_ms")
        # The grey stand-in's, in the order frames.py reads them (standin.rs NAMES).
        self.assertEqual(columns[91:108], list(frames.STANDIN_COLUMNS))
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "standin.rs")) as f:
            standin = f.read()
        names = re.search(r"pub\(crate\) const NAMES: \[&str; 7\] = \[(.*?)\];", standin, re.S).group(1)
        self.assertEqual(tuple(re.findall(r'"([a-z]+)"', names)), frames.STANDIN_REASONS)
        # And by cause, the last columns (standin.rs CAUSE_NAMES; the harness's names are the same).
        self.assertEqual(columns[108:], list(frames.STANDIN_CAUSE_COLUMNS))
        names = re.search(r"pub\(crate\) const CAUSE_NAMES: \[&str; 14\] = \[(.*?)\];", standin, re.S).group(1)
        self.assertEqual(tuple(re.findall(r'"([a-z_]+)"', names)), frames.STANDIN_CAUSES)
        with open(os.path.join(here, "..", "..", "crates", "victory-re", "src", "lib.rs")) as f:
            names = re.search(r"pub const STAND_IN_CAUSES: .*? = \[(.*?)\n\];", f.read(), re.S).group(1)
        self.assertEqual(tuple(re.findall(r'^    \("([a-z_]+)", ', names, re.M)), frames.STANDIN_CAUSES)

    def test_the_submitting_thread_and_the_line_are_reported(self):
        cols = ["at_s", "frames", "frame_ms"] + list(frames.SUBMIT_COLUMNS)
        new = list(frames.FINER_COLUMNS) + list(frames.LINE_COLUMNS)
        def text_of(columns, rows):  # noqa: E306
            lines = [",".join(columns)]
            for at, n_frames, values in rows:
                line = {c: 0 for c in columns}
                line.update(at_s=at, frames=n_frames, frame_ms=37, **values)
                lines.append(",".join(str(line[c]) for c in columns))
            return "\n".join(lines) + "\n"
        split = dict(lock_wait_ms=0.4, plan_ms=1.5, flights_wait_ms=0.2, ask_ms=3.0, ask_finding_ms=1.1, under_flights_ms=0.3,
                     steps_ms=14.0, refresh_ms=6.0, copies_fills_ms=5.5, snapshots_ms=0.8, card_copies_ms=2.2, heaps_ms=3.1,
                     send_ms=1.4, after_send_ms=0.6)
        line = dict(prelude_ms=1.2, walks_ms=0.9, line_busy_ms=34.5, line_busy_direct_ms=30.0, line_busy_compute_ms=4.0,
                    line_busy_copy_ms=0.5, line_unfold_ms=0.2, line_wait_lists_ms=1.7, title_room_ms=0.0,
                    title_present_ms=9.5, thin_calls=52000, thin_ms=180.0)
        noise = {c: 999 for c in frames.SUBMIT_COLUMNS + frames.FINER_COLUMNS + frames.LINE_COLUMNS}
        # The run's last minute: two windows, both the same, so the means are the values; the first and the
        # quitting's are left out.
        rows = [(1, 6, noise), (70, 6, {**split, **line}), (71, 2, {**split, **line}), (72, 1, noise), (73, 1, noise)]
        write(self.dir.name, "play.framelog.csv", text_of(cols + new, rows))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("submitting thread ms per frame (last 2 s, ending 2 s before the end): lock 0.4, plan 1.5, flights 0.2, "
                      "ask 3.0 (finding 1.1), under flights 0.3, steps 14.0 (refreshes 6.0, copies and fills 5.5, preludes 1.2), "
                      "snapshots 0.8, card copies 2.2, heaps 3.1, send 1.4; after send 0.6; walks over the lists' steps 0.9 "
                      "(inside these)\n", text)
        self.assertIn("line of submissions ms per frame (last 2 s, ending 2 s before the end): its thread busy 34.5 (drawing "
                      "30.0, compute 4.0, copy 0.5), taking lists out 0.2, stood for lists being translated 1.7; the title "
                      "waited 0.0 for room, 9.5 at presents; list threads 52000 calls in 180.0 (all threads)\n", text)
        # After the waits line.
        self.assertLess(text.index("ms per frame ("), text.index("submitting thread ms per frame"))
        # A build with the split but not these counters: the split alone, and the line said to be missing.
        write(self.dir.name, "play.framelog.csv", text_of(cols, [(11, 5, split), (12, 1, split), (13, 1, split)]))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("steps 14.0 (refreshes 6.0, copies and fills 5.5), snapshots", text)
        self.assertNotIn("walks over", text)
        self.assertIn("line of submissions: not in this framelog (a build before these columns)\n", text)
        # A build before the split: neither line.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,frame_ms\n11,5,90\n12,1,90\n13,1,90\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertNotIn("submitting thread", text)
        self.assertNotIn("line of submissions", text)

    def test_the_grey_stand_in_is_reported(self):
        cols = ["at_s", "frames", "frame_ms"] + list(frames.STANDIN_COLUMNS)
        def row(at, n_frames, reads, longest, slots):  # noqa: E306
            values = {c: 0 for c in cols}
            values.update(at_s=at, frames=n_frames, frame_ms=37, standin_read_n=sum(reads), standin_longest_ms=longest,
                          standin_slots=sum(slots))
            for why, n in zip(frames.STANDIN_REASONS, reads):
                values[f"standin_read_{why}_n"] = n
            for why, n in zip(frames.STANDIN_REASONS, slots):
                values[f"standin_slots_{why}"] = n
            return ",".join(str(values[c]) for c in cols)
        noise = ([999] * 7, 99999, [999] * 7)
        # The run's last minute: two windows of 6 and 2 frames. Reads a frame are weighted by frames; the
        # longest is the most of either window; the slots are the last window's, not a mean.
        csv_text = "\n".join([
            ",".join(cols), row(1, 6, *noise),
            row(70, 6, [4, 0, 1, 0, 2, 0, 1], 5200, [30, 2, 1, 0, 5, 0, 2]),
            row(71, 2, [0, 0, 1, 0, 6, 0, 1], 900, [10, 0, 0, 0, 1, 0, 0]),
            row(72, 1, *noise), row(73, 1, *noise),
        ]) + "\n"
        write(self.dir.name, "play.framelog.csv", csv_text)
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("the grey stand-in (last 2 s, ending 2 s before the end): 8.0 title slots a frame read through tables "
                      "while they showed it (waits 3.0, away 0.0, room 1.0, upload 0.0, lists 3.0, refused 0.0, stale 1.0); "
                      "the longest a slot had shown it 5200 ms; 11 slots showed it at the span's end (waits 10, away 0, "
                      "room 0, upload 0, lists 1, refused 0, stale 0)\n", text)
        # After the submitting thread's lines.
        write(self.dir.name, "play.framelog.csv", csv_text.replace("at_s,frames,frame_ms,", "at_s,frames,frame_ms,lock_wait_ms,", 1)
              .replace("\n70,", "\n70,0,").replace("\n71,", "\n71,0,").replace("\n1,", "\n1,0,")
              .replace("\n72,", "\n72,0,").replace("\n73,", "\n73,0,"))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertLess(text.index("ms per frame ("), text.index("the grey stand-in ("))
        # A build before these columns: no line.
        write(self.dir.name, "play.framelog.csv", "at_s,frames,frame_ms\n11,5,90\n12,1,90\n13,1,90\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertNotIn("grey stand-in", text)

    def test_stand_ins_are_reported_by_cause(self):
        cols = ["at_s", "frames", "frame_ms"] + list(frames.STANDIN_COLUMNS) + list(frames.STANDIN_CAUSE_COLUMNS)
        def row(at, n_frames, slots, causes):  # noqa: E306
            values = {c: 0 for c in cols}
            values.update(at_s=at, frames=n_frames, frame_ms=37, standin_slots=slots)
            for cause, (n, oldest) in causes.items():
                values[f"standin_cause_{cause}"] = n
                values[f"standin_cause_{cause}_ms"] = oldest
            return ",".join(str(values[c]) for c in cols)
        noise = {cause: (999, 99999) for cause in frames.STANDIN_CAUSES}
        def csv_of(*rows):  # noqa: E306
            return "\n".join([",".join(cols), row(1, 6, 999, noise), *rows, row(73, 1, 999, noise),
                              row(74, 1, 999, noise)]) + "\n"
        # The run's last minute: three windows of 6, 2 and 4 frames. A cause's slots are the mean of the
        # windows, each counted once whatever its frames (a level), with the most of one; its oldest is the
        # most of any window; a cause with no slot at any window's end is not named; in the columns' order.
        write(self.dir.name, "play.framelog.csv", csv_of(
            row(70, 6, 46, dict(queued=(40, 300), unmapped=(6, 5200))),
            row(71, 2, 13, dict(queued=(10, 120), pass_bytes=(3, 64))),
            row(72, 4, 13, dict(queued=(10, 4100), unmapped=(3, 900))),
        ))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("stand-ins by cause (last 3 s, ending 2 s before the end): slots that showed it at a window's end, "
                      "queued 20.0 (most 40, oldest 4100 ms); pass_bytes 1.0 (most 3, oldest 64 ms); "
                      "unmapped 3.0 (most 6, oldest 5200 ms)\n", text)
        # Right after the grey stand-in's line.
        after = text[text.index("the grey stand-in ("):].split("\n")[1]
        self.assertTrue(after.startswith("stand-ins by cause ("), after)
        # Negative control: the frame-weighted mean the per-frame lines use would give queued 25.0.
        self.assertNotIn("queued 25.0", text)
        # A build that does not count them (slots showed it, no cause has one), and a run with none.
        write(self.dir.name, "play.framelog.csv", csv_of(row(70, 6, 46, {}), row(71, 2, 0, {})))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("stand-ins by cause (last 2 s, ending 2 s before the end): not counted (a diagnostics build counts "
                      "them)\n", text)
        write(self.dir.name, "play.framelog.csv", csv_of(row(70, 6, 0, {}), row(71, 2, 0, {})))
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("stand-ins by cause (last 2 s, ending 2 s before the end): no slot showed it at a window's end\n",
                      text)
        # A build before these columns: the grey stand-in's line alone.
        old = ["at_s", "frames", "frame_ms"] + list(frames.STANDIN_COLUMNS)
        write(self.dir.name, "play.framelog.csv",
              "\n".join([",".join(old)] + [",".join(["%d" % at, "5"] + ["1"] * (len(old) - 2)) for at in (11, 12, 13)])
              + "\n")
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("the grey stand-in (", text)
        self.assertNotIn("stand-ins by cause", text)

    def test_ab_turns_are_judged_within_each_cycle(self):
        # VICTORY_AB=10 with two switches: X (bit 1) and Y (bit 2), a cycle of four phases. The first cycle is the
        # title screen (12 draws a frame: left out), then four cycles in the world whose phases drift slower by 2 % a
        # cycle, and a cycle cut off by the quitting. X makes frames 2 % shorter, Y 1 % longer; the drift cancels
        # within each cycle.
        def phase(n, bits, ms, draws):
            on = " ".join(s for k, s in enumerate(["VICTORY_X", "VICTORY_Y"]) if bits >> k & 1)
            return traced("INFO", "victory_gpu::ab", f"A/B phase {n} bits {bits} on [{on}]: 250 frames, mean {ms:.4f} ms, "
                                                    f"median {ms:.1f}, p90 {ms:.1f}, {draws} draws a frame")
        factor = lambda bits: (0.98 if bits & 1 else 1.0) * (1.01 if bits & 2 else 1.0)  # noqa: E731
        lines = ["# VICTORY_AB=10,VICTORY_X,VICTORY_Y"]
        lines += [phase(n, n % 4, 2.0, 12) for n in range(4)]
        for cycle in range(1, 5):
            lines += [phase(4 * cycle + b, b, 36.0 * (1 + 0.02 * cycle) * factor(b), 4100) for b in range(4)]
        lines += [phase(20, 0, 50.0, 4100), phase(21, 1, 20.0, 4100)]
        text = self.run_report(lines)
        self.assertIn("A/B turns (10 s a phase; VICTORY_X VICTORY_Y): 4 full cycles in the world, phases under 1000 draws "
                      "a frame left out\n", text)
        self.assertIn("  VICTORY_X on against off: frame time -2.0 % (sd 0.0 % over 4 cycles; faster in 4 of 4)\n", text)
        self.assertIn("  VICTORY_Y on against off: frame time +1.0 % (sd 0.0 % over 4 cycles; faster in 0 of 4)\n", text)
        # Each combination over the four cycles, frame-weighted: 36 ms times the drift's mean (1.05) times its factor.
        fps = [f"{1000.0 / (36.0 * 1.05 * factor(b)):.2f}" for b in range(4)]
        self.assertIn(f"  combinations: none {fps[0]} fps; VICTORY_X {fps[1]} fps; VICTORY_Y {fps[2]} fps; "
                      f"VICTORY_X+VICTORY_Y {fps[3]} fps\n", text)
        # Without VICTORY_AB, no lines; with too few cycles in the world, it says so.
        self.assertNotIn("A/B turns", self.run_report(lines[1:]))
        short = self.run_report(lines[:9])
        self.assertIn("A/B turns (10 s a phase; VICTORY_X VICTORY_Y): 1 full cycles in the world (too few to say: stay "
                      "longer in the world)", short)

    def test_no_framelog_beside_says_so(self):
        text = self.run_report(["# proton /p/q (GE-Proton10-34), prefix /p/r, console x"])
        self.assertIn("per frame: no framelog beside the log (FRAMES=1 writes it)", text)

    def test_the_launchers_defaults_are_read_from_its_source(self):
        here = os.path.dirname(os.path.abspath(__file__))
        defaults = frames.launcher_defaults(os.path.join(here, "..", "..", "apps", "victory", "src", "play.rs"))
        self.assertGreater(len(defaults), 20)
        self.assertTrue(all(k.startswith("VICTORY_") for k in defaults))
        self.assertEqual(frames.launcher_defaults(os.path.join(self.dir.name, "none.rs")), {})



def clean_env():
    """The environment without the switches a playtest run sets (it refuses one set already)."""
    return {k: v for k, v in os.environ.items()
            if not k.startswith("VICTORY_") and k not in WAIT_SETTINGS and k not in PLAY_CHOICES}


WAIT_SETTINGS = ("WINEFSYNC", "WINEESYNC", "WINENTSYNC")
# play.sh's choices of the picture's size and the upscaler.
PLAY_CHOICES = ("PLAY_RES", "PLAY_DLSS")


FAKE_PLAY = r"""#!/usr/bin/env bash
# play.sh as the test needs it: a log, frame times and a report under the run's name.
set -eu
logs="$VL_HOME/logs"
mkdir -p "$logs"
log="$logs/play-$PLAY_STAMP.log"
{
    echo "# 2026-11-29T08:00:00+00:00 victory-linux play.sh, abc1234 test build"
    env | grep -E '^VICTORY_' | sort | sed 's/^/# /'
} > "$log"
ms=100
[ -n "${VICTORY_MESH_LINK:-}" ] && ms=80
[ -n "${VICTORY_CARD_WINDOWS_MB:-}" ] && ms=50
{
    echo "frame,at_us,frame_us"
    at=0
    for i in $(seq 1 1000); do at=$((at + ms * 1000)); echo "$i,$at,$((ms * 1000))"; done
} > "$logs/play-$PLAY_STAMP.frametime.csv"
python3 "$FRAMES_PY" report "$log" > "$logs/play-$PLAY_STAMP.report.txt"
[ -z "${VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED:-}" ] || exit 3
"""


class Playtest(unittest.TestCase):
    def test_the_runs_go_one_switch_each_and_end_in_one_file(self):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        script = os.path.join(here, "..", "linux", "playtest.sh")
        with tempfile.TemporaryDirectory() as d:
            fake = write(d, "play.sh", FAKE_PLAY)
            os.chmod(fake, 0o755)
            env = clean_env()
            env.update(PLAY_SH=fake, VL_HOME=d, FRAMES_PY=os.path.join(here, "frames.py"))
            done = subprocess.run(
                ["bash", script, "meshlink", "refusing"], env=env, stdin=subprocess.DEVNULL,
                capture_output=True, text=True, timeout=120,
            )
            self.assertEqual(done.returncode, 0, done.stderr)
            outs = [f for f in os.listdir(os.path.join(d, "logs")) if f.startswith("playtest-") and f.endswith(".txt")]
            self.assertEqual(len(outs), 1)
            with open(os.path.join(d, "logs", outs[0])) as f:
                text = f.read()
        self.assertIn("playtest ", text)
        self.assertIn(": base meshlink refusing", text)
        sections = text.split("\n== ")[1:]
        self.assertEqual([s.split(" ", 1)[0] for s in sections], ["base", "meshlink", "refusing"])
        base, mesh, refusing = sections
        self.assertIn("VICTORY_ADVISOR_FIRST=0", base)
        # The address-space walk is left out of play by play.sh since session H, so the report counts it
        # as a default (playtest.sh still sets it for every run).
        self.assertIn("switches beyond the defaults: VICTORY_ADVISOR_FIRST=0\n", base)
        self.assertNotIn("VICTORY_MESH_LINK", base)
        self.assertIn("VICTORY_MESH_LINK=1", mesh)
        self.assertNotIn("VICTORY_PIPELINE_PIECES", mesh)
        self.assertIn("VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1", refusing)
        self.assertNotIn("VICTORY_MESH_LINK", refusing)
        # A run that ended badly is said so, and the session goes on.
        self.assertIn("refusing (VICTORY_PIPELINE_PIECES=1 VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1), exit 3", text)
        # Each run against the baseline, over the last 60 s of each: 100 ms a frame there, 80 with the mesh link.
        self.assertIn("frame times against base (frames.py compare, the last 60 s of each, ending 2 s before its end)", mesh)
        self.assertIn("-20.0%", mesh)

    def test_a_run_is_compared_with_the_run_its_row_names(self):
        # Against the baseline unless its row names another run; "-": not timed. No row of the table names
        # another run now, so that part is tried on a copy of the script whose cardwindows row names before.
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        real = os.path.join(here, "..", "linux", "playtest.sh")

        def session(script, *runs):
            with tempfile.TemporaryDirectory() as d:
                fake = write(d, "play.sh", FAKE_PLAY)
                os.chmod(fake, 0o755)
                env = clean_env()
                env.update(PLAY_SH=fake, VL_HOME=d, FRAMES_PY=os.path.join(here, "frames.py"))
                done = subprocess.run(["bash", script, *runs], env=env, stdin=subprocess.DEVNULL,
                                      capture_output=True, text=True, timeout=120)
                self.assertEqual(done.returncode, 0, done.stderr)
                out = [f for f in os.listdir(os.path.join(d, "logs")) if f.startswith("playtest-") and f.endswith(".txt")]
                with open(os.path.join(d, "logs", out[0])) as f:
                    return {s.split(" ", 1)[0]: s for s in f.read().split("\n== ")[1:]}

        runs = session(real, "before", "writecheck", "base2", "gputiming", "cardwindows")
        self.assertEqual(list(runs), ["base", "before", "writecheck", "base2", "gputiming", "cardwindows"])
        for name in ("before", "base2", "cardwindows"):
            self.assertIn("frame times against base ", runs[name], name)
        # 100 ms a frame in the baseline, 50 with the windows on the card.
        self.assertIn("-50.0%", runs["cardwindows"])
        for name in ("writecheck", "gputiming"):
            self.assertIn("frame times: not compared (this run is not timed)", runs[name], name)
            self.assertNotIn("frames.py compare", runs[name], name)
        self.assertIn("VICTORY_UPCOPY_CHECK=1", runs["writecheck"])
        with tempfile.TemporaryDirectory() as tree:
            os.makedirs(os.path.join(tree, "scripts", "linux"))
            os.symlink(here, os.path.join(tree, "scripts", "bench"))
            with open(real) as f:
                text = f.read()
            row = next(line for line in text.splitlines() if line.startswith("cardwindows|"))
            copy = write(os.path.join(tree, "scripts", "linux"), "playtest.sh", text.replace(row, row + "|before"))
            runs = session(copy, "before", "cardwindows")
            self.assertIn("frame times against before ", runs["cardwindows"])
            self.assertIn("-50.0%", runs["cardwindows"])
            alone = session(copy, "cardwindows")
            self.assertIn("frame times: not compared (no before run before it in this session)", alone["cardwindows"])

    def test_a_switch_set_already_stops_the_session(self):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        script = os.path.join(here, "..", "linux", "playtest.sh")
        env = dict(os.environ, VICTORY_MESH_LINK="1")
        done = subprocess.run(["bash", script, "--dry-run"], env=env, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 2)
        self.assertIn("VICTORY_MESH_LINK is set", done.stderr)

    def test_a_runs_switch_wins_over_the_launchers_own_value(self):
        # VICTORY_INDIRECT_BATCH is one of the launcher's settings (2): the batch1 run's 1 goes
        # through play.sh, which only fills in what is unset, and the baseline keeps the 2.
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        script = os.path.join(here, "..", "linux", "playtest.sh")
        self.assertEqual(frames.launcher_defaults(
            os.path.join(here, "..", "..", "apps", "victory", "src", "play.rs")).get("VICTORY_INDIRECT_BATCH"), "2")
        with tempfile.TemporaryDirectory() as d:
            env = clean_env()
            env.update(VL_HOME=d, PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"))
            done = subprocess.run(["bash", script, "--dry-run", "batch1"], env=env, stdin=subprocess.DEVNULL,
                                  capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 0, done.stderr)
        base, batch1 = done.stdout.split("\n== run ")[1:]
        self.assertIn("VICTORY_INDIRECT_BATCH=2", base)
        self.assertIn("VICTORY_INDIRECT_BATCH=1", batch1)
        self.assertNotIn("VICTORY_INDIRECT_BATCH=2", batch1)

    def test_every_run_hands_play_sh_its_own_switches_and_no_others(self):
        # All the table's runs at once, through the real play.sh --dry-run: each run's section
        # holds its switches, and no other run's that the launcher does not set to that value.
        import re
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        script = os.path.join(here, "..", "linux", "playtest.sh")
        defaults = frames.launcher_defaults(os.path.join(here, "..", "..", "apps", "victory", "src", "play.rs"))
        listed = subprocess.run(["bash", script, "--list"], capture_output=True, text=True, timeout=60).stdout
        rows = listed.splitlines()
        runs = {}
        defaults_listed = []
        second_listed = []
        for head, switches in zip(rows[0::2], rows[1::2]):
            name = head.split()[0]
            runs[name] = [] if switches.strip() == "(no switch)" else switches.split()
            if head.split()[1] == "default":
                defaults_listed.append(name)
            if head.split()[1] == "second":
                second_listed.append(name)
        self.assertEqual(list(runs)[0], "base")
        for name in ("batch1", "picked", "rtresolve"):
            self.assertIn(name, defaults_listed)
        self.assertEqual(runs["batch1"], ["VICTORY_INDIRECT_BATCH=1"])
        self.assertEqual(runs["picked"], ["VICTORY_PICKED_WRITES=1"])
        self.assertEqual(runs["rtresolve"], ["VICTORY_RT_RESOLVE=1"])
        # Wine's fast waits, the host's mmap and the kernel noting writes are play.sh's defaults since 2026-12-01:
        # their runs are gone, and one run turns them all off again.
        for name in ("fastsync", "gpuonly", "winemap", "writetrack"):
            self.assertNotIn(name, runs)
        self.assertEqual(runs["before"], ["VICTORY_GPU_ONLY=0", "VICTORY_WINE_MAP=0", "VICTORY_WRITE_TRACK=off",
                                          "VICTORY_WINDOWS_BAR_MB=0", "VICTORY_ALIAS_TARGETS=1", "WINEFSYNC=0",
                                          "WINEESYNC=0", "WINENTSYNC=0", "VICTORY_ALIAS_CAST=0",
                                          "VICTORY_ALIAS_DIRECT=0", "VICTORY_PAIRED_FOR=", "VICTORY_HEAP=",
                                          "VICTORY_FRAME_INTERVAL_US=33333", "VICTORY_CONSTANTS_ONCE=0",
                                          "VICTORY_TWIN_BIAS=0", "VICTORY_HOST_FLOAT=0", "VICTORY_DIGEST_AES=0",
                                          "VICTORY_INDIRECT_WIDE_NV=0"])
        linux = frames.linux_defaults(os.path.join(here, "..", "linux", "play.sh"))
        for switch in runs["before"][:4] + runs["before"][8:]:
            key, value = switch.split("=", 1)
            self.assertIn(key, linux)
            self.assertNotEqual(linux[key], value)
        # Session G's winners (2026-12-01, the owner's rule: a switch that wins a run with the picture fine
        # becomes the default): play.sh's defaults since, each run gone, and one run that turns each off again.
        session_g = (("VICTORY_ALIAS_CAST", "1", "aliascast", "aliascast0", "0"),
                     ("VICTORY_ALIAS_DIRECT", "1", "aliasdirect", "aliasdirect0", "0"),
                     ("VICTORY_PAIRED_FOR", "71883e40620a567a,34992f2b65a789a5", "ssrpaired", "unpaired", ""),
                     ("VICTORY_HEAP", "mi", "heapmi", "heapsys", ""),
                     # No frame cap for every test from session H on (the owner's choice), as the Windows
                     # launcher's --fps 1000 sets: cap30 puts the title's 30 back.
                     ("VICTORY_FRAME_INTERVAL_US", "1000", "nocap", "cap30", "33333"))
        # Session H's winners (2026-12-02; the rule as amended that day: a switch wins only if it beats both the
        # base before it and the base2 after it, the picture fine): the same, each run turned into its undo.
        session_h = (("VICTORY_CONSTANTS_ONCE", "1", "constonce", "constonce0", "0"),
                     ("VICTORY_TWIN_BIAS", "1", "twinbias", "twinbias0", "0"),
                     ("VICTORY_HOST_FLOAT", "1", "hostfloat", "hostfloat0", "0"),
                     ("VICTORY_DIGEST_AES", "1", "digestaes", "digestaes0", "0"))
        # Session I's winner (2026-12-02, the same rule): wide indirect dispatches on NVIDIA, the bottom of the
        # picture clean.
        session_i_won = (("VICTORY_INDIRECT_WIDE_NV", "1", "widenv", "widenv0", "0"),)
        for key, value, gone, undo, off in session_g + session_h + session_i_won:
            self.assertEqual(linux[key], value, key)
            self.assertNotIn(gone, runs)
            self.assertEqual(runs[undo], [f"{key}={off}"], undo)
            self.assertNotIn(undo, defaults_listed)
            self.assertNotIn(undo, second_listed)
            self.assertNotEqual(off, value)
        # TuxBox review 2026-12-01: a DirectStorage write makes the texture slots under it due only when asked
        # (bit 2 of VICTORY_PAGE_WRITES; "1" is bits 1 and 2): one run for the stale and stand-in textures.
        self.assertEqual(runs["pageslots"], ["VICTORY_PAGE_WRITES=1"])
        # The fork review of 2026-12-02: two runs with no code, read by the layer, neither by default.
        self.assertEqual(runs["libsamplers"], ["VICTORY_LIBRARY_STATIC_SAMPLERS=1"])
        self.assertEqual(runs["thin3"], ["VICTORY_THIN_THREADS=3"])
        for name, path, read in (("libsamplers", ("pipeline", "library.rs"), '"VICTORY_LIBRARY_STATIC_SAMPLERS"'),
                                 ("thin3", ("list", "thin.rs"), '"VICTORY_THIN_THREADS"')):
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
            with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", *path)) as f:
                self.assertIn(read, f.read(), name)
        # No core file of the title's 20 GB process when it crashes.
        with open(os.path.join(here, "..", "linux", "play.sh")) as f:
            self.assertIn("\nulimit -c 0 2>/dev/null || true\n", f.read())
        self.assertNotIn("pageslots", defaults_listed)
        self.assertNotIn("pageslots", second_listed)
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "watch.rs")) as f:
            self.assertIn('Ok("1") => 3,', f.read())
        # Whether the card waits for the bus or for pixels, on the defaults; none in the default list.
        self.assertEqual(runs["cardwindows"], ["VICTORY_CARD_WINDOWS_MB=4096"])
        self.assertEqual(runs["native1440"], ["VICTORY_NATIVE_1440P=1"])
        # The render size and the upscaler at the 3840x2160 output (2026-12-04): the scene at the output's own
        # size with no DLSS, and DLSS quality, balanced and performance, through play.sh's own choices
        # (PLAY_RES, PLAY_DLSS). None by default: a default changes only after a playtest.
        self.assertEqual(runs["4knative"], ["PLAY_RES=4k", "PLAY_DLSS=off", "VICTORY_SCENE_NATIVE=1"])
        self.assertEqual(runs["4kdlssq"], ["PLAY_RES=4k", "PLAY_DLSS=quality"])
        self.assertEqual(runs["4kdlssb"], ["PLAY_RES=4k", "PLAY_DLSS=balanced"])
        self.assertEqual(runs["4kdlssp"], ["PLAY_RES=4k", "PLAY_DLSS=performance"])
        for name in ("4knative", "4kdlssq", "4kdlssb", "4kdlssp"):
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
        with open(os.path.join(here, "..", "..", "apps", "victory", "src", "run.rs")) as f:
            self.assertIn('std::env::var("VICTORY_SCENE_NATIVE").as_deref() == Ok("1")', f.read())
        self.assertNotIn("VICTORY_SCENE_NATIVE", linux)
        # Windows in card memory through the resizable BAR won session D (+23 %): play.sh's default since,
        # its run gone, and one run that puts them back in the PC's memory.
        self.assertEqual(linux["VICTORY_WINDOWS_BAR_MB"], "6144")
        self.assertNotIn("windowsbar", runs)
        self.assertEqual(runs["nobar"], ["VICTORY_WINDOWS_BAR_MB=0"])
        # Short-lived targets in memory of their own cleared the coloured strips in session E, and took a
        # 16 GB card's world entry over its texture budget (confirmations/025): the layer decides by the card's
        # memory, play.sh sets nothing, and one run each way chooses (the before run shares them, as before).
        self.assertNotIn("VICTORY_ALIAS_TARGETS", linux)
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "alias_rt.rs")) as f:
            alias_rt = f.read()
        self.assertIn("const OWN_MEMORY_ABOVE: u64 = 20 << 30;", alias_rt)
        self.assertIn("None => card == 0 || card <= OWN_MEMORY_ABOVE,", alias_rt)
        self.assertNotIn("pairedalias0", runs)
        self.assertEqual(runs["alias1"], ["VICTORY_ALIAS_TARGETS=1"])
        self.assertEqual(runs["alias0"], ["VICTORY_ALIAS_TARGETS=0"])
        self.assertIn("VICTORY_ALIAS_TARGETS=1", runs["before"])
        # The most the alias copies can cost: none made (the picture goes wrong on purpose); a runtime switch.
        self.assertEqual(runs["aliascopy0"], ["VICTORY_ALIAS_COPY=0"])
        # The fork batch of 2026-12-01: one switch each, none in the default or second lists.
        batch = {
            "ownstamps": ["VICTORY_OWN_STAMPS=1"], "lazytwins": ["VICTORY_LAZY_TWINS=1"],
            "awaited0": ["VICTORY_PIPELINE_AWAITED=0"], "refusedkeep": ["VICTORY_REFUSED_KEEP=1"],
            "guardbatch": ["VICTORY_GUARD_BATCH=1"], "takeblocks": ["VICTORY_TAKE_BLOCKS=1"],
            "widenested": ["VICTORY_WIDE_NESTED=1"], "hashbackoff": ["VICTORY_TEXTURE_HASH_BACKOFF=1"],
            "rangememo": ["VICTORY_RANGE_MEMO=1"], "library0": ["VICTORY_LIBRARY=0"],
            "digestaes0": ["VICTORY_DIGEST_AES=0"],
            "cardall": ["VICTORY_CARD_ALL=1"], "waterlight0": ["VICTORY_WATER_LIGHT=0"],
            "hostfloat0": ["VICTORY_HOST_FLOAT=0"], "floatshort": ["VICTORY_MINMAX_NONZERO=1", "VICTORY_MED3_CLAMP=1"],
            "shadowlit": ["VICTORY_SHADOW_RAYS_LIT=1"], "fenceglobal0": ["VICTORY_UAV_FENCE_GLOBAL=0"],
            "twinbias0": ["VICTORY_TWIN_BIAS=0"], "constonce0": ["VICTORY_CONSTANTS_ONCE=0"],
        }
        for name, switches in batch.items():
            self.assertEqual(runs[name], switches, name)
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
        # Each switch is read by the layer: a row naming a switch nothing reads measures nothing.
        sources = ""
        for root in ("crates", "apps"):
            for dirpath, _, files in os.walk(os.path.join(here, "..", "..", root)):
                for f in files:
                    if f.endswith(".rs"):
                        with open(os.path.join(dirpath, f), encoding="utf-8", errors="replace") as fh:
                            sources += fh.read()
        for switches in batch.values():
            for switch in switches:
                key = switch.split("=", 1)[0]
                self.assertIn(f'"{key}"', sources, key)
        # Session I (the fork review of 2026-12-02): the stand-in fixes are on in the code, each with a run that
        # turns it off; the other switches are off, each with a run that turns it on. Each is read by the layer.
        session_i = {"noticerev0": ["VICTORY_NOTICE_REVISIT=0"], "noticeheap0": ["VICTORY_NOTICE_PER_HEAP=0"],
                     "texlook0": ["VICTORY_TEXTURE_LOOK_MS=0"], "texretry0": ["VICTORY_TEXTURE_RETRY=0"],
                     "opaquegrey": ["VICTORY_STANDIN_OPAQUE=1"],
                     "planes": ["VICTORY_PLANE_LOCKLESS=1"], "smallcopy": ["VICTORY_SMALL_COPY=1"],
                     "noquery": ["VICTORY_FAULT_NO_QUERY=1"], "pageask": ["VICTORY_PAGE_ASK=1"]}
        # Session I's second part: switches turned on and off inside one run (VICTORY_AB, ab.rs; each read through
        # asked_for!, which turns with it), and the pipeline wait of XLauncher's settings.
        session_i.update({
            "abfaults": ["VICTORY_AB=10,VICTORY_FAULT_NO_QUERY,VICTORY_PAGE_ASK"],
            "abcopy": ["VICTORY_AB=10,VICTORY_SMALL_COPY,VICTORY_RANGE_MEMO"],
            "abguards": ["VICTORY_AB=10,VICTORY_GUARD_BATCH,VICTORY_REFUSED_KEEP"],
            "abconst": ["VICTORY_AB=10,VICTORY_CONSTANTS_ONCE"],
            "pipewait": ["VICTORY_PIPELINE_WAIT_MS=10000"],
        })
        # The ReVIctory review of 2026-12-02: glass given the screen-space reflection pre-pass (the loader's patch).
        session_i.update({"glassssr": ["VICTORY_GLASS_SSR=1"]})
        # And the heap timing fixes, on in the code (each read through toggled!, which VICTORY_AB turns): a run
        # that turns each off, and one that turns both inside a run.
        session_i.update({
            "sweepfirst0": ["VICTORY_SWEEP_FIRST=0"], "texatonce0": ["VICTORY_TEXTURES_AT_ONCE=0"],
            "abheap": ["VICTORY_AB=10,VICTORY_SWEEP_FIRST,VICTORY_TEXTURES_AT_ONCE"],
        })
        # The picture session of 2026-12-04: the texture pool off, for whether miscoloured or garbled textures
        # are the pool's (on in the code, set by nothing in play.sh).
        session_i.update({"pool0": ["VICTORY_TEXTURE_POOL=0"]})
        for turned in runs["abheap"][0].split("=", 1)[1].split(",")[1:]:
            self.assertIn(f'toggled!("{turned}")', sources, turned)
        for name in ("abfaults", "abcopy", "abguards", "abconst"):
            for turned in runs[name][0].split("=", 1)[1].split(",")[1:]:
                self.assertIn(f'asked_for!("{turned}")', sources, name)
        for name, switches in session_i.items():
            self.assertEqual(runs[name], switches, name)
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
            key = switches[0].split("=", 1)[0]
            self.assertIn(f'"{key}"', sources, name)
            self.assertNotIn(key, linux, "set in the code, not by play.sh")
        # The translator's switches among them are in the shader key: each run translates again.
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "shader_cache.rs")) as f:
            keyed = re.search(r"const KEYED: \[&str; \d+\] = \[(.*?)\];", f.read(), re.S).group(1)
        # hostfloat0's second start, on the translations its first start made: the one to judge it by.
        self.assertEqual(runs["hostfloat02"], runs["hostfloat0"])
        self.assertNotIn("hostfloat02", defaults_listed)
        self.assertNotIn("hostfloat2", runs)
        # The translator batch of 2026-12-02 (VIctory-RTX3070-8GB a0f6abf, 39785ac): two fixes on in the code, each
        # with a run that undoes it; both in the shader key, set by nothing in play.sh.
        translator = {"notrips": ["VICTORY_LOOP_TRIPS=0"], "cubearr0": ["VICTORY_CUBE_ARRAYS=0"]}
        for name, switches in translator.items():
            self.assertEqual(runs[name], switches, name)
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
            key = switches[0].split("=", 1)[0]
            self.assertIn(f'"{key}"', keyed, name)
            self.assertNotIn(key, linux, "on in the code, not set by play.sh")
        for name in ("hostfloat0", "floatshort", "shadowlit", "fenceglobal0", "twinbias0"):
            for switch in batch[name]:
                self.assertIn(f'"{switch.split("=", 1)[0]}"', keyed, name)
        # VICTORY_BIG_DIRECT acts in release builds only (bigalloc.rs); the session's build is the diag one.
        self.assertNotIn("bigdirect", defaults_listed)
        # VICTORY_HEAP=mi acts only in a build with mimalloc linked in (heap.rs): play.sh asks for it since
        # session G; set but empty, the system's heap, with no warning (heap.rs line()).
        self.assertEqual(runs["heapsys"], ["VICTORY_HEAP="])
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "heap.rs")) as f:
            self.assertIn('Some(value) if !value.is_empty() => (true,', f.read())
        # rtresolve builds ~1,000 more pipelines on its first run: last of the default list.
        self.assertEqual(defaults_listed[-1], "rtresolve")
        # The second session: switches that exist, one run each, none in the default list.
        # (askgap512 and askgap2048 are out: the join gap was measured at 512 KiB and 32 MiB, and both lose.)
        self.assertEqual(second_listed, ["filltitle", "placedfills", "placedreads", "storebeside", "relay0", "askfirst",
                                         "tabledlevels", "samplemask0"])
        self.assertEqual(runs["relay0"], ["VICTORY_RELAY_COPY=0"])
        self.assertEqual(defaults.get("VICTORY_RELAY_COPY"), "1", "relay0 is the launcher's value turned off")
        self.assertNotIn("askgap512", runs)
        self.assertEqual(runs["writecheck"], ["VICTORY_UPCOPY_CHECK=1"])
        self.assertEqual(runs["base2"], [])
        for name in ("writecheck", "base2", "before", "cardspans", "gputiming", "cardwindows", "nobar", "alias1",
                     "aliascopy0", "native1440"):
            self.assertNotIn(name, defaults_listed)
        # The card's own time: its stamps (light), and every command timed (slow, so not timed itself).
        self.assertEqual(runs["cardspans"], ["VICTORY_CARD_SPANS=1"])
        self.assertEqual(runs["gputiming"], ["VICTORY_GPU_TIMING=1", "VICTORY_D3D12_DRED=1"])
        # The picture runs for the coloured strips: the scrub off (the launcher's 1 turned off), its two
        # corrected forms, and the reflections' miss program run; none by default.
        self.assertEqual(defaults.get("VICTORY_NAN_SCRUB"), "1", "nanscrub0 is the launcher's value turned off")
        self.assertEqual(runs["nanscrub0"], ["VICTORY_NAN_SCRUB=0"])
        self.assertEqual(runs["scrubbits"], ["VICTORY_NAN_SCRUB_BITS=1"])
        self.assertEqual(runs["scrubinf"], ["VICTORY_NAN_SCRUB_INF=1"])
        self.assertEqual(runs["raymisskeep"], ["VICTORY_RAYMISS_KEEP=1"])
        for name in ("nanscrub0", "scrubbits", "scrubinf", "raymisskeep"):
            self.assertNotIn(name, defaults_listed)
            self.assertNotIn(name, second_listed)
        # The bisect of the refused reflection programs: each run gives one of them the wave-wide form again
        # and keeps the translator's others without it, as its default list has them. 7168dd78 has the
        # wave-wide form since 11-30 (it broke nothing): no longer on the list, and its run is gone.
        with open(os.path.join(here, "..", "..", "crates", "victory-shader", "src", "emit", "lower.rs")) as f:
            block = re.search(r"const WIDE_SKIP_DEFAULT: \[&str; (\d+)\] = \[(.*?)\];", f.read(), re.S)
        listed = re.findall(r'"([0-9a-f]{16})"', block.group(2))
        self.assertEqual(len(listed), int(block.group(1)))
        self.assertNotIn("7168dd781ca7efb9", listed)
        self.assertNotIn("wide7168d", runs)
        for name, program in (("wide71883", "71883e40620a567a"), ("wide34992", "34992f2b65a789a5")):
            self.assertIn(program, listed)
            # The paired form comes before the wave-wide one, and play.sh pairs the two since session G:
            # the bisect runs name none, so the wave-wide form is what they measure.
            switch, paired = runs[name]
            self.assertEqual(paired, "VICTORY_PAIRED_FOR=")
            key, value = switch.split("=", 1)
            self.assertEqual(key, "VICTORY_WAVE_WIDE_FALLBACK_SKIP")
            self.assertEqual(value.split(","), [h for h in listed if h != program], name)
            self.assertNotIn(name, defaults_listed)
        # The two of them the wave-wide form breaks, in the paired form: named by the switch the
        # translator reads, the skip list left as it is (the paired form comes before the wave-wide one).
        # The two of them the wave-wide form breaks, in the paired form: play.sh names them since session G,
        # by the switch the translator reads, the skip list left as it is (the paired form comes first).
        value = linux["VICTORY_PAIRED_FOR"]
        self.assertEqual(value.split(","), ["71883e40620a567a", "34992f2b65a789a5"])
        self.assertTrue(all(h in listed for h in value.split(",")))
        with open(os.path.join(here, "..", "..", "crates", "victory-shader", "src", "emit", "lower.rs")) as f:
            lower = f.read()
        self.assertIn('std::env::var("VICTORY_PAIRED_FOR")', lower)
        # Set but empty, it names no program and warns of none (parse_paired_for drops empty names).
        self.assertIn(".filter(|h| !h.is_empty())", lower)
        # On the paired default, the ray-miss program run is raymisskeep's switch alone: pairedmiss is gone.
        self.assertNotIn("pairedmiss", runs)
        # REFLECTIONS-INPUTS-PLAN.md's run without code: the estimate over the miss's sky light, with the miss
        # program run, on the paired default's translations (runtime switches only).
        self.assertEqual(runs["pairedest"], runs["raymisskeep"] + ["VICTORY_AMBIENT_SPECULAR=1",
                                                                   "VICTORY_AMBIENT_SPECULAR_BOUND=1"])
        self.assertNotIn("pairedest", defaults_listed)
        self.assertNotIn("pairedest", second_listed)
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "shader_cache.rs")) as f:
            keyed = re.search(r"const KEYED: \[&str; \d+\] = \[(.*?)\];", f.read(), re.S).group(1)
        for switch in ("VICTORY_RAYMISS_KEEP", "VICTORY_AMBIENT_SPECULAR", "VICTORY_AMBIENT_SPECULAR_BOUND",
                       "VICTORY_ALIAS_TARGETS", "VICTORY_ALIAS_COPY"):
            self.assertNotIn(f'"{switch}"', keyed, "a runtime switch: no new translation")
        self.assertEqual(runs["samplemask0"], ["VICTORY_SAMPLE_MASK=0"])
        with tempfile.TemporaryDirectory() as d:
            env = clean_env()
            env.update(VL_HOME=d, PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"))
            done = subprocess.run(["bash", script, "--dry-run", *[n for n in runs if n != "base"]], env=env,
                                  stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, 0, done.stderr)
        sections = done.stdout.split("\n== run ")[1:]
        self.assertEqual([s.split(": ", 1)[1].split(":", 1)[0] for s in sections], list(runs))
        every = {sw for switches in runs.values() for sw in switches}
        for (name, own), text in zip(runs.items(), sections):
            # The diag build's walk of the address space is left out of every measured run.
            self.assertRegex(text, re.compile("^VICTORY_MEMORY_MAP=0$", re.M), name)
            for sw in own:
                self.assertRegex(text, re.compile("^" + re.escape(sw) + "$", re.M), name)
            for sw in every - set(own):
                key, value = sw.split("=", 1)
                if defaults.get(key) == value:
                    continue
                self.assertNotRegex(text, re.compile("^" + re.escape(sw) + "$", re.M), name)


    def test_second_runs_the_baseline_then_the_second_sessions_runs(self):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        script = os.path.join(here, "..", "linux", "playtest.sh")
        with tempfile.TemporaryDirectory() as d:
            env = clean_env()
            env.update(VL_HOME=d, PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"))
            done = subprocess.run(["bash", script, "--dry-run", "--second"], env=env, stdin=subprocess.DEVNULL,
                                  capture_output=True, text=True, timeout=120)
            named = subprocess.run(["bash", script, "--dry-run", "--second", "batch1"], env=env,
                                   stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, 0, done.stderr)
        names = [s.split(": ", 1)[1].split(":", 1)[0] for s in done.stdout.split("\n== run ")[1:]]
        self.assertEqual(names, ["base", "filltitle", "placedfills", "placedreads", "storebeside", "relay0", "askfirst",
                                 "tabledlevels", "samplemask0"])
        # A run named beside --second goes first, then the second session's.
        names = [s.split(": ", 1)[1].split(":", 1)[0] for s in named.stdout.split("\n== run ")[1:]]
        self.assertEqual(names[:3], ["base", "batch1", "filltitle"])
        self.assertEqual(len(names), 10)


FAKE_TOOL = r"""#!/usr/bin/env bash
# A Proton tool as the test needs it: says how it was called, and with which of Wine's waits.
echo "$(basename "$0") $* fsync=${WINEFSYNC:-} esync=${WINEESYNC:-} ntsync=${WINENTSYNC:-}" >> "$CALLS"
# A title that works, as Proton runs it (session I, GE-Proton11-15): start.exe holds the command line and waits;
# the title's own process holds it too, is named after its first thread ("main"), and keeps one core busy for
# BUSY_S seconds. Neither is named as the exe.
if [ "$(basename "$0")" = wine ] && [ -n "${BUSY:-}" ]; then
    exec "$BUSY" -c "import subprocess, sys
open('/proc/self/comm', 'w').write('start.exe')
title = '''import time
open('/proc/self/comm', 'w').write('main')
t = time.time()
while time.time() - t < ${BUSY_S:-1}: pass'''
sys.exit(subprocess.call([sys.executable, '-c', title] + sys.argv[1:]))" "$@"
fi
# The run's end, when the test asks for one that ends badly.
exit "${EXIT:-0}"
"""


class PlaySh(unittest.TestCase):
    def run_play(self, d, expect=0, system32=(), **extra):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        proton = os.path.join(d, "proton")
        os.makedirs(os.path.join(proton, "files", "bin"))
        for tool in ("wine", "wineserver"):
            os.chmod(write(os.path.join(proton, "files", "bin"), tool, FAKE_TOOL), 0o755)
        write(proton, "version", "1 GE-Proton-test\n")
        exe = write(d, "victory.exe", "")
        game = write(d, "game.exe", "")
        prefix = os.path.join(d, "prefix")
        os.makedirs(os.path.join(prefix, "pfx"))  # made already: no Proton launcher run
        if system32:  # what Proton put into the prefix's system32 (empty stand-ins)
            os.makedirs(os.path.join(prefix, "pfx", "drive_c", "windows", "system32"))
            for name in system32:
                write(os.path.join(prefix, "pfx", "drive_c", "windows", "system32"), name, "")
        calls = os.path.join(d, "calls.txt")
        env = clean_env()
        env.update(PROTON=proton, GAME_EXE=game, VICTORY_EXE=exe, PREFIX=prefix, VL_HOME=os.path.join(d, "vl"),
                   NET="1", CALLS=calls, PLAY_STAMP="t", **extra)
        done = subprocess.run(["bash", os.path.join(here, "..", "linux", "play.sh")], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, expect, done.stderr)
        with open(calls) as f:
            return f.read().splitlines(), os.path.join(d, "vl", "logs")

    def test_each_run_starts_its_own_wineserver_before_wine(self):
        # A server up from a run with other wait settings would end the title (Wine: "Server is running
        # with WINEFSYNC but this process is not"): it is ended, and waited for, before wine starts.
        with tempfile.TemporaryDirectory() as d:
            calls, _ = self.run_play(d)
        self.assertEqual([c.split(" ")[:2] for c in calls], [["wineserver", "-k"], ["wineserver", "-w"], ["wine", d + "/victory.exe"]])
        self.assertIn(" run Z:", calls[2])
        # Wine's fast waits, on by default since 2026-12-01 (the wineserver is ended with them set too).
        self.assertTrue(calls[2].endswith("fsync=1 esync=1 ntsync=1"), calls[2])

    def test_wines_wait_settings_reach_wine_and_the_report(self):
        with tempfile.TemporaryDirectory() as d:
            calls, logs = self.run_play(d, WINEFSYNC="1", WINEESYNC="1", WINENTSYNC="1")
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                report = f.read()
        self.assertTrue(calls[-1].endswith("fsync=1 esync=1 ntsync=1"), calls[-1])
        self.assertIn("wine wait settings: WINEESYNC=1 WINEFSYNC=1 WINENTSYNC=1", report)

    def test_a_run_that_ends_badly_still_has_its_report_and_status(self):
        # set -o pipefail ended the script at the run's pipe before the report was written; now the
        # report is there and the script ends with the run's status.
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d, expect=3, EXIT="3")
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                report = f.read()
        self.assertIn("victory run report", report)

    def test_the_threads_processor_time_is_read_from_outside_and_reported(self):
        # FRAMES=1: every thread of the process that runs `victory.exe run`, read from /proc while it runs. Here
        # a stand-in keeps one core busy for 3.5 s, read every 0.2 s: its time is in the threads file and in the
        # report's line (the span ends 2 s before its last sample). It is found by its command line, as Wine
        # names it "main", and start.exe beside it, with the same command line, is not taken for it.
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d, FRAMES="1", BUSY=sys.executable, BUSY_S="3.5", VL_THREADS_EVERY="0.2")
            path = os.path.join(logs, "play-t.threads.csv")
            hz, rows = frames.read_threads(path)
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                report = f.read()
            # The sampler ends with the run: nothing is added after it.
            size = os.path.getsize(path)
            time.sleep(0.6)
            self.assertEqual(os.path.getsize(path), size)
        taken = [r for r in rows if r[1] == "title"]
        title = [r for r in taken if r[3] == "main"]
        self.assertGreater(hz, 0)
        self.assertGreater(len({r[0] for r in title}), 5, rows[:5])
        # Before the title's process is there, the launcher may be taken for a sample (it holds the command line
        # before it names itself start.exe); never start.exe, and never after the title is found.
        self.assertTrue(all(r[3] != "start.exe" and r[0] < title[0][0] for r in taken if r[3] != "main"), taken[:3])
        ticks = [r[4] for r in title]
        self.assertEqual(ticks, sorted(ticks))
        self.assertGreater(ticks[-1] - ticks[0], hz)  # over a second of one core
        line = next(x for x in report.splitlines() if x.startswith("processor by thread"))
        share = float(re.search(r"\): main (\d+)", line).group(1))
        self.assertGreater(share, 30, line)

    def test_the_threads_cpus_clocks_and_temperature_come_from_sys(self):
        # VL_SYS stands for /sys: two L3s over this machine's CPUs, a clock for each, and k10temp. The rows name
        # the CPU each thread last ran on; the report says where it ran and how fast and hot the processor was.
        with tempfile.TemporaryDirectory() as d:
            sys_dir = os.path.join(d, "sys")
            cpus = os.cpu_count() or 2
            half = max(1, cpus // 2)
            for cpu in range(cpus):
                base = os.path.join(sys_dir, "devices", "system", "cpu", f"cpu{cpu}")
                os.makedirs(os.path.join(base, "cache", "index3"))
                os.makedirs(os.path.join(base, "cpufreq"))
                group = f"0-{half - 1}" if cpu < half else f"{half}-{cpus - 1}"
                write(os.path.join(base, "cache", "index3"), "shared_cpu_list", group + "\n")
                write(os.path.join(base, "cpufreq"), "scaling_cur_freq", "4200000\n")
            hwmon = os.path.join(sys_dir, "class", "hwmon", "hwmon3")
            os.makedirs(hwmon)
            write(hwmon, "name", "k10temp\n")
            write(hwmon, "temp1_input", "87500\n")
            _, logs = self.run_play(d, FRAMES="1", BUSY=sys.executable, BUSY_S="3.5", VL_THREADS_EVERY="0.2",
                                    VL_SYS=sys_dir)
            path = os.path.join(logs, "play-t.threads.csv")
            groups, clocks, temps = frames.read_machine(path)
            _, rows = frames.read_threads(path)
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                report = f.read()
        if cpus > 1:
            self.assertEqual(groups, [set(range(half)), set(range(half, cpus))])
        self.assertEqual({c[1] for c in clocks}, set(range(cpus)))
        self.assertTrue(all(c[2] == 4200000 for c in clocks))
        self.assertTrue(temps and all(x[1:] == ("k10temp", 87500) for x in temps))
        title = [r for r in rows if r[1] == "title"]
        self.assertTrue(title and all(r[5] is not None and 0 <= r[5] < cpus for r in title), title[:3])
        self.assertIn("the processor (last ", report)
        self.assertIn("clocks mean 4.20 GHz", report)
        self.assertIn("k10temp mean 88 C, highest 88 C", report)
        if cpus > 1:
            self.assertIn("where the busiest threads ran (last ", report)

    def test_without_frames_there_is_no_threads_file(self):
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d)
            self.assertFalse(os.path.exists(os.path.join(logs, "play-t.threads.csv")))
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                self.assertIn("processor by thread: no threads file beside the log (FRAMES=1 writes it)", f.read())

    def test_preload_runs_victory_preload_over_the_titles_folder(self):
        # PRELOAD=1: `victory preload <the title's folder>` in place of the run, with the run's environment.
        with tempfile.TemporaryDirectory() as d:
            calls, _ = self.run_play(d, PRELOAD="1")
        folder = "Z:" + os.path.realpath(d).replace("/", "\\")
        self.assertTrue(calls[-1].startswith(f"wine {d}/victory.exe preload {folder} fsync="), calls[-1])
        with tempfile.TemporaryDirectory() as d:
            calls, _ = self.run_play(d)
        self.assertIn(" run Z:", calls[-1])
        self.assertNotIn(" preload ", calls[-1])

    def test_the_driver_cache_and_wineopenxr_are_set_and_logged(self):
        # The NVIDIA driver's disk cache, 10 GB and not trimmed; wineopenxr off (Wine 11 fails to make the
        # device where it loads). A value the caller set wins, as for every default.
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d)
            with open(os.path.join(logs, "play-t.log")) as f:
                head = f.read()
        self.assertIn("# __GL_SHADER_DISK_CACHE_SIZE=10000000000\n", head)
        self.assertIn("# __GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1\n", head)
        overrides = re.search(r"^# WINEDLLOVERRIDES=(.*)$", head, re.M).group(1)
        self.assertEqual(overrides.split(";")[-1], "wineopenxr=d")
        self.assertIn("nvapi,nvapi64=n", overrides)
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d, __GL_SHADER_DISK_CACHE_SIZE="5")
            with open(os.path.join(logs, "play-t.log")) as f:
                self.assertIn("# __GL_SHADER_DISK_CACHE_SIZE=5\n", f.read())

    def test_the_linux_defaults_where_the_kernel_allows_enough_mappings(self):
        # The host's mmap, the render-target pool left to the card and the kernel noting writes are on by
        # default where a process may have 262,144 mappings or more; below, they stay off and the run says
        # why, in the log and the report. A value the caller set wins either way.
        def head_and_report(d, limit, **extra):
            limit_file = write(d, "max_map_count", f"{limit}\n")
            _, logs = self.run_play(d, MAX_MAP_COUNT_FILE=limit_file, **extra)
            with open(os.path.join(logs, "play-t.log")) as f:
                head = f.read()
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                return head, f.read()

        with tempfile.TemporaryDirectory() as d:
            head, report = head_and_report(d, 1048576)
        for line in ("# VICTORY_WINE_MAP=1", "# VICTORY_GPU_ONLY=1", "# VICTORY_WRITE_TRACK=scan", "# WINEFSYNC=1",
                     "# VICTORY_WINDOWS_BAR_MB=6144", "# VICTORY_ALIAS_CAST=1", "# VICTORY_ALIAS_DIRECT=1",
                     "# VICTORY_PAIRED_FOR=71883e40620a567a,34992f2b65a789a5", "# VICTORY_HEAP=mi",
                     "# VICTORY_FRAME_INTERVAL_US=1000", "# VICTORY_MEMORY_MAP=0"):
            self.assertIn(line + "\n", head)
        # Whether short-lived targets share pages is the layer's, by the card it chose (alias_rt.rs).
        self.assertNotIn("# VICTORY_ALIAS_TARGETS=", head)
        self.assertNotIn("# note:", head)
        # The report counts them as defaults, not as switches of the run's own.
        self.assertIn("switches beyond the defaults: none\n", report)
        with tempfile.TemporaryDirectory() as d:
            head, report = head_and_report(d, 65530)
        for key in ("VICTORY_WINE_MAP", "VICTORY_GPU_ONLY", "VICTORY_WRITE_TRACK"):
            self.assertNotIn(f"# {key}=", head)
        self.assertIn("# WINEFSYNC=1\n", head)
        # Windows in card memory through the BAR need no mappings of the host's: on either way.
        self.assertIn("# VICTORY_WINDOWS_BAR_MB=6144\n", head)
        self.assertNotIn("# VICTORY_ALIAS_TARGETS=", head)
        self.assertIn("# VICTORY_ALIAS_CAST=1\n", head)
        self.assertIn("# note: vm.max_map_count is 65530: VICTORY_WINE_MAP", head)
        self.assertIn("note: vm.max_map_count is 65530: VICTORY_WINE_MAP, VICTORY_GPU_ONLY and VICTORY_WRITE_TRACK stay off", report)
        with tempfile.TemporaryDirectory() as d:
            head, _ = head_and_report(d, 1048576, VICTORY_WINE_MAP="0", WINEFSYNC="0", VICTORY_WINDOWS_BAR_MB="0")
        self.assertIn("# VICTORY_WINE_MAP=0\n", head)
        self.assertIn("# VICTORY_WINDOWS_BAR_MB=0\n", head)
        self.assertIn("# WINEFSYNC=0\n", head)
        with tempfile.TemporaryDirectory() as d:
            head, _ = head_and_report(d, "not a number")
        self.assertIn("# note: vm.max_map_count is 0:", head)

    def test_the_log_names_the_exe_that_ran(self):
        # victory.exe here is empty: SHA-256 of no bytes.
        empty = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        with tempfile.TemporaryDirectory() as d:
            _, logs = self.run_play(d)
            with open(os.path.join(logs, "play-t.log")) as f:
                head = f.read()
            with open(os.path.join(logs, "play-t.report.txt")) as f:
                report = f.read()
        self.assertIn(f"# exe sha256 {empty} (0 bytes)\n", head)
        self.assertIn(f"exe: sha256 {empty} (0 bytes)\n", report)


FAKE_BUILD_TOOL = r"""#!/usr/bin/env bash
# A build tool as the test needs it: cargo says how it was called and with which flags for C++, and fails when told to.
[ "$(basename "$0")" = cargo ] || exit 0
echo "$* | CXXFLAGS=${CXXFLAGS:-}" >> "$CALLS"
[ -z "${FAIL:-}" ]
"""

STL_SWITCH = "-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH"


class BuildXwin(unittest.TestCase):
    """scripts/linux/build-xwin.sh: which builds have mimalloc linked in (crates/victory-gpu/src/heap.rs)."""

    def run_build(self, d, *flags, ok=True, **extra):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        tools = os.path.join(d, "tools")
        if not os.path.isdir(tools):
            os.makedirs(tools)
            for tool in ("cargo", "cargo-xwin", "lld-link", "llvm-lib", "clang-cl"):
                os.chmod(write(tools, tool, FAKE_BUILD_TOOL), 0o755)
            repo = os.path.join(d, "repo")
            for profile in ("diag", "release"):
                out = os.path.join(repo, "target", "x86_64-pc-windows-msvc", profile)
                os.makedirs(out)
                write(out, "victory.exe", profile)
            write(repo, "Cargo.toml", "")
            write(repo, ".victory-root", "")
        calls = os.path.join(d, "calls.txt")
        if os.path.exists(calls):
            os.remove(calls)
        env = {k: v for k, v in os.environ.items() if k not in ("CXXFLAGS", "TARGET", "FAIL")}
        # (HOME: the script puts ~/.cargo/bin, the real cargo, before PATH.)
        env.update(PATH=tools + os.pathsep + env["PATH"], HOME=d, REPO_DIR=os.path.join(d, "repo"), CALLS=calls, **extra)
        done = subprocess.run(["bash", os.path.join(here, "..", "linux", "build-xwin.sh"), *flags], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode == 0, ok, done.stdout + done.stderr)
        with open(calls) as f:
            return [line.split(" | CXXFLAGS=") for line in f.read().splitlines()], done

    def test_the_diag_build_has_mimalloc_and_the_release_build_has_it_when_asked(self):
        with tempfile.TemporaryDirectory() as d:
            for flags, features in (
                (["--diag"], "diagnostics,mimalloc"),
                (["--diag", "--no-mimalloc"], "diagnostics"),
                (["--no-mimalloc", "--diag"], "diagnostics"),
                ([], None),
                (["--release", "--no-mimalloc"], None),
                (["--mimalloc"], "mimalloc"),
                (["--mimalloc", "--release"], "mimalloc"),
            ):
                (call,), done = self.run_build(d, *flags)
                profile = "--profile diag" if "--diag" in flags else "--release"
                asked = f" --features {features}" if features else ""
                self.assertEqual(call[0], f"xwin build {profile}{asked} --target x86_64-pc-windows-msvc -p victory", flags)
                # Microsoft's C++ headers are told not to stop at an older clang-cl only where
                # mimalloc's C++ is built.
                self.assertEqual(call[1], STL_SWITCH if features and "mimalloc" in features else "", flags)
                self.assertIn(f"Features: {features.replace(',', ' ') if features else 'none'}\n", done.stdout)

    def test_flags_for_cxx_set_already_are_kept(self):
        with tempfile.TemporaryDirectory() as d:
            (call,), _ = self.run_build(d, "--diag", CXXFLAGS="-DMINE=1")
            self.assertEqual(call[1], "-DMINE=1 " + STL_SWITCH)
            (call,), _ = self.run_build(d, "--diag", "--no-mimalloc", CXXFLAGS="-DMINE=1")
            self.assertEqual(call[1], "-DMINE=1")

    def test_the_check_is_cis_two_clippy_runs_and_builds_mimalloc_in_the_second(self):
        with tempfile.TemporaryDirectory() as d:
            calls, done = self.run_build(d, "--check")
        self.assertEqual([c[0] for c in calls], [
            "xwin clippy --workspace --all-targets --locked --target x86_64-pc-windows-msvc -- -D warnings",
            "xwin clippy --workspace --all-targets --locked --all-features --target x86_64-pc-windows-msvc -- -D warnings",
        ])
        self.assertEqual([c[1] for c in calls], [STL_SWITCH, STL_SWITCH])
        self.assertIn("check passed", done.stdout)

    def test_a_failed_build_with_mimalloc_says_how_to_build_without(self):
        with tempfile.TemporaryDirectory() as d:
            _, done = self.run_build(d, "--diag", ok=False, FAIL="1")
            self.assertIn("--no-mimalloc", done.stderr)
            _, done = self.run_build(d, "--diag", "--no-mimalloc", ok=False, FAIL="1")
            self.assertNotIn("HINT", done.stderr)

    def test_the_deployed_build_is_noted_with_its_features(self):
        with tempfile.TemporaryDirectory() as d:
            out = os.path.join(d, "deployed")
            self.run_build(d, "--diag", "--deploy-dir", out)
            with open(os.path.join(out, "victory.build")) as f:
                self.assertTrue(f.read().startswith("diag (diagnostics mimalloc) "))
            with open(os.path.join(out, "victory.exe")) as f:
                self.assertEqual(f.read(), "diag")
            self.run_build(d, "--deploy-dir", out)
            with open(os.path.join(out, "victory.build")) as f:
                self.assertTrue(f.read().startswith("release (no features) "))

    def test_help_shows_the_whole_head(self):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        text = subprocess.run(["bash", os.path.join(here, "..", "linux", "build-xwin.sh"), "--help"],
                              capture_output=True, text=True, timeout=60).stdout
        self.assertIn("--no-mimalloc", text)
        self.assertTrue(text.rstrip().endswith("(GPL-3.0)."), text[-200:])
        self.assertNotIn("set -euo", text)


class WineTests(unittest.TestCase):
    def run_tests(self, d, **extra):
        import subprocess
        here = os.path.dirname(os.path.abspath(__file__))
        bin_dir = os.path.join(d, "bin")
        os.makedirs(bin_dir, exist_ok=True)
        # A stand-in for unshare: says it was asked, then runs what follows its flags.
        os.chmod(write(bin_dir, "unshare", '#!/bin/sh\necho "unshare $1" >> "$CALLS"\nshift\nexec "$@"\n'), 0o755)
        proton = os.path.join(d, "proton")
        os.makedirs(os.path.join(proton, "files", "bin"), exist_ok=True)
        # Wine as the test needs it: says what it ran; wineboot makes the prefix's system32 and registry.
        os.chmod(write(os.path.join(proton, "files", "bin"), "wine",
                       '#!/bin/sh\necho "wine $(basename "$1")" >> "$CALLS"\n'
                       'if [ "$1" = wineboot ]; then mkdir -p "$WINEPREFIX/drive_c/windows/system32" && touch "$WINEPREFIX/system.reg"; fi\n'),
                 0o755)
        tests = os.path.join(d, "tests")
        os.makedirs(tests, exist_ok=True)
        write(tests, "victory_hle-0123.exe", "")
        write(tests, "victory_gpu-4567.exe", "")
        calls = os.path.join(d, "calls.txt")
        if os.path.exists(calls):
            os.remove(calls)
        env = clean_env()
        env.update(PATH=bin_dir + os.pathsep + env.get("PATH", ""), PROTON=proton, VL_HOME=os.path.join(d, "vl"),
                   CALLS=calls, **extra)
        done = subprocess.run(["bash", os.path.join(here, "..", "linux", "wine-tests.sh"), tests], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.last_output = done.stdout
        with open(calls) as f:
            return f.read().splitlines()

    def test_the_test_programs_run_with_no_network(self):
        # The prefix is made first (wineboot), then each of the three passes runs three test programs, each
        # inside unshare -rn, as the making was.
        with tempfile.TemporaryDirectory() as d:
            calls = self.run_tests(d)
        self.assertEqual(calls[:2], ["unshare -rn", "wine wineboot"])
        calls = calls[2:]
        self.assertEqual(len(calls), 18, calls)
        self.assertEqual(calls[0::2], ["unshare -rn"] * 9)
        self.assertTrue(all(c.startswith("wine victory_") for c in calls[1::2]), calls)

    def test_net_1_runs_them_with_it(self):
        with tempfile.TemporaryDirectory() as d:
            calls = self.run_tests(d, NET="1")
        self.assertEqual(calls[0], "wine wineboot")
        self.assertEqual(len(calls), 10, calls)
        self.assertFalse(any(c.startswith("unshare") for c in calls), calls)

    def test_protons_vkd3d_dlls_are_copied_into_the_prefix(self):
        # GE-Proton11-15 keeps them in files/lib/vkd3d/<arch>-windows; Proton's own prefixes have them in
        # system32 from its default prefix, and the tests' prefix needs them as well. The 64-bit ones only.
        with tempfile.TemporaryDirectory() as d:
            names = ("libvkd3d-1.dll", "libvkd3d-shader-1.dll", "libvkd3d-utils-1.dll")
            for arch in ("x86_64-windows", "i386-windows"):
                folder = os.path.join(d, "proton", "files", "lib", "vkd3d", arch)
                os.makedirs(folder)
                for name in names:
                    write(folder, name, f"{arch} {name}")
            calls = self.run_tests(d)
            system32 = os.path.join(d, "vl", "prefix-tests", "drive_c", "windows", "system32")
            for name in names:
                with open(os.path.join(system32, name)) as f:
                    self.assertEqual(f.read(), f"x86_64-windows {name}")
            self.assertIn("vkd3d's DLLs from the Proton tree in system32: libvkd3d-1.dll libvkd3d-shader-1.dll "
                          "libvkd3d-utils-1.dll", self.last_output)
            self.assertIn("wine wineboot", calls)
            # Made once: the next run copies the DLLs again, and makes no prefix.
            os.remove(os.path.join(system32, "libvkd3d-1.dll"))
            calls = self.run_tests(d)
            self.assertNotIn("wine wineboot", calls)
            self.assertTrue(os.path.exists(os.path.join(system32, "libvkd3d-1.dll")))



class Threads(unittest.TestCase):
    """play.sh's threads file: each thread's processor time, read from outside, as the report's line."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.dir.cleanup()

    def file(self, threads, every=5, start=1000, end=1100, hz=100):
        """A threads file: `threads` of (kind, tid, name, ticks a sample, first sample time)."""
        lines = [f"# hz {hz}", "at_s,kind,tid,name,ticks"]
        for t in range(start, end + 1, every):
            for kind, tid, name, per, since in threads:
                if t >= since:
                    lines.append(f"{t}.25,{kind},{tid},{name},{(t - since) // every * per}")
        write(self.dir.name, "play.log", "")
        return write(self.dir.name, "play.threads.csv", "\n".join(lines) + "\n")

    def test_shares_by_group_over_the_last_minute(self):
        threads = [("title", 11, "victory-submit", 475, 1000), ("title", 10, "victory.exe", 250, 1000),
                   ("title", 99, "victory.exe", 100, 1050), ("wineserver", 500, "wineserver", 100, 1000),
                   ("wineserver", 501, "wineserver", 50, 1000)]
        threads += [("title", 20 + i, f"victory-list-{i}", 150, 1000) for i in range(8)]
        self.file(threads)
        # The span: 60 s ending 2 s before the title's last sample (1100.25): the samples 1040.25 to 1095.25.
        seconds, groups = frames.thread_shares(os.path.join(self.dir.name, "play.threads.csv"))
        self.assertAlmostEqual(seconds, 55.0)
        got = {name: (n, round(total, 2), round(most, 2)) for name, n, total, most in groups}
        self.assertEqual(got, {"victory-submit": (1, 95.0, 95.0), "victory-list-*": (8, 240.0, 30.0),
                               "victory.exe": (2, 66.36, 50.0), "wineserver": (2, 30.0, 20.0)})
        self.assertEqual([g[0] for g in groups], ["victory-list-*", "victory-submit", "victory.exe", "wineserver"])
        line, = frames.threads_lines(os.path.join(self.dir.name, "play.log"))
        self.assertEqual(line, "processor by thread, % of one core (last 55 s, ending 2 s before the title's end): "
                               "victory-list-* 240 (8 threads, the busiest 30); victory-submit 95; victory.exe 66 (2 threads, "
                               "the busiest 50); wineserver 30 (2 threads, the busiest 20); all 431 (4.3 cores)")

    def test_a_thread_counts_from_its_first_sample_in_the_span_not_before(self):
        # Ticks before the span (a load that burned 10,000 s of processor) are not this minute's.
        lines = ["# hz 100", "at_s,kind,tid,name,ticks", "1000,title,1,victory.exe,1000000"]
        lines += [f"{t},title,1,victory.exe,{1000000 + (t - 1040) * 50}" for t in range(1040, 1101, 5)]
        write(self.dir.name, "play.threads.csv", "\n".join(lines) + "\n")
        seconds, groups = frames.thread_shares(os.path.join(self.dir.name, "play.threads.csv"))
        self.assertEqual((seconds, [(g[0], g[1], round(g[2], 2)) for g in groups]), (55.0, [("victory.exe", 1, 50.0)]))

    def test_groups_past_the_shown_ones_are_summed(self):
        self.file([("title", i, f"thread{chr(97 + i)}", 10 * (i + 1), 1000) for i in range(10)])
        line, = frames.threads_lines(os.path.join(self.dir.name, "play.log"))
        # The busiest eight by name, then the other two (2 % and 4 % of a core).
        self.assertIn("threadc 6; 2 other groups 6 (2 threads); all 110 (1.1 cores)", line)
        self.assertTrue(line.split(": ", 1)[1].startswith("threadj 20; threadi 18;"), line)

    def test_where_the_busiest_threads_ran_and_the_clocks(self):
        # Two dies; the submitting thread moves from die 1 to die 2 at 1070; the list threads stay on die 1 and
        # wineserver on die 2. CPU 0 (die 1) at 4.5 GHz, CPU 8 (die 2) at 4.0; the temperature 86 and 90 C in turn.
        lines = ["# hz 100", "# l3 0-7,16-23", "# l3 8-15,24-31", "at_s,kind,tid,name,ticks,cpu"]
        for t in range(1000, 1101, 5):
            k = (t - 1000) // 5
            lines.append(f"{t}.25,title,11,victory-submit,{k * 475},{3 if t < 1070 else 9}")
            lines += [f"{t}.25,title,{20 + i},victory-list-{i},{k * 150},20" for i in range(2)]
            lines.append(f"{t}.25,wineserver,500,wineserver,{k * 100},12")
            lines += [f"{t}.25,clock,0,,4500000,", f"{t}.25,clock,8,,4000000,"]
            lines.append(f"{t}.25,temp,k10temp,,{86000 if k % 2 == 0 else 90000},")
        write(self.dir.name, "play.log", "")
        write(self.dir.name, "play.threads.csv", "\n".join(lines) + "\n")
        shares, placed, heat = frames.threads_lines(os.path.join(self.dir.name, "play.log"))
        self.assertTrue(shares.endswith("victory-submit 95; victory-list-* 60 (2 threads, the busiest 30); wineserver 20; "
                                        "all 175 (1.8 cores)"), shares)
        # The span's 11 intervals: 5 ending on die 1 (1045-1065), 6 on die 2 (1070-1095).
        self.assertEqual(placed, "where the busiest threads ran (last 55 s; die 1 = CPUs 0-7,16-23, die 2 = CPUs 8-15,24-31): "
                                 "victory-submit die 1 45 %, die 2 55 %; victory-list-* die 1 100 %, die 2 0 %; wineserver "
                                 "die 1 0 %, die 2 100 %")
        self.assertEqual(heat, "the processor (last 55 s): clocks mean 4.25 GHz (die 1 4.50, die 2 4.00), lowest 4.00; "
                               "k10temp mean 88 C, highest 90 C")
        self.assertEqual(frames.cpu_list("0-7,16-23"), set(range(8)) | set(range(16, 24)))
        self.assertEqual(frames.cpu_ranges(set(range(8)) | set(range(16, 24)) | {30}), "0-7,16-23,30")
        # One L3 (one die), and no clocks: no placement line, the shares alone.
        one_die = [x for x in lines if not x.startswith("# l3 8") and ",clock," not in x and ",temp," not in x]
        write(self.dir.name, "play.threads.csv", "\n".join(one_die) + "\n")
        self.assertEqual(len(frames.threads_lines(os.path.join(self.dir.name, "play.log"))), 1)

    def test_what_cannot_be_read_says_so(self):
        log = write(self.dir.name, "play.log", "")
        self.assertEqual(frames.threads_lines(log), ["processor by thread: no threads file beside the log (FRAMES=1 writes it)"])
        self.file([("wineserver", 500, "wineserver", 100, 1000)])
        self.assertEqual(frames.threads_lines(log),
                         ["processor by thread: the title's process was never seen (no process ran '<exe> run'?)"])
        self.file([("title", 1, "victory.exe", 100, 1000)], start=1000, end=1002, every=1)
        self.assertEqual(frames.threads_lines(log), ["processor by thread: under two samples in the run's last minute"])
        # A cut-off last line and a malformed one are left out.
        path = os.path.join(self.dir.name, "play.threads.csv")
        with open(path, "a") as f:
            f.write("1003,title,1,victory.exe,x\n1004,title,1,vict")
        self.assertEqual(len(frames.read_threads(path)[1]), 3)


def framelog(dir_, name, rows):
    """A VICTORY_FRAMELOG file: `rows` of (at_s, frames, draws)."""
    lines = ["at_s,frames,draws,frame_ms"] + [f"{at},{n},{draws},100" for at, n, draws in rows]
    return write(dir_, name, "\n".join(lines) + "\n")


class LastSpan(unittest.TestCase):
    """--last: the seconds a run ends with (playtest.sh's runs end with their measured minute)."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.dir.cleanup()

    def test_the_span_ends_before_the_quitting(self):
        # 100 ms frames for 100 s: the last 60 s ending 2 s before the end are the frames from 38 s (not
        # at it) to 98 s, 600 of them; the 2 s of quitting and what came before are left out.
        path = times_file(self.dir.name, "t.csv", [100.0] * 1000)
        self.assertEqual(len(frames.read_times(path, last=60)), 600)
        self.assertEqual(len(frames.read_times(path, last=60, end_skip=0)), 600)
        self.assertEqual(len(frames.read_times(path, last=10, end_skip=5)), 100)
        # Whenever the title screen and the load let the run start: the same span, with more before it.
        later = times_file(self.dir.name, "u.csv", [500.0] * 400 + [100.0] * 1000)
        self.assertEqual(frames.read_times(later, last=60), [100.0] * 600)

    def test_points_are_kept_by_their_time(self):
        points = [(t, t) for t in range(0, 101)]
        self.assertEqual(frames.in_span(points, last=60), list(range(39, 99)))
        self.assertEqual(frames.in_span(points, skip_s=10, seconds=5), list(range(10, 16)))
        self.assertEqual(frames.in_span([], last=60), [])
        self.assertEqual(frames.span_words(last=60), "the last 60 s ending 2 s before the end")
        self.assertEqual(frames.span_words(skip_s=10, seconds=60), "the 60 s after the first 10 s")

    def test_windows_take_the_same_span(self):
        path = framelog(self.dir.name, "w.framelog.csv", [(at, 10, 4000) for at in range(1, 101)])
        rows = frames.read_windows(path, last=60)
        self.assertEqual([r["at_s"] for r in rows], [float(at) for at in range(39, 99)])

    def test_compare_puts_the_draws_beside_the_frame_times(self):
        # Two runs with a per-second log beside each: the draws a frame of each, over the same span. A run
        # quit in another scene (half the draws) shows it.
        a = times_file(self.dir.name, "a.frametime.csv", [100.0] * 1000)
        b = times_file(self.dir.name, "b.frametime.csv", [80.0] * 1250)
        framelog(self.dir.name, "a.framelog.csv", [(at, 10, 4000) for at in range(1, 101)])
        framelog(self.dir.name, "b.framelog.csv", [(at, 12, 9999 if at < 30 else 2000) for at in range(1, 101)])
        row = frames.compare_draws([a], [b], last=60)
        self.assertEqual(row[0], "draws/frame (framelog)")
        self.assertEqual((row[1], row[3]), (4000.0, 2000.0))
        self.assertAlmostEqual(row[5], -50.0)
        out = io.StringIO()
        with redirect_stdout(out):
            frames.main(["compare", "--a", a, "--b", b, "--last", "60"])
        text = out.getvalue()
        self.assertRegex(text, r"draws/frame \(framelog\)\s+4000\s+2000\s+-50\.0%")
        self.assertRegex(text, r"fps\s+10\s+12\.50\s+\+25\.0%")
        # Without a per-second log beside one of them, no draws row.
        os.remove(os.path.join(self.dir.name, "b.framelog.csv"))
        self.assertIsNone(frames.compare_draws([a], [b], last=60))
        out = io.StringIO()
        with redirect_stdout(out):
            frames.main(["compare", "--a", a, "--b", b, "--last", "60"])
        self.assertNotIn("draws/frame", out.getvalue())

    def test_the_cli_takes_last_and_refuses_it_with_seconds(self):
        path = times_file(self.dir.name, "t.csv", [100.0] * 1000)
        out = io.StringIO()
        with redirect_stdout(out):
            frames.main(["summary", path, "--last", "60"])
        self.assertRegex(out.getvalue(), r"frames\s+600\n")
        with self.assertRaises(SystemExit), redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            frames.main(["summary", path, "--last", "60", "--seconds", "60"])
        short = times_file(self.dir.name, "s.csv", [100.0] * 10)
        with self.assertRaises(SystemExit) as end:
            frames.main(["summary", short, "--last", "60", "--end-skip", "5"])
        self.assertIn("no frames in the last 60 s ending 5 s before the end", str(end.exception))


class ReportNames(unittest.TestCase):
    """What the report names besides the frame line: the bytes that ran, the title's build, what the
    dropped draws were aimed at, and the up-copy check's word."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.dir.cleanup()

    def run_report(self, lines):
        path = write(self.dir.name, "play.log", "\n".join(lines) + "\n")
        return "\n".join(frames.report(path, {}))

    def test_the_exe_that_ran_is_named_by_its_sha256(self):
        digest = "ab" * 32
        text = self.run_report([f"# exe sha256 {digest} (18017280 bytes)"])
        self.assertIn(f"exe: sha256 {digest} (18017280 bytes)\n", text)
        self.assertIn("exe: not named", self.run_report(["# proton /p/q (GE-Proton11-15), prefix /p/r, console x"]))

    def test_the_titles_build_says_whether_its_patches_apply(self):
        known = frames.TITLE_BUILD.match("build          Xbox Series master (" + "b9" * 32 + ")")
        self.assertIsNotNone(known)
        text = self.run_report(["build          Xbox Series master (" + "b9" * 32 + ")"])
        self.assertIn("title: the known build (Xbox Series master): its patches, the stall watchdog's among them", text)
        self.assertNotIn("b9b9", text)
        text = self.run_report(["build          unknown (" + "0F" * 32 + ")"])
        self.assertIn("title: an unknown build (BLAKE3 " + "0f" * 32 + "): no title patches, so the stall watchdog stays armed", text)
        self.assertIn("title: no build line", self.run_report(["# nothing"]))

    def test_the_heap_timing_lines_are_reported(self):
        # The lines aside.rs and descriptor/host.rs log every 5 s, the last of each.
        here = os.path.dirname(os.path.abspath(__file__))
        src = os.path.join(here, "..", "..", "crates", "victory-gpu", "src")
        with open(os.path.join(src, "host", "aside.rs")) as f:
            aside = re.sub(r"\\\n\s*", "", f.read())
        with open(os.path.join(src, "descriptor", "host.rs")) as f:
            heaps = re.sub(r"\\\n\s*", "", f.read())
        swept = ("the heap's buffers, per frame (VICTORY_SWEEP_FIRST): brought up to date by {lists:.2} lists as they were "
                 "submitted, {moved:.2} of them not the one that began the pass, {other:.2} with an earlier frame's pass that "
                 "had ended; {refreshes:.0} refreshes, {:.2} ms waited for a pass")
        asked = ("texture passes asked for as slots were written (VICTORY_TEXTURES_AT_ONCE), per frame: {rounds:.2} rounds of "
                 "the heaps' records asked for {slots:.1} slots, {passes:.2} passes run for them")
        self.assertIn(swept, aside)
        self.assertIn(asked, heaps)
        fill = lambda template, values: re.sub(r"\{[^}]*\}", lambda _: values.pop(0), template)  # noqa: E731
        text = self.run_report([
            traced("INFO", "victory_gpu::host", fill(swept, ["9.00", "1.00", "0.00", "100", "0.00"])),
            traced("INFO", "victory_gpu::host", fill(swept, ["2.10", "1.05", "0.20", "4150", "0.01"])),
            traced("INFO", "victory_gpu::host", fill(asked, ["3.40", "61.5", "2.90"])),
        ])
        self.assertIn("heap buffers per frame (the last): brought up to date by 2.10 lists as they were submitted, 1.05 of "
                      "them not the one that began the pass, 0.20 with an earlier frame's pass that had ended; 4150 refreshes, "
                      "0.01 ms waited for a pass\n", text)
        self.assertIn("texture passes asked for per frame (the last): 3.40 rounds of the heaps' records asked for 61.5 slots, "
                      "2.90 passes run for them\n", text)
        # Off (or a build before them): neither line.
        text = self.run_report(["# nothing"])
        self.assertNotIn("heap buffers per frame", text)
        self.assertNotIn("texture passes asked for", text)

    def test_the_glass_patch_says_whether_it_took(self):
        # The four lines glass_ssr.rs logs (`say`), each read as the loader writes it.
        here = os.path.dirname(os.path.abspath(__file__))
        with open(os.path.join(here, "..", "..", "crates", "victory-loader", "src", "glass_ssr.rs")) as f:
            source = f.read()
        loader = "victory_loader::glass_ssr"
        lines = {
            "off": "glass SSR: off, the title's reflection pre-pass mask left as it is (VICTORY_GLASS_SSR=1 turns it on)",
            "patched: glass takes the screen-space pre-pass": "glass SSR: the title's reflection pre-pass mask patched, "
            "5 -> 7: glass takes the screen-space pre-pass (VICTORY_GLASS_SSR)",
            "not patched: the title's bytes there are not the ones expected (another build?)": "glass SSR: not patched, "
            "the title's bytes there are not the ones expected (another build?)",
        }
        flat = re.sub(r'\\\n\s*', "", source)
        for state, message in lines.items():
            self.assertIn(message, flat, state)
            level = "WARN" if "not patched" in message else "INFO"
            text = self.run_report([traced(level, loader, message, site="0x3592854")])
            self.assertIn(f"glass reflections (VICTORY_GLASS_SSR): {state}\n", text)
        text = self.run_report([traced("WARN", loader, "glass SSR: not patched", site="0x3592854", why="outside the image")])
        self.assertIn("glass reflections (VICTORY_GLASS_SSR): not patched site=0x3592854 why=outside the image\n", text)
        # A build before the patch: no line.
        self.assertNotIn("glass reflections", self.run_report(["# nothing"]))

    def test_the_layers_own_build_line_is_not_the_titles(self):
        # The launcher's "build" lines of its own (the F3 panel's name) carry no 64-digit hash.
        self.assertIsNone(frames.TITLE_BUILD.match("build          v2026.11.28.03-290"))

    def test_what_the_dropped_draws_were_aimed_at_most_first(self):
        line = lambda n, why: traced("INFO", "victory_gpu::host", f"dropped {n}/frame without a host pipeline: {why}")  # noqa: E731
        lines = [
            line("1.2", "compute 7168dd781ca7efb9"),
            line("40.5", "graphics vs 1111 ps 2222 (mesh output over the limit)"),
            line("3.0", "compute 7168dd781ca7efb9"),
            line("0.5", "graphics reading /media/someone/file.bin"),
        ] + [line(f"{i}.0", f"graphics x{i:02}") for i in range(10, 22)]
        text = self.run_report(lines)
        self.assertIn("dropped draws by what they were aimed at (15 named; the most per frame in any frame line, the first 10):", text)
        shown = [l for l in text.splitlines() if l.startswith("  ") and "/frame " in l]
        self.assertEqual(len(shown), 10)
        self.assertEqual(shown[0], "  40.5/frame graphics vs 1111 ps 2222 (mesh output over the limit)")
        self.assertEqual(shown[1], "  21.0/frame graphics x21")
        # The most a frame line said of each: 3.0 for the compute program, not 1.2; below the first 10 here.
        self.assertNotIn("1.2/frame", text)
        self.assertNotIn("/media", text)
        self.assertIn("dropped draws by what they were aimed at: no line", self.run_report(["# nothing"]))

    def test_the_up_copy_check_is_reported(self):
        lines = [
            traced("INFO", "victory_gpu::host::upcheck",
                   "up-copy check: 10 pieces (64 KB) sent up again in 2 buffers; 0 of them put an older value over 0 words "
                   "the card had written", frame=10),
            traced("INFO", "victory_gpu::host::upcheck",
                   "up-copy check: 12 pieces (80 KB) sent up again in 3 buffers; 1 of them put an older value over 16 words "
                   "the card had written", frame=20),
            traced("WARN", "victory_gpu::host::upcheck", "up-copy check: older values sent up to 0x1000+0x100: 16 words in 1 pieces: x"),
            traced("INFO", "victory_gpu::host::upcheck",
                   "up-copy check at rest: 300 MB of copies held for unchanged compared with title memory, 2 copies are stale"),
            traced("WARN", "victory_gpu::host::upcheck", "up-copy check at rest, stale: 0x2000+0x40 (card): 4 words in 1 pages"),
            traced("WARN", "victory_gpu::host::upcheck", "up-copy check at rest, stale: 0x3000+0x40 (card): 4 words in 1 pages"),
        ]
        text = self.run_report(lines)
        self.assertIn("up-copy check: 12 pieces (80 KB) sent up again in 3 buffers; 1 of them put an older value over 16 "
                      "words the card had written frame=20 (the last); 1 lines name older values sent up", text)
        self.assertIn("up-copy check at rest: 300 MB of copies held for unchanged compared with title memory, 2 copies are "
                      "stale (the last); 2 stale copies named", text)
        self.assertNotIn("up-copy check", self.run_report(["# nothing"]))

    def test_the_cards_own_time_is_reported(self):
        # VICTORY_CARD_SPANS=1's line, and VICTORY_GPU_TIMING's: all commands together, then the heaviest
        # one per line, from the last frame line only (an older one before it is not shown).
        cmd = lambda ms, what: traced(  # noqa: E731
            "INFO", "victory_gpu::copystat",
            f"  the card's time by command (timing run): {ms} ms a frame in 2.0 commands a frame, the longest 1.50 ms: {what}")
        lines = [
            traced("INFO", "victory_gpu::host::spans",
                   "the card's own stamps per frame: 40.0 submissions, working inside their brackets 21.5 ms, between brackets "
                   "9.0 ms (includes unmeasured helpers and idle), the longest 4.0 ms, 0.0 samples skipped"),
            traced("INFO", "victory_gpu::copystat",
                   "  the card's time by command (timing run), all 300 kinds together: 99.0 ms a frame; by first word: old"),
            cmd("50.00", "old heaviest"),
            traced("INFO", "victory_gpu::copystat",
                   "  the card's time by command (timing run), all 320 kinds together: 61.5 ms a frame; by first word: "
                   "dispatch 30.0 ms in 900, draw 25.0 ms in 4000, copy 6.5 ms in 40"),
        ] + [cmd(f"{20 - i}.00", f"dispatch [compute {i:04x}] reading /media/someone/x") for i in range(3)] + [
            traced("INFO", "victory_gpu::host", "another thread's line between them"),
        ] + [cmd(f"{20 - i}.00", f"dispatch [compute {i:04x}] reading /media/someone/x") for i in range(3, 12)] + [
            traced("INFO", "victory_gpu::copystat", "  waits for every earlier shader write, per frame: 1 for the title's"),
        ]
        lines += [
            traced("INFO", "victory_gpu::host::ownstamps",
                   "the layer's own lists on the card per frame: sends 3.10 ms, compares 0.40 ms, preludes 1.20 ms, "
                   "present 0.25 ms (lists per frame: sends 30.0, compares 2.0, preludes 40.0, present 1.0; "
                   "VICTORY_OWN_STAMPS=1)"),
            traced("INFO", "victory_gpu::texture",
                   "aliased R9G9B9E5 views read in place (VICTORY_ALIAS_CAST=1): what the host device offers "
                   "supported=true device10=true enhanced_barriers=true relaxed_format_casting=true asked_for=true"),
            traced("INFO", "victory_gpu::texture",
                   "aliased views per frame (VICTORY_ALIAS_CAST=1): 79.5 read in place through a castable view, 0.5 copied"),
        ]
        text = self.run_report(lines)
        self.assertIn("card stamps (the last): 40.0 submissions, working inside their brackets 21.5 ms, between brackets 9.0 ms", text)
        self.assertIn("our own lists on the card (the last): sends 3.10 ms, compares 0.40 ms, preludes 1.20 ms, present 0.25 ms", text)
        self.assertIn("alias cast offered: supported=true device10=true enhanced_barriers=true relaxed_format_casting=true", text)
        self.assertIn("alias cast per frame (the last): 79.5 read in place through a castable view, 0.5 copied", text)
        self.assertIn("card time by command (the last): 320 kinds together: 61.5 ms a frame; by first word: dispatch 30.0 ms in 900", text)
        shown = [l for l in text.splitlines() if l.startswith("  ") and "a frame (longest" in l]
        self.assertEqual(len(shown), 10)
        self.assertEqual(shown[0], "  20.00 ms in 2.0 a frame (longest 1.50): dispatch [compute 0000] reading <path>")
        self.assertNotIn("old heaviest", text)
        self.assertNotIn("99.0 ms", text)
        self.assertNotIn("card stamps", self.run_report(["# nothing"]))
        self.assertNotIn("card time by command", self.run_report(["# nothing"]))


class ReportPicture(unittest.TestCase):
    """The report's lines on the render size and the upscaler a run used, from its log."""

    PER_FRAME = "DLSS per frame: {:.2f} upscalings by DLSS, {:.2f} failed, {:.2f} left to the title's FidelityFX ({} by DLSS so far)"

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()

    def tearDown(self):
        self.dir.cleanup()

    def run_report(self, lines):
        path = write(self.dir.name, "play.log", "\n".join(lines) + "\n")
        return "\n".join(frames.report(path, {})) + "\n"

    def test_a_run_with_nothing_asked_draws_the_titles_own_picture(self):
        text = self.run_report([
            "# VICTORY_THIN=1",
            "build          Xbox Series master (" + "b9" * 32 + ")",
            "picture        output 3840x2160, scene 2560x1440, by the title's own temporal pass",
        ])
        self.assertIn("picture: output 3840x2160, scene 2560x1440, by the title's own temporal pass; "
                      "asked of play.sh: nothing (PLAY_RES and PLAY_DLSS unset)\n", text)
        self.assertIn("DLSS: not asked for\n", text)

    def test_a_dlss_run_says_its_sizes_and_what_dlss_took(self):
        text = self.run_report([
            "# PLAY_DLSS=quality", "# PLAY_RES=4k", "# PLAY_STAMP=not-a-choice", "# VICTORY_DLSS=1",
            "# VICTORY_DLSS_MODE=quality",
            "upscaling      DLSS on, frame generation off, scene at the quality scale (0.6666667)",
            "picture        output 3840x2160, scene 2560x1440, by DLSS (quality)",
            traced("INFO", "victory_gpu::streamline", frames.DLSS_RECORDED, render="[2560, 1440]",
                   output="[3840, 2160]", mode="quality", asked="quality", preset=0),
            traced("INFO", "victory_gpu::streamline", self.PER_FRAME.format(0.5, 0.25, 0.25, 30)),
            traced("INFO", "victory_gpu::streamline", self.PER_FRAME.format(1, 0, 0, 90)),
            traced("INFO", "victory_gpu::streamline", self.PER_FRAME.format(1, 0, 0, 150)),
        ])
        self.assertIn("picture: output 3840x2160, scene 2560x1440, by DLSS (quality); "
                      "asked of play.sh: PLAY_DLSS=quality PLAY_RES=4k\n", text)
        self.assertIn("DLSS: on at the start; a 2560x1440 scene to 3840x2160 (mode quality); a frame 1.00 upscalings "
                      "by DLSS, 0.00 failed, 0.00 left to the title's own upscaler (median of the last 3 lines; "
                      "150 by DLSS in all)\n", text)
        self.assertNotIn("Streamline:", text)

    def test_the_scene_dlss_took_is_the_last_said_and_changes_are_counted(self):
        sizes = [traced("INFO", "victory_gpu::streamline", frames.DLSS_RECORDED, render=f"[{w}, {h}]",
                        output="[3840, 2160]", mode=mode, asked="balanced")
                 for w, h, mode in ((1280, 720, "performance"), (2227, 1252, "balanced"))]
        text = self.run_report(["# VICTORY_DLSS=1", *sizes])
        self.assertIn("DLSS: no line at the start; a 2227x1252 scene to 3840x2160 (mode balanced), 2 sizes in the run; "
                      "no upscaling by DLSS counted\n", text)

    def test_dlss_asked_for_and_not_there_says_why(self):
        text = self.run_report([
            "# PLAY_DLSS=quality", "# VICTORY_DLSS=1",
            traced("WARN", "victory_gpu::streamline",
                   "Streamline: no sl.interposer.dll in that folder (VICTORY_STREAMLINE_DIR); DLSS and frame "
                   "generation stay off, the title's own upscaling and our present run",
                   folder="Z:\\home\\someone\\nvidia-sdk\\Streamline\\bin\\x64"),
            traced("WARN", "victory_gpu::host", "something else"),
            "upscaling      DLSS asked, not available, frame generation off",
            "picture        output 3840x2160, scene 2560x1440, by the title's own temporal pass",
        ])
        self.assertIn("picture: output 3840x2160, scene 2560x1440, by the title's own temporal pass; "
                      "asked of play.sh: PLAY_DLSS=quality\n", text)
        self.assertIn("DLSS: asked, not available at the start; no upscaling by DLSS counted\n"
                      "  Streamline: no sl.interposer.dll in that folder (VICTORY_STREAMLINE_DIR); DLSS and frame "
                      "generation stay off, the title's own upscaling and our present run folder=<path>\n", text)
        self.assertNotIn("someone", text)
        self.assertNotIn("something else", text)

    def test_a_log_without_the_line_says_so(self):
        text = self.run_report(["# VICTORY_THIN=1"])
        self.assertIn("picture: no line (a build before it, or victory.exe did not get to the title); "
                      "asked of play.sh: nothing (PLAY_RES and PLAY_DLSS unset)\n", text)
        # An unknown build's scene is not named, and the report keeps the layer's word for it.
        text = self.run_report(["picture        output 3840x2160, scene of a size not known (not the known build), "
                                "by the title's own temporal pass"])
        self.assertIn("picture: output 3840x2160, scene of a size not known (not the known build), by the title's own "
                      "temporal pass; asked", text)

    def test_the_lines_read_are_the_ones_victory_writes(self):
        here = os.path.dirname(os.path.abspath(__file__))
        with open(os.path.join(here, "..", "..", "apps", "victory", "src", "run.rs")) as f:
            run_rs = f.read()
        # The picture line is made in one place, and every form its own tests pin is read here.
        self.assertIn('format!("picture        output {}x{}, scene {scene}, by {by}", output[0], output[1])', run_rs)
        self.assertIn('println!("{}", picture_line(output, scene, by));', run_rs)
        pinned = re.findall(r'"(picture        output [^"]*)"', run_rs)
        pinned = [p for p in pinned if "{" not in p]
        self.assertGreaterEqual(len(pinned), 8)
        for line in pinned:
            self.assertIsNotNone(frames.PICTURE.match(line), line)
        self.assertEqual(frames.PICTURE.match(pinned[0]).groups(),
                         ("3840x2160", "2560x1440", "the title's own temporal pass"))
        # victory.exe's word on DLSS at its start, in each of its three states.
        self.assertIn('"upscaling      DLSS {}, frame generation {}{}"', run_rs)
        self.assertIn('if available.dlss { "on" } else if asked.dlss { "asked, not available" } else { "off" }', run_rs)
        with open(os.path.join(here, "..", "..", "crates", "victory-gpu", "src", "streamline.rs")) as f:
            streamline = f.read()
        self.assertIn('"' + frames.DLSS_RECORDED + '"', streamline)
        recorded = streamline[: streamline.index('"' + frames.DLSS_RECORDED + '"')]
        said = recorded[recorded.rindex("tracing::info!("):]
        self.assertRegex(said, r"render = \?camera\.render,\s+output = \?camera\.output,\s+"
                               r"mode = plan::sl_mode_name\(recorded\.mode\),\s+asked = ")
        self.assertIn('"DLSS per frame: {:.2} upscalings by DLSS, {:.2} failed, {:.2} left to the title\'s FidelityFX '
                      '({} by DLSS so far){}"', streamline)
        self.assertIsNotNone(frames.DLSS_PER_FRAME.search(self.PER_FRAME.format(1, 0, 0, 7)))


def dry_run(d, *args, **extra):
    """play.sh --dry-run with `extra` set: its status, what it printed of the environment, and its notes."""
    import subprocess
    here = os.path.dirname(os.path.abspath(__file__))
    env = clean_env()
    env.update(VL_HOME=os.path.join(d, "vl"), PROTON=os.path.join(d, "proton"), GAME_EXE=os.path.join(d, "game.exe"),
               MAX_MAP_COUNT_FILE=write(d, "max_map_count", "1048576\n"), **extra)
    done = subprocess.run(["bash", os.path.join(here, "..", "linux", "play.sh"), "--dry-run", *args], env=env,
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    printed = {line for line in done.stdout.splitlines() if re.match(r"(VICTORY_|PLAY_)[A-Z0-9_]+=", line)}
    return done, printed


def nvidia_files(d):
    """A folder as get-dlss.sh leaves it under VL_HOME, with an empty stand-in for the interposer."""
    folder = os.path.join(d, "vl", "nvidia-sdk", "Streamline", "bin", "x64")
    os.makedirs(folder, exist_ok=True)
    write(folder, "sl.interposer.dll", "")
    return folder


def as_wine_names(path):
    return "Z:" + os.path.realpath(path).replace("/", "\\")


class PlayChoices(unittest.TestCase):
    """play.sh's PLAY_RES and PLAY_DLSS: the switches `victory play` makes of --res and --dlss."""

    HERE = os.path.dirname(os.path.abspath(__file__))
    PICTURE_SWITCHES = ("VICTORY_NATIVE_1440P", "VICTORY_RENDER_1080P", "VICTORY_DLSS", "VICTORY_DLSS_MODE",
                        "VICTORY_STREAMLINE_DIR", "VICTORY_SCENE_NATIVE", "VICTORY_FRAMEGEN", "VICTORY_FSR_FRAMEGEN")

    def choices_list(self):
        with open(os.path.join(self.HERE, "..", "linux", "play-choices.txt")) as f:
            lines = [l for l in f.read().splitlines() if l.strip() and not l.startswith("#")]
        return [(tuple(name.split()), switches.split()) for name, switches in (l.split(":", 1) for l in lines)]

    def test_play_sh_turns_its_choices_into_the_launchers_switches(self):
        # One list holds both launchers: play.rs's own test holds settings() to it
        # (the_linux_launchers_choices_are_this_launchers), this one play.sh, for every console, picture size
        # and DLSS mode `victory play` takes, with NVIDIA's files there and not.
        with open(os.path.join(self.HERE, "..", "..", "apps", "victory", "src", "play.rs")) as f:
            play_rs = f.read()
        names = lambda const: re.findall(r'"([^"]*)"', re.search(  # noqa: E731
            r"^const " + const + r": \[&str; \d+\] = \[(.*)\];$", play_rs, re.M).group(1))
        resolutions, modes = names("RESOLUTIONS"), names("DLSS_MODES")
        self.assertEqual((len(resolutions), len(modes)), (3, 6))
        listed = self.choices_list()
        self.assertEqual([name for name, _ in listed],
                         [(c, r, m, f) for c in ("series-x", "series-s") for r in resolutions for m in modes
                          for f in ("files", "nofiles")])
        # (settings() is held to the same file, read into its test as it is.)
        self.assertIn('fn the_linux_launchers_choices_are_this_launchers() {\n'
                      '        let list = include_str!("../../../scripts/linux/play-choices.txt");', play_rs)
        for files in ("files", "nofiles"):
            with tempfile.TemporaryDirectory() as d:
                folder = nvidia_files(d) if files == "files" else None
                for console in ("series-x", "series-s"):
                    base, before = dry_run(d, "--" + console)
                    self.assertEqual(base.returncode, 0, base.stderr)
                    for (c, res, mode, f), switches in listed:
                        if (c, f) != (console, files):
                            continue
                        done, printed = dry_run(d, "--" + console, PLAY_RES=res, PLAY_DLSS=mode)
                        self.assertEqual(done.returncode, 0, done.stderr)
                        wanted = {s.replace("=DIR", "=" + as_wine_names(folder)) if folder else s for s in switches}
                        self.assertEqual(printed - before, wanted | {f"PLAY_RES={res}", f"PLAY_DLSS={mode}"},
                                         (c, res, mode, f))
                        self.assertEqual(before - printed, set(), "no default is taken away")
                        # Asked for and not there: said, as `victory play` says it.
                        self.assertEqual("NVIDIA's files are not there" in done.stderr, mode != "off" and not folder)

    def test_with_nothing_asked_nothing_of_the_picture_is_set(self):
        # The defaults are as before: the title's own picture, with NVIDIA's files there or not; and 4k
        # with DLSS off is the same as nothing asked.
        with tempfile.TemporaryDirectory() as d:
            _, bare = dry_run(d)
            nvidia_files(d)
            done, printed = dry_run(d)
            _, plain = dry_run(d, PLAY_RES="4k", PLAY_DLSS="off")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(printed, bare)
        for key in self.PICTURE_SWITCHES + PLAY_CHOICES:
            self.assertFalse(any(line.startswith(key + "=") for line in printed), key)
        self.assertEqual(plain - printed, {"PLAY_RES=4k", "PLAY_DLSS=off"})
        self.assertNotIn("note", done.stderr)
        # Neither is a default of the Linux launcher's own, which the report would then hide.
        linux = frames.linux_defaults(os.path.join(self.HERE, "..", "linux", "play.sh"))
        for key in self.PICTURE_SWITCHES:
            self.assertNotIn(key, linux)

    def test_a_choice_that_is_not_one_is_refused(self):
        with tempfile.TemporaryDirectory() as d:
            done, _ = dry_run(d, PLAY_RES="8k")
            self.assertEqual(done.returncode, 1)
            self.assertIn("ERROR: PLAY_RES=8k: not one of 1440 1080to1440 4k\n", done.stderr)
            done, _ = dry_run(d, PLAY_DLSS="fsr")
            self.assertEqual(done.returncode, 1)
            self.assertIn("ERROR: PLAY_DLSS=fsr: not one of off dlaa quality balanced performance ultraperformance\n",
                          done.stderr)

    def test_a_switch_set_by_hand_wins_and_the_folder_can_be_named(self):
        with tempfile.TemporaryDirectory() as d:
            nvidia_files(d)
            _, printed = dry_run(d, PLAY_DLSS="quality", VICTORY_DLSS_MODE="performance")
            self.assertIn("VICTORY_DLSS_MODE=performance", printed)
            self.assertIn("VICTORY_DLSS=1", printed)
        with tempfile.TemporaryDirectory() as d:
            other = os.path.join(d, "other folder")
            os.makedirs(other)
            # A folder named without the files in it: no DLSS, and said.
            done, printed = dry_run(d, PLAY_DLSS="quality", VICTORY_STREAMLINE_DIR=other)
            self.assertNotIn("VICTORY_DLSS=1", printed)
            self.assertIn("NVIDIA's files are not there", done.stderr)
            write(other, "sl.interposer.dll", "")
            done, printed = dry_run(d, PLAY_DLSS="quality", VICTORY_STREAMLINE_DIR=other)
            self.assertIn("VICTORY_DLSS=1", printed)
            # Handed to Wine by its own name for the folder, as the other folders are.
            self.assertIn("VICTORY_STREAMLINE_DIR=" + as_wine_names(other), printed)
            self.assertNotIn("note", done.stderr)
            # A Windows name is taken as it is: only the layer can look there.
            _, printed = dry_run(d, PLAY_DLSS="dlaa", VICTORY_STREAMLINE_DIR="C:\\nvidia")
            self.assertIn("VICTORY_STREAMLINE_DIR=C:\\nvidia", printed)
            self.assertIn("VICTORY_DLSS_MODE=dlaa", printed)


class PlayShDlss(unittest.TestCase):
    """A run of play.sh with DLSS asked for: what its log and report say of the setup."""

    run_play = PlaySh.run_play

    def head_and_report(self, d, **extra):
        # (A kernel that allows enough mappings: no note of play.sh's on that.)
        _, logs = self.run_play(d, MAX_MAP_COUNT_FILE=write(d, "max_map_count", "1048576\n"), **extra)
        with open(os.path.join(logs, "play-t.log")) as f:
            head = f.read()
        with open(os.path.join(logs, "play-t.report.txt")) as f:
            return head, f.read()

    def test_the_choices_and_a_missing_file_reach_the_log_and_the_report(self):
        with tempfile.TemporaryDirectory() as d:
            head, report = self.head_and_report(d, PLAY_RES="4k", PLAY_DLSS="quality")
        self.assertIn("# PLAY_DLSS=quality\n", head)
        self.assertIn("# PLAY_RES=4k\n", head)
        self.assertNotIn("# PLAY_STAMP", head)
        self.assertNotIn("# VICTORY_DLSS=", head)
        self.assertIn("# note: PLAY_DLSS=quality but NVIDIA's files are not there (no sl.interposer.dll): DLSS stays off",
                      head)
        self.assertIn("note: PLAY_DLSS=quality but NVIDIA's files are not there (no sl.interposer.dll): DLSS stays off "
                      "and the title's own upscaling runs; get-dlss.sh, beside play.sh, fetches them\n", report)
        self.assertIn("asked of play.sh: PLAY_DLSS=quality PLAY_RES=4k\n", report)
        self.assertIn("DLSS: not asked for\n", report)

    def test_a_prefix_without_ngx_is_said_and_one_with_it_is_not(self):
        # DLSS under Proton reaches NVIDIA's NGX through nvngx.dll and _nvngx.dll in the prefix's system32
        # and dxvk-nvapi's nvapi64.dll: looked for when DLSS is asked for, and only then.
        with tempfile.TemporaryDirectory() as d:
            nvidia_files(d)
            head, report = self.head_and_report(d, PLAY_DLSS="balanced")
        self.assertIn("# VICTORY_DLSS=1\n# VICTORY_DLSS_MODE=balanced\n", head)
        self.assertIn("# VICTORY_STREAMLINE_DIR=Z:\\", head)
        note = ("note: DLSS is asked for and the prefix's system32 has no nvngx.dll _nvngx.dll nvapi64.dll: Proton puts "
                "them there when it makes a prefix on a PC with the NVIDIA driver")
        self.assertIn("# " + note, head)
        self.assertIn(note, report)
        self.assertIn("switches beyond the defaults: VICTORY_DLSS=1 VICTORY_DLSS_MODE=balanced\n", report)
        self.assertIn("DLSS: no line at the start; no upscaling by DLSS counted\n", report)
        with tempfile.TemporaryDirectory() as d:
            nvidia_files(d)
            head, _ = self.head_and_report(d, PLAY_DLSS="balanced", system32=("nvngx.dll", "_nvngx.dll", "nvapi64.dll"))
        self.assertNotIn("# note:", head)
        with tempfile.TemporaryDirectory() as d:
            nvidia_files(d)
            head, _ = self.head_and_report(d, VICTORY_DLSS="1", system32=("nvngx.dll", "nvapi64.dll"))
        self.assertIn("system32 has no _nvngx.dll: Proton", head)
        with tempfile.TemporaryDirectory() as d:
            head, _ = self.head_and_report(d)
        self.assertNotIn("# note:", head)


class GetDlss(unittest.TestCase):
    """scripts/linux/get-dlss.sh: NVIDIA's files from the release's archive, kept only as the pinned bytes."""

    HERE = os.path.dirname(os.path.abspath(__file__))
    NAMES = ("sl.interposer.dll", "sl.common.dll", "sl.dlss.dll", "sl.dlss_g.dll", "sl.reflex.dll", "sl.pcl.dll",
             "nvngx_dlss.dll", "nvngx_dlssg.dll")

    def archive(self, d):
        """A stand-in for the release's archive: the listed names (not NVIDIA's bytes), a file not listed,
        another copy in the development folder, and the licence texts."""
        import zipfile
        path = os.path.join(d, "release.zip")
        with zipfile.ZipFile(path, "w") as z:
            for name in self.NAMES:
                z.writestr("bin/x64/" + name, "stand-in for " + name)
                z.writestr("bin/x64/development/" + name, "the development copy of " + name)
            z.writestr("bin/x64/sl.nis.dll", "not listed")
            z.writestr("bin/x64/nvngx_dlss.license.txt", "a licence")
            z.writestr("license.txt", "the SDK's licence")
        return path

    def pins(self, d, wrong=()):
        import hashlib
        lines = ["param(", "    [string]$StreamlineTag = 'v0.0.1',", ")", "$pinned = @{", "    'v0.0.1' = @{"]
        for name in self.NAMES:
            digest = hashlib.sha256(("stand-in for " + name).encode()).hexdigest().upper()
            lines.append(f"        '{name}' = '{'0' * 64 if name in wrong else digest}'")
        return write(d, "pins.ps1", "\r\n".join(lines + ["    }", "}", ""]))

    def fetch(self, d, **extra):
        import subprocess
        env = clean_env()
        env.update(VL_HOME=os.path.join(d, "vl"), STREAMLINE_ZIP=self.archive(d), **extra)
        return subprocess.run(["bash", os.path.join(self.HERE, "..", "linux", "get-dlss.sh")], env=env,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)

    def test_the_listed_files_are_kept_where_play_sh_looks(self):
        with tempfile.TemporaryDirectory() as d:
            done = self.fetch(d, PINS_FROM=self.pins(d))
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn("NVIDIA Streamline v0.0.1", done.stdout)
            folder = os.path.join(d, "vl", "nvidia-sdk", "Streamline", "bin", "x64")
            self.assertEqual(sorted(os.listdir(folder)), sorted(self.NAMES + ("nvngx_dlss.license.txt",)))
            with open(os.path.join(folder, "sl.interposer.dll")) as f:
                self.assertEqual(f.read(), "stand-in for sl.interposer.dll")
            self.assertTrue(os.path.isfile(os.path.join(d, "vl", "nvidia-sdk", "Streamline", "license.txt")))
            # An archive the caller named is the caller's: kept.
            self.assertTrue(os.path.isfile(os.path.join(d, "release.zip")))
            # And play.sh finds them there.
            _, printed = dry_run(d, PLAY_DLSS="quality")
            self.assertIn("VICTORY_STREAMLINE_DIR=" + as_wine_names(folder), printed)
            # A second time, nothing is unpacked.
            again = self.fetch(d, PINS_FROM=self.pins(d))
            self.assertEqual(again.returncode, 0, again.stderr)
            self.assertIn("all there already", again.stdout)

    def test_a_file_that_is_not_the_pinned_bytes_is_not_kept(self):
        with tempfile.TemporaryDirectory() as d:
            done = self.fetch(d, PINS_FROM=self.pins(d, wrong=("sl.dlss.dll", "sl.interposer.dll")))
            self.assertEqual(done.returncode, 1)
            self.assertIn("not kept: sl.interposer.dll sl.dlss.dll\n", done.stderr)
            folder = os.path.join(d, "vl", "nvidia-sdk", "Streamline", "bin", "x64")
            self.assertNotIn("sl.interposer.dll", os.listdir(folder))
            self.assertNotIn("sl.dlss.dll", os.listdir(folder))
            # Without the interposer, play.sh takes the folder as empty.
            done, printed = dry_run(d, PLAY_DLSS="quality")
            self.assertNotIn("VICTORY_DLSS=1", printed)

    def test_the_release_and_the_pins_are_the_windows_fetchers(self):
        # With the real list (scripts/get-nvidia-sdks.ps1), stand-ins are none of NVIDIA's files: all
        # eight are named and none is kept, which also shows the list and its release are read.
        with tempfile.TemporaryDirectory() as d:
            done = self.fetch(d)
            self.assertEqual(done.returncode, 1)
            self.assertIn("NVIDIA Streamline v2.14.16", done.stdout)
            self.assertIn("not NVIDIA's v2.14.16 files (missing, or not the pinned SHA-256), not kept: "
                          + " ".join(self.NAMES) + "\n", done.stderr)
            self.assertEqual(os.listdir(os.path.join(d, "vl", "nvidia-sdk", "Streamline", "bin", "x64")),
                             ["nvngx_dlss.license.txt"])

    def test_nvidias_files_stay_outside_the_repository(self):
        import subprocess
        inside = os.path.join(self.HERE, "nvidia-sdk")
        done = subprocess.run(["bash", os.path.join(self.HERE, "..", "linux", "get-dlss.sh"), "--to", inside],
                              env=clean_env(), stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
        self.assertEqual(done.returncode, 1)
        self.assertIn("is inside the repository", done.stderr)
        self.assertFalse(os.path.exists(inside))


if __name__ == "__main__":
    unittest.main()
