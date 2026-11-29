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
  frames.py report RUN.log
      what a test run's log (scripts/linux/play.sh) says, to paste as it is:
      the switches beyond the launcher's defaults and Wine's wait settings, the
      heap the layer ran on (VICTORY_HEAP), the frame line, refused and lost pipelines, pipelines from pieces, the
      readings the next ports wait for, and errors; from the per-second log
      beside it (RUN.framelog.csv, FRAMES=1), per frame over the run's 60 s
      after 10 s: Wine's calls on memory, the calls on events and semaphores,
      the heap's calls, the waits for the write trackers' locks, the refresh
      asked for, and the waits. Paths are left out.

--skip drops the first S seconds (warm-up; default 10), --seconds keeps the
S seconds after that (default: all). Definitions:
  1% low   = 1000 / mean of the slowest 1 % of frame times (0.1% likewise)
  pNN      = the frame time NN % of frames are at or under (nearest rank)
Standard library only.
"""

import argparse
import csv
import math
import os
import re
import statistics
import sys

MEMORY_COLUMNS = ("ram_resident_mb", "ram_commit_mb", "vram_used_mb", "shared_used_mb")
# Wine's calls the layer counts (VICTORY_WINE_COUNT=1; crates/victory-gpu/src/wincount.rs),
# a <name>_n and a <name>_ms column each, per frame.
WINE_CALLS = ("protect", "faults", "watch", "query", "map", "alloc")
# Counted beside them (framelog.rs `Counted`; the columns after vram_textures_mb).
# Kernel objects, a <name>_n and a <name>_ms column each: SetEvent and ReleaseSemaphore,
# ResetEvent. The WaitFor... calls have sync_wait_n alone: a wait's time is the wait's.
SYNC_CALLS = (("wakes", "sync_wake"), ("resets", "sync_reset"))
# The write trackers' locks, a <name>_wait_n and a <name>_wait_ms column each, all threads.
LOCK_WAITS = ("guards", "journal_read", "journal_note", "ranges")
# Where a frame's time goes and what it waits for, ms per frame (framelog.rs COLUMNS).
WAIT_COLUMNS = (
    "frame_ms", "preparing_ms", "copy_ms", "ask_ms", "flights_wait_ms", "gpu_wait_ms",
    "lock_wait_ms", "after_send_ms", "card_idle_ms",
)
# Wine's wait settings (Proton's own launcher sets all three; play.sh none).
WINE_SYNC = re.compile(r"(WINEFSYNC|WINEESYNC|WINENTSYNC)=(.*)$")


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


ANSI = re.compile(r"\x1b\[[0-9;]*m")
# A line of the layer's log: time, level, target, then the message and its fields.
TRACED = re.compile(r"^\S+\s+(TRACE|DEBUG|INFO|WARN|ERROR)\s+[\w:]+: (.*)$")
# Unix and Windows paths, of two parts or more.
PATHS = re.compile(r"(?:[A-Za-z]:\\|\\\\|~?/)[^\s,;:'\"()]+(?:[\\/][^\s,;:'\"()]+)+")
FRAME = re.compile(
    r"([\d.]+) fps, ([\d.]+) ms/frame .*?([\d.]+) draws/frame, dropped ([\d.]+) without a host pipeline \((\d+) being made\)"
)


# The line that names the heap the layer's allocator runs on (heap.rs, `line`).
HEAP_LINE = "the process's allocator: "


def scrub(text, most=400):
    """`text` without paths, cut to `most` characters."""
    text = PATHS.sub("<path>", text)
    return text if len(text) <= most else text[: most - 3] + "..."


def launcher_defaults(play_rs):
    """The switches `victory play` sets by default (apps/victory/src/play.rs,
    SETTINGS), as play.sh reads them."""
    try:
        with open(play_rs) as f:
            text = f.read()
    except OSError:
        return {}
    block = re.search(r"^const SETTINGS.*?^\];", text, re.S | re.M)
    pairs = re.findall(r'\("(VICTORY_[A-Z0-9_]+)", "([^"]*)"\)', block.group(0) if block else "")
    return dict(pairs)


def report(path, defaults):
    """The lines of a report on the run whose log is `path` (play.sh's)."""
    raw = complete_lines(path)
    lines = [ANSI.sub("", line) for line in raw]
    head = [line[2:] for line in lines if line.startswith("# ")]
    messages = []
    for line in lines:
        m = TRACED.match(line)
        if m:
            messages.append((m.group(1), m.group(2)))

    def last(*parts):
        found = [text for _, text in messages if all(p in text for p in parts)]
        return found[-1] if found else None

    def count(*parts):
        return sum(1 for _, text in messages if all(p in text for p in parts))

    out = ["victory run report (scripts/bench/frames.py report)"]
    built = next((h for h in head if "victory-linux play.sh," in h), None)
    if built:
        out.append("build: " + scrub(built.split("victory-linux play.sh, ", 1)[1]))
    proton = next((h for h in head if h.startswith("proton ")), None)
    if proton:
        version = re.search(r"\(([^)]*)\)", proton)
        out.append("proton: " + scrub(version.group(1) if version else "?"))
    sync = sorted(f"{m.group(1)}={m.group(2)}" for m in map(WINE_SYNC.match, head) if m)
    out.append("wine wait settings: " + (" ".join(sync) if sync else "none set"))
    switches = []
    for h in head:
        m = re.match(r"(VICTORY_[A-Z0-9_]+)=(.*)$", h)
        if not m or PATHS.search(m.group(2)) or m.group(2).startswith("/"):
            continue
        if defaults.get(m.group(1)) != m.group(2):
            switches.append(f"{m.group(1)}={m.group(2)}")
    out.append("switches beyond the defaults: " + (" ".join(switches) if switches else "none"))
    # (crates/victory-gpu/src/heap.rs says it once, with the first frame line.)
    heap = last(HEAP_LINE)
    out.append(
        "heap: " + (scrub(heap.split(HEAP_LINE, 1)[1]) if heap else "no line (a build before VICTORY_HEAP, or no frame line)")
    )

    frames = [FRAME.search(text) for _, text in messages]
    frames = [f for f in frames if f]
    if frames:
        kept = frames[-60:]
        med = lambda i: statistics.median(float(f.group(i)) for f in kept)  # noqa: E731
        out.append(
            f"frame line ({len(frames)} in all; median of the last {len(kept)}): {med(1):.1f} fps, "
            f"{med(2):.1f} ms/frame, {med(3):.0f} draws/frame, dropped {med(4):.0f} without a host pipeline, "
            f"{kept[-1].group(5)} being made at the end"
        )
    else:
        out.append("frame line: none (did the title reach a frame?)")

    mesh = count("host mesh pipeline refused")
    other = count("host pipeline refused")  # (the mesh line reads "host mesh pipeline refused")
    out.append(
        f"pipelines refused by the host: {mesh} mesh, {other} other; {count('0x80070057')} lines with 0x80070057; "
        f"{count('making ended its worker')} whose making ended its worker"
    )
    calls = {}
    for _, text in messages:
        if "a pipeline creation method that is not implemented" in text:
            slot = re.search(r"slot=(0x[0-9a-f]+)", text)
            n = re.search(r"calls=(\d+)", text)
            if slot and n:
                calls[slot.group(1)] = max(calls.get(slot.group(1), 0), int(n.group(1)))
    if calls:
        out.append(
            "creation methods answered 'not implemented', calls (logged at 1-4 and powers of two): "
            + ", ".join(f"{k} {v}+" for k, v in sorted(calls.items()))
        )
    pieces = last("pipelines from pieces:")
    if pieces:
        out.append("pieces: " + scrub(pieces.split("pipelines from pieces: ", 1)[1]))
        reasons = []
        for _, text in messages:
            if "a pipeline is not made from its pieces:" in text:
                why = text.split("a pipeline is not made from its pieces: ", 1)[1].split(" (logged once", 1)[0]
                if why not in reasons:
                    reasons.append(why)
        for why in reasons:
            out.append("  refused: " + scrub(why, 200))
        out.append(f"  pipelines from pieces named with dropped draws: {count('a pipeline from pieces has no host pipeline')}")
    gpu_only = last("VICTORY_GPU_ONLY=check:")
    if gpu_only:
        out.append("GPU_ONLY check: " + scrub(gpu_only))

    by_address = last("title memory by address:", "copies in all")
    m = by_address and re.search(r"(\d+) copies in all; per frame ([\d.]+) dispatches that read", by_address)
    out.append(
        "R1 memory by address: " + (f"{m.group(1)} copies in all, {m.group(2)} dispatches that read per frame" if m else "no line")
    )
    merged = last("title bytes put in under flights' shader writes per frame")
    m = merged and re.search(r"([\d.]+) pages looked at", merged)
    out.append("R2 merges: " + (f"{m.group(1)} pages looked at per frame" if m else "no line"))
    split = last("preparing per frame, the submitting thread:")
    m = split and re.search(r"refreshes ([\d.]+) in ([\d.]+) flushes of ([\d.]+)", split)
    out.append(
        "R3 refreshes: "
        + (f"{m.group(1)} in {m.group(2)} flushes of {m.group(3)} per frame" if m else "no line")
        + " (send_ms: frames.py windows on the framelog)"
    )

    out.extend(per_frame(path))

    errors = [text for level, text in messages if level == "ERROR"]
    problems = [line for line in lines if "panicked" in line or "device removed" in line]
    out.append(f"errors: {len(errors)} ERROR lines, {len(problems)} lines with a panic or a device removal")
    shown = []
    for text in errors + [ANSI.sub("", p) for p in problems]:
        text = scrub(text, 240)
        if text not in shown:
            shown.append(text)
    for text in shown[:5]:
        out.append("  " + text)
    return out


def timed(label, n, ms):
    """`label`'s calls a frame, their ms and what one costs."""
    each = f", {ms / n * 1000:.0f} us each" if n > 0 else ""
    return f"{label} {n:.0f} ({ms:.1f} ms{each})"


def counted_beside(means, span):
    """Lines on what VICTORY_WINE_COUNT=1 counts beside Wine's calls on memory, from a
    framelog's means: each line whose columns the file has."""
    has = lambda *names: all(name in means for name in names)  # noqa: E731
    out = []
    if has("sync_wait_n", *(f"{name}_{kind}" for _, name in SYNC_CALLS for kind in ("n", "ms"))):
        calls = [timed(label, means[f"{name}_n"], means[f"{name}_ms"]) for label, name in SYNC_CALLS]
        out.append(
            f"kernel objects per frame ({span}): " + "; ".join(calls) + f"; waits {means['sync_wait_n']:.0f} (not timed)"
        )
    if has("heap_alloc_n", "heap_free_n"):
        out.append(
            f"heap calls per frame ({span}): {means['heap_alloc_n']:.0f} allocations, {means['heap_free_n']:.0f} frees"
        )
    if has(*(f"{name}_wait_{kind}" for name in LOCK_WAITS for kind in ("n", "ms"))):
        waits = [f"{name} {means[f'{name}_wait_n']:.0f} ({means[f'{name}_wait_ms']:.2f} ms)" for name in LOCK_WAITS]
        out.append(f"lock waits per frame, all threads ({span}): " + "; ".join(waits))
    if has("refresh_asked_mb", "copy_mb"):
        out.append(
            f"refresh asked for per frame ({span}): {means['refresh_asked_mb']:.1f} MB, copied {means['copy_mb']:.1f} MB"
        )
    if not out:
        out.append(
            "kernel objects, heap calls, lock waits, refresh asked for: not in this framelog (a build before these columns)"
        )
    return out


def per_frame(log_path, skip_s=10.0, seconds=60.0):
    """Lines on the per-second log beside a run's log (play.sh names it RUN.framelog.csv):
    Wine's calls, what is counted beside them and the waits, per frame, over the span
    playtest.sh compares."""
    beside = log_path[: -len(".log")] + ".framelog.csv" if log_path.endswith(".log") else None
    if not beside or not os.path.exists(beside):
        return ["per frame: no framelog beside the log (FRAMES=1 writes it)"]
    try:
        rows = read_windows(beside, skip_s, seconds)
    except ValueError:
        rows = []
    if not rows:
        return [f"per frame: no framelog lines after the first {skip_s:g} s"]
    means = dict(window_means(rows)[0])
    span = f"{len(rows)} s after {skip_s:g} s"
    out = []
    if any(means.get(f"{name}_n", 0.0) > 0 for name in WINE_CALLS):
        parts = []
        for name in WINE_CALLS:
            n, ms = means.get(f"{name}_n"), means.get(f"{name}_ms")
            if n is None or ms is None:
                continue
            parts.append(timed(name, n, ms))
        out.append(f"Wine calls per frame ({span}): " + "; ".join(parts))
        out.extend(counted_beside(means, span))
    else:
        out.append(f"Wine calls per frame ({span}): not counted (VICTORY_WINE_COUNT=1, which FRAMES=1 sets)")
    waits = [f"{c[: -len('_ms')]} {means[c]:.1f}" for c in WAIT_COLUMNS if c in means]
    if waits:
        out.append(f"ms per frame ({span}): " + ", ".join(waits))
    return out


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    for name in ("summary", "windows"):
        q = sub.add_parser(name)
        q.add_argument("file")
        q.add_argument("--skip", type=float, default=10.0)
        q.add_argument("--seconds", type=float)
    r = sub.add_parser("report")
    r.add_argument("file")
    c = sub.add_parser("compare")
    c.add_argument("--a", nargs="+", required=True)
    c.add_argument("--b", nargs="+", required=True)
    c.add_argument("--skip", type=float, default=10.0)
    c.add_argument("--seconds", type=float)
    args = p.parse_args(argv)
    out = sys.stdout

    if args.cmd == "report":
        here = os.path.dirname(os.path.abspath(__file__))
        defaults = launcher_defaults(os.path.join(here, "..", "..", "apps", "victory", "src", "play.rs"))
        out.write("\n".join(report(args.file, defaults)) + "\n")
        return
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
