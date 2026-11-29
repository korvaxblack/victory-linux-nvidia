#!/usr/bin/env python3
"""Reads the benchmark logs victory.exe writes (crates/victory-gpu/src/framelog.rs).

  frames.py summary RUN.frametime.csv [--skip S] [--seconds S]
      frame-time spread of one run (VICTORY_FRAMETIME)
  frames.py compare --a A1.csv [A2.csv ...] --b B1.csv [B2.csv ...] [--skip S] [--seconds S]
      A against B; with repeats, each side is the mean of its runs, with the
      range of the runs beside it (the noise a difference has to beat)
  frames.py windows RUN.framelog.csv [--skip S] [--seconds S]
      per-second log (VICTORY_FRAMELOG): the mean of every column, and the
      peak of the memory columns

--skip drops the first S seconds (warm-up; default 10), --seconds keeps the
S seconds after that (default: all). Definitions:
  1% low   = 1000 / mean of the slowest 1 % of frame times (0.1% likewise)
  pNN      = the frame time NN % of frames are at or under (nearest rank)
Standard library only.
"""

import argparse
import csv
import math
import sys

MEMORY_COLUMNS = ("ram_resident_mb", "ram_commit_mb", "vram_used_mb", "shared_used_mb")


def complete_lines(path):
    """The file's lines, without a last one the run did not finish (the layer
    ends every line it writes with a line end)."""
    with open(path, newline="") as f:
        text = f.read()
    lines = text.split("\n")
    # The piece after the last line end: empty, or a line cut off.
    return [line.rstrip("\r") for line in lines[:-1]]


def read_times(path, skip_s=10.0, seconds=None):
    """Frame times (ms) of a VICTORY_FRAMETIME file, inside the kept span."""
    times = []
    rows = csv.DictReader(complete_lines(path))
    if rows.fieldnames is None or not {"at_us", "frame_us"} <= set(rows.fieldnames):
        raise ValueError(f"{path}: not a VICTORY_FRAMETIME file (want at_us,frame_us)")
    for row in rows:
        try:
            at_s = int(row["at_us"]) / 1e6
            frame_ms = int(row["frame_us"]) / 1e3
        except (TypeError, ValueError):
            continue  # not a frame's line
        if at_s < skip_s:
            continue
        if seconds is not None and at_s > skip_s + seconds:
            break
        times.append(frame_ms)
    return times


def percentile(sorted_ms, q):
    """Nearest-rank percentile of sorted values, q in [0, 100]."""
    if not sorted_ms:
        return math.nan
    rank = max(1, math.ceil(q / 100.0 * len(sorted_ms)))
    return sorted_ms[min(rank, len(sorted_ms)) - 1]


def low_fps(sorted_ms, share):
    """1000 / mean of the slowest `share` of frames (at least one frame)."""
    if not sorted_ms:
        return math.nan
    n = max(1, int(len(sorted_ms) * share))
    worst = sorted_ms[-n:]
    return 1000.0 / (sum(worst) / len(worst))


def summarize(times):
    """The numbers of one run, as an ordered list of (name, value)."""
    s = sorted(times)
    total_ms = sum(s)
    return [
        ("frames", float(len(s))),
        ("seconds", total_ms / 1000.0),
        ("fps", len(s) * 1000.0 / total_ms if total_ms > 0 else math.nan),
        ("median_ms", percentile(s, 50)),
        ("p95_ms", percentile(s, 95)),
        ("p99_ms", percentile(s, 99)),
        ("p99.9_ms", percentile(s, 99.9)),
        ("longest_ms", s[-1] if s else math.nan),
        ("low_1%_fps", low_fps(s, 0.01)),
        ("low_0.1%_fps", low_fps(s, 0.001)),
        ("over_50ms", float(sum(1 for t in s if t > 50))),
        ("over_100ms", float(sum(1 for t in s if t > 100))),
    ]


def read_windows(path, skip_s=10.0, seconds=None):
    """The rows of a VICTORY_FRAMELOG file inside the kept span, as dicts of floats."""
    rows = []
    reader = csv.DictReader(complete_lines(path))
    if reader.fieldnames is None or "at_s" not in reader.fieldnames:
        raise ValueError(f"{path}: not a VICTORY_FRAMELOG file (want at_s,...)")
    for row in reader:
        try:
            values = {k: float(v) for k, v in row.items() if k is not None}
        except (TypeError, ValueError):
            continue  # not a window's line
        if values["at_s"] < skip_s:
            continue
        if seconds is not None and values["at_s"] > skip_s + seconds:
            break
        rows.append(values)
    return rows


def window_means(rows):
    """Mean of every column, frame-weighted for per-frame ones; peaks of the memory columns."""
    if not rows:
        return [], []
    names = [k for k in rows[0] if k != "at_s"]
    frames = sum(r.get("frames", 0.0) for r in rows) or float(len(rows))
    means = []
    for name in names:
        if name in ("frames",) or name in MEMORY_COLUMNS or name.endswith("_pct") or name == "fps":
            means.append((name, sum(r[name] for r in rows) / len(rows)))
        else:
            # Per-frame averages of a window: weighted by its frames.
            means.append((name, sum(r[name] * r.get("frames", 1.0) for r in rows) / frames))
    peaks = [(name, max(r[name] for r in rows)) for name in MEMORY_COLUMNS if name in rows[0]]
    return means, peaks


def fmt(v):
    if isinstance(v, float) and math.isnan(v):
        return "-"
    if float(v).is_integer() and abs(v) < 1e12:
        return str(int(v))
    return f"{v:.2f}"


def table(lines, out):
    width = max((len(n) for n, *_ in lines), default=0)
    for name, *cells in lines:
        out.write(name.ljust(width) + "  " + "  ".join(c.rjust(12) for c in cells) + "\n")


def compare(a_runs, b_runs):
    """(name, A mean, A range, B mean, B range, B vs A %) per number."""
    def side(runs):
        sums = [summarize(t) for t in runs]
        out = {}
        for i, (name, _) in enumerate(sums[0]):
            vals = [s[i][1] for s in sums]
            out[name] = (sum(vals) / len(vals), min(vals), max(vals))
        return [n for n, _ in sums[0]], out

    names, a = side(a_runs)
    _, b = side(b_runs)
    rows = []
    for name in names:
        (am, alo, ahi), (bm, blo, bhi) = a[name], b[name]
        change = (bm - am) / am * 100.0 if am and not math.isnan(am) else math.nan
        rows.append((name, am, (alo, ahi), bm, (blo, bhi), change))
    return rows


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("summary", "windows"):
        q = sub.add_parser(name)
        q.add_argument("file")
        q.add_argument("--skip", type=float, default=10.0)
        q.add_argument("--seconds", type=float)
    c = sub.add_parser("compare")
    c.add_argument("--a", nargs="+", required=True)
    c.add_argument("--b", nargs="+", required=True)
    c.add_argument("--skip", type=float, default=10.0)
    c.add_argument("--seconds", type=float)
    args = p.parse_args(argv)
    out = sys.stdout

    if args.cmd == "summary":
        times = read_times(args.file, args.skip, args.seconds)
        if not times:
            sys.exit(f"{args.file}: no frames after the first {args.skip:g} s")
        table([(n, fmt(v)) for n, v in summarize(times)], out)
    elif args.cmd == "windows":
        rows = read_windows(args.file, args.skip, args.seconds)
        if not rows:
            sys.exit(f"{args.file}: no windows after the first {args.skip:g} s")
        means, peaks = window_means(rows)
        out.write(f"{len(rows)} windows; means (per-frame columns weighted by frames):\n")
        table([(n, fmt(v)) for n, v in means], out)
        out.write("peaks:\n")
        table([(n, fmt(v)) for n, v in peaks], out)
    else:
        a = [read_times(f, args.skip, args.seconds) for f in args.a]
        b = [read_times(f, args.skip, args.seconds) for f in args.b]
        for name, runs in (("A", zip(args.a, a)), ("B", zip(args.b, b))):
            for f, t in runs:
                if not t:
                    sys.exit(f"{name}: {f}: no frames after the first {args.skip:g} s")
        lines = [("", f"A ({len(a)})", "A range", f"B ({len(b)})", "B range", "B vs A")]
        for name, am, (alo, ahi), bm, (blo, bhi), change in compare(a, b):
            lines.append((
                name,
                fmt(am),
                f"{fmt(alo)}..{fmt(ahi)}" if len(a) > 1 else "",
                fmt(bm),
                f"{fmt(blo)}..{fmt(bhi)}" if len(b) > 1 else "",
                "-" if math.isnan(change) else f"{change:+.1f}%",
            ))
        table(lines, out)


if __name__ == "__main__":
    main()
