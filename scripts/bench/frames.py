#!/usr/bin/env python3
"""Reads the benchmark logs victory.exe writes (crates/victory-gpu/src/framelog.rs).

  frames.py summary RUN.frametime.csv [--skip S] [--seconds S | --last S [--end-skip E]]
      frame-time spread of one run (VICTORY_FRAMETIME)
  frames.py compare --a A1.csv [A2.csv ...] --b B1.csv [B2.csv ...] [--skip S] [--seconds S | --last S [--end-skip E]]
      A against B; with repeats, each side is the mean of its runs, with the
      range of the runs beside it (the noise a difference has to beat); with
      a per-second log beside every file (RUN.framelog.csv), the draws a frame
      over the same span too: two runs that measured different scenes show it
  frames.py windows RUN.framelog.csv [--skip S] [--seconds S | --last S [--end-skip E]]
      per-second log (VICTORY_FRAMELOG): the mean of every column, and the
      peak of the memory columns
  frames.py report RUN.log
      what a test run's log (scripts/linux/play.sh) says, to paste as it is:
      the switches beyond the launcher's defaults and Wine's wait settings, the
      heap the layer ran on (VICTORY_HEAP), the frame line, refused and lost pipelines, pipelines from pieces, the
      readings the next ports wait for, and errors; from the per-second log
      beside it (RUN.framelog.csv, FRAMES=1), per frame over the run's last 60 s
      (ending 2 s before its end): Wine's calls on memory, the calls on events and semaphores,
      the heap's calls, the waits for the write trackers' locks, the refresh
      asked for, and the waits. Paths are left out.

--skip drops the first S seconds (warm-up; default 10), --seconds keeps the
S seconds after that (default: all). --last S keeps instead the S seconds that
end --end-skip E seconds (default 2: the quitting) before the file's last line.
A run whose title screen and load take as long as the player takes is measured
there: scripts/linux/playtest.sh's runs end with their measured minute.
Definitions:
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
# The submitting thread's split, ms per frame (framelog.rs COLUMNS; host.rs SPLIT), in the
# order a submission does its parts: ahead of preparing, preparing, then the send.
SUBMIT_COLUMNS = (
    "lock_wait_ms", "plan_ms", "flights_wait_ms", "ask_ms", "ask_finding_ms", "under_flights_ms", "steps_ms",
    "refresh_ms", "copies_fills_ms", "snapshots_ms", "card_copies_ms", "heaps_ms", "send_ms", "after_send_ms",
)
# The processor plan's counters (2026-12-02): two parts inside those columns, the line of
# submissions and its thread, the title's waits for it and the list threads.
FINER_COLUMNS = ("prelude_ms", "walks_ms")
LINE_COLUMNS = (
    "line_busy_ms", "line_busy_direct_ms", "line_busy_compute_ms", "line_busy_copy_ms", "line_unfold_ms",
    "line_wait_lists_ms", "title_room_ms", "title_present_ms", "thin_calls", "thin_ms",
)
# The grey stand-in (standin.rs, ReVIctory review 2026-12-02): title slots draws read through tables while
# they showed it, a frame, by reason; the longest a slot had shown it in a window; the slots showing it at
# a window's end, by reason (a level, not per frame).
STANDIN_REASONS = ("waits", "away", "room", "upload", "lists", "refused", "stale")
STANDIN_COLUMNS = (
    ("standin_read_n",) + tuple(f"standin_read_{why}_n" for why in STANDIN_REASONS)
    + ("standin_longest_ms", "standin_slots") + tuple(f"standin_slots_{why}" for why in STANDIN_REASONS)
)
# The same slots by cause (standin.rs CAUSE_NAMES: the reasons told finer, by where in the layer the slot
# was left with the stand-in), at a window's end, then the age of the oldest slot of each cause (ms). A
# diagnostics build counts them; another writes zeros.
#   queued       a placed texture's view, written and not looked at by the texture pass since
#   object       a texture object with no host copy yet (made at its first use)
#   pass_time, pass_bytes, pass_room, pass_memory
#                the texture pass took the slot and stopped before it: out of its time, out of the frame's
#                bytes, the card having no room, or memory refusing an upload (the PC's commit reserve, a
#                staging buffer or a block of the texture pool not to be had)
#   unmapped     none of its memory was mapped at the pass's look (not streamed in yet)
#   gone         its memory went after it was shown
#   card_full    held back by the pass: no room on the card
#   evicted      its host copy was evicted
#   upload       its upload has not run yet
#   lists        lists sent before its texture was made may still run
#   refused      the host made no view of it (a format, kind or size no host copy is made of)
#   stale        its memory holds another texture's view now
STANDIN_CAUSES = (
    "queued", "object", "pass_time", "pass_bytes", "pass_room", "pass_memory", "unmapped", "gone", "card_full",
    "evicted", "upload", "lists", "refused", "stale",
)
STANDIN_CAUSE_COLUMNS = (
    tuple(f"standin_cause_{cause}" for cause in STANDIN_CAUSES)
    + tuple(f"standin_cause_{cause}_ms" for cause in STANDIN_CAUSES)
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


# --last's span ends this many seconds before a file's last line: the seconds
# of quitting (Alt+F4, the title suspending) are not the run's.
END_SKIP_S = 2.0


def in_span(points, skip_s=10.0, seconds=None, last=None, end_skip=END_SKIP_S):
    """The values of `points` ((seconds, value), in time order) inside the kept span:
    after the first `skip_s` seconds (`seconds` of them, or all), or with `last`,
    the `last` seconds that end `end_skip` seconds before the last point."""
    if last is not None:
        if not points:
            return []
        stop = points[-1][0] - end_skip
        return [v for at_s, v in points if stop - last < at_s <= stop]
    kept = []
    for at_s, v in points:
        if at_s < skip_s:
            continue
        if seconds is not None and at_s > skip_s + seconds:
            break
        kept.append(v)
    return kept


def span_words(skip_s=10.0, seconds=None, last=None, end_skip=END_SKIP_S):
    """The kept span, in words for a message."""
    if last is not None:
        return f"the last {last:g} s ending {end_skip:g} s before the end"
    if seconds is not None:
        return f"the {seconds:g} s after the first {skip_s:g} s"
    return f"what follows the first {skip_s:g} s"


def read_times(path, skip_s=10.0, seconds=None, last=None, end_skip=END_SKIP_S):
    """Frame times (ms) of a VICTORY_FRAMETIME file, inside the kept span ([`in_span`])."""
    points = []
    rows = csv.DictReader(complete_lines(path))
    if rows.fieldnames is None or not {"at_us", "frame_us"} <= set(rows.fieldnames):
        raise ValueError(f"{path}: not a VICTORY_FRAMETIME file (want at_us,frame_us)")
    for row in rows:
        try:
            at_s = int(row["at_us"]) / 1e6
            frame_ms = int(row["frame_us"]) / 1e3
        except (TypeError, ValueError):
            continue  # not a frame's line
        points.append((at_s, frame_ms))
    return in_span(points, skip_s, seconds, last, end_skip)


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


def read_windows(path, skip_s=10.0, seconds=None, last=None, end_skip=END_SKIP_S):
    """The rows of a VICTORY_FRAMELOG file inside the kept span ([`in_span`]), as dicts of floats."""
    points = []
    reader = csv.DictReader(complete_lines(path))
    if reader.fieldnames is None or "at_s" not in reader.fieldnames:
        raise ValueError(f"{path}: not a VICTORY_FRAMELOG file (want at_s,...)")
    for row in reader:
        try:
            values = {k: float(v) for k, v in row.items() if k is not None}
        except (TypeError, ValueError):
            continue  # not a window's line
        points.append((values["at_s"], values))
    return in_span(points, skip_s, seconds, last, end_skip)


def framelog_beside(path):
    """The per-second log play.sh writes beside a run's frame times or log
    (RUN.frametime.csv, RUN.log: RUN.framelog.csv), if there is one."""
    for end in (".frametime.csv", ".log"):
        if path.endswith(end):
            beside = path[: -len(end)] + ".framelog.csv"
            return beside if os.path.exists(beside) else None
    return None


def draws_beside(path, skip_s=10.0, seconds=None, last=None, end_skip=END_SKIP_S):
    """The draws a frame over the kept span, from the per-second log beside a
    run's frame times; None without one, or without a draws column."""
    beside = framelog_beside(path)
    if not beside:
        return None
    try:
        rows = read_windows(beside, skip_s, seconds, last, end_skip)
    except ValueError:
        return None
    if not rows or "draws" not in rows[0]:
        return None
    return dict(window_means(rows)[0]).get("draws")


def compare_draws(a_paths, b_paths, **span):
    """The row compare adds when every file has a per-second log beside it: the
    draws a frame of each side, as compare's rows are, or None."""
    a = [draws_beside(p, **span) for p in a_paths]
    b = [draws_beside(p, **span) for p in b_paths]
    if not a or not b or any(v is None for v in a + b):
        return None
    am, bm = sum(a) / len(a), sum(b) / len(b)
    change = (bm - am) / am * 100.0 if am else math.nan
    return ("draws/frame (framelog)", am, (min(a), max(a)), bm, (min(b), max(b)), change)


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
# victory.exe's line on the title's executable (apps/victory/src/run.rs): the label of
# a known build (victory-game's KNOWN_BUILDS) or "unknown", and the BLAKE3 hash.
TITLE_BUILD = re.compile(r"^build\s+(.+?) \(([0-9a-fA-F]{64})\)\s*$")
# A frame line's list of what the draws dropped without a host pipeline were aimed
# at (host.rs; the diag build), the most per frame first.
DROPPED_AT = re.compile(r"^dropped ([\d.]+)/frame without a host pipeline: (.+)$")
# How many of those the report names.
DROPPED_SHOWN = 10
# VICTORY_GPU_TIMING (copystat.rs): the card's time over all commands, then the heaviest
# commands by pipeline, one line each, after every frame line.
CARD_BY_COMMAND_ALL = "the card's time by command (timing run), all "
CARD_BY_COMMAND = re.compile(
    r"the card's time by command \(timing run\): ([\d.]+) ms a frame in ([\d.]+) commands a frame, "
    r"the longest ([\d.]+) ms: (.+)$"
)
# How many of the heaviest commands the report names.
CARD_COMMANDS_SHOWN = 10
# victory.exe's line on what the run draws (apps/victory/src/run.rs, `picture_line`): the
# output's size, the scene's (or that it is not known) and who makes the one from the other.
PICTURE = re.compile(r"^picture\s+output (\d+x\d+), scene (.+?), by (.+?)\s*$")
# play.sh's choices of the picture's size and the upscaler, in its log's head.
PLAY_CHOICE = re.compile(r"(PLAY_RES|PLAY_DLSS)=(.*)$")
# victory.exe's line on DLSS at its start, when DLSS or frame generation was asked for (run.rs).
UPSCALING = re.compile(r"^upscaling\s+DLSS (on|asked, not available|off), frame generation (on|asked, not available|off)")
# The layer's lines on DLSS at work (crates/victory-gpu/src/streamline.rs): the sizes of an
# upscaling it took, said at the first and whenever they change; and, with every frame line,
# how many it took, failed at or left to the title's own upscaler.
DLSS_RECORDED = "DLSS: upscaling recorded in place of the title's FidelityFX"
DLSS_SIZES = re.compile(r"render=\[(\d+), (\d+)\] output=\[(\d+), (\d+)\] mode=(.+?) asked=")
DLSS_PER_FRAME = re.compile(
    r"DLSS per frame: ([\d.]+) upscalings by DLSS, ([\d.]+) failed, ([\d.]+) left to the title's FidelityFX "
    r"\((\d+) by DLSS so far\)"
)


def picture_lines(head, lines, messages):
    """The report's lines on the render size and the upscaler a run used: what victory.exe
    said it draws, what play.sh was asked for, and what DLSS did, all from the log."""
    asked = sorted(f"{m.group(1)}={m.group(2)}" for m in map(PLAY_CHOICE.match, head) if m)
    asked = "; asked of play.sh: " + (" ".join(asked) if asked else "nothing (PLAY_RES and PLAY_DLSS unset)")
    said = [m for m in map(PICTURE.match, lines) if m]
    if said:
        m = said[-1]
        out = [f"picture: output {m.group(1)}, scene {scrub(m.group(2), 60)}, by {scrub(m.group(3), 60)}{asked}"]
    else:
        out = ["picture: no line (a build before it, or victory.exe did not get to the title)" + asked]
    start = next((m for m in map(UPSCALING.match, lines) if m), None)
    wanted = any(re.match(r"VICTORY_DLSS=1$", h) for h in head)
    took = [m for m in (DLSS_PER_FRAME.search(text) for _, text in messages) if m]
    sizes = [m for m in (DLSS_SIZES.search(text) for _, text in messages if DLSS_RECORDED in text) if m]
    if start is None and not wanted and not took:
        out.append("DLSS: not asked for")
        return out
    parts = [f"{start.group(1)} at the start" if start else "no line at the start"]
    if sizes:
        w, h, ow, oh, mode = sizes[-1].groups()
        parts.append(f"a {w}x{h} scene to {ow}x{oh} (mode {mode})" + (f", {len(sizes)} sizes in the run" if len(sizes) > 1 else ""))
    if took:
        kept = took[-60:]
        med = lambda i: statistics.median(float(m.group(i)) for m in kept)  # noqa: E731
        parts.append(
            f"a frame {med(1):.2f} upscalings by DLSS, {med(2):.2f} failed, {med(3):.2f} left to the title's own "
            f"upscaler (median of the last {len(kept)} lines; {took[-1].group(4)} by DLSS in all)"
        )
    else:
        parts.append("no upscaling by DLSS counted")
    out.append("DLSS: " + "; ".join(parts))
    # Why not, in the layer's own words: Streamline's warnings (the files, the signature, the card, the driver).
    if not (start and start.group(1) == "on"):
        why = [text for level, text in messages if level in ("WARN", "ERROR") and text.startswith("Streamline: ")]
        for text in why[:3]:
            out.append("  " + scrub(text, 300))
    return out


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


def linux_defaults(play_sh):
    """The switches scripts/linux/play.sh sets by default on Linux beyond the launcher's
    table (`default VICTORY_... "value"` lines; values with a path or a variable left out)."""
    try:
        with open(play_sh) as f:
            text = f.read()
    except OSError:
        return {}
    return dict(re.findall(r'^\s*default (VICTORY_[A-Z0-9_]+) "([^"$/]*)"\s*$', text, re.M))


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
    # The bytes that ran (play.sh names victory.exe by its SHA-256): the checkout above
    # need not be what built them.
    exe = next((h for h in head if h.startswith("exe sha256 ")), None)
    out.append("exe: " + (scrub(exe[len("exe "):]) if exe else "not named (a play.sh from before it named the exe)"))
    proton = next((h for h in head if h.startswith("proton ")), None)
    if proton:
        version = re.search(r"\(([^)]*)\)", proton)
        out.append("proton: " + scrub(version.group(1) if version else "?"))
    # Whether the launcher knew the title's executable: only a known build gets its patches,
    # the stall watchdog's among them.
    title = next((m for m in map(TITLE_BUILD.match, lines) if m), None)
    if title is None:
        out.append("title: no build line (did victory.exe read the title?)")
    elif title.group(1) == "unknown":
        out.append(
            f"title: an unknown build (BLAKE3 {title.group(2).lower()}): no title patches, so the stall watchdog stays armed"
        )
    else:
        out.append(
            f"title: the known build ({scrub(title.group(1), 80)}): its patches, the stall watchdog's among them "
            "(VICTORY_KEEP_WATCHDOG keeps the watchdog)"
        )
    # The loader's glass patch (glass_ssr.rs, VICTORY_GLASS_SSR): whether it took. A build before it logs nothing.
    glass = last("glass SSR: ")
    if glass:
        said = glass.split("glass SSR: ", 1)[1]
        if said.startswith("off,"):
            state = "off"
        elif "pre-pass mask patched" in said:
            state = "patched: glass takes the screen-space pre-pass"
        elif "another build" in said:
            state = "not patched: the title's bytes there are not the ones expected (another build?)"
        else:
            state = scrub(said, 200)
        out.append("glass reflections (VICTORY_GLASS_SSR): " + state)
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
    # What play.sh said of the run's setup (a default it left off, and why).
    for h in head:
        if h.startswith("note: "):
            out.append(scrub(h, 300))
    # The render size and the upscaler the run used.
    out.extend(picture_lines(head, lines, messages))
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
    aimed = {}
    for _, text in messages:
        m = DROPPED_AT.match(text)
        if m:
            why = scrub(m.group(2), 160)
            aimed[why] = max(aimed.get(why, 0.0), float(m.group(1)))
    if aimed:
        out.append(
            f"dropped draws by what they were aimed at ({len(aimed)} named; the most per frame in any frame line, "
            f"the first {min(len(aimed), DROPPED_SHOWN)}):"
        )
        for why, n in sorted(aimed.items(), key=lambda kv: (-kv[1], kv[0]))[:DROPPED_SHOWN]:
            out.append(f"  {n:.1f}/frame {why}")
    else:
        out.append("dropped draws by what they were aimed at: no line (the diag build logs them with its frame lines)")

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
    # VICTORY_UPCOPY_CHECK=1 (host/upcheck.rs): its last word in flight and at rest, and how
    # many copies it named.
    sent = last("up-copy check: ", "sent up again")
    if sent:
        older = count("up-copy check: older values sent up")
        out.append(f"up-copy check: {scrub(sent.split('up-copy check: ', 1)[1], 240)} (the last); {older} lines name older values sent up")
    rest = last("up-copy check at rest: ")
    if rest:
        stale = count("up-copy check at rest, stale:")
        out.append(f"up-copy check at rest: {scrub(rest.split('up-copy check at rest: ', 1)[1], 240)} (the last); {stale} stale copies named")
    misplaced = count("up-copy check, a copy out of place") + count("up-copy check, copies out of place")
    if misplaced:
        out.append(f"up-copy check: {misplaced} lines on copies out of place")
    # The card's own work (VICTORY_CARD_SPANS=1, host/spans.rs): the frame line's clock counts
    # time with work of ours queued, waits included; these stamps count the card working.
    stamps = last("the card's own stamps per frame:")
    if stamps:
        out.append("card stamps (the last): " + scrub(stamps.split("the card's own stamps per frame: ", 1)[1], 300))
    # The layer's own lists, timed on the card (VICTORY_OWN_STAMPS=1, host/ownstamps.rs): the work no command of the
    # title's carries, which gputiming leaves out (notes/CARD-TIME-PLAN.md 3).
    own = last("the layer's own lists on the card per frame:")
    if own:
        out.append("our own lists on the card (the last): " + scrub(own.split("the layer's own lists on the card per frame: ", 1)[1], 300))
    # Aliased R9G9B9E5 views read in place (VICTORY_ALIAS_CAST=1, texture.rs): what the device offers, then per frame.
    offer = last("aliased R9G9B9E5 views read in place (VICTORY_ALIAS_CAST=1): what the host device offers")
    if offer:
        out.append("alias cast offered: " + scrub(offer.split(": what the host device offers", 1)[1].strip(" :"), 200))
    cast = last("aliased views per frame (VICTORY_ALIAS_CAST=1):")
    if cast:
        out.append("alias cast per frame (the last): " + scrub(cast.split("aliased views per frame (VICTORY_ALIAS_CAST=1): ", 1)[1], 200))
    out.extend(card_by_command(messages))
    # The heap timing fixes (ReVIctory review 2026-12-02): who carried the heap's buffer refreshes
    # (aside.rs, VICTORY_SWEEP_FIRST), and the texture passes rounds of the heaps' records asked for
    # (descriptor/host.rs, VICTORY_TEXTURES_AT_ONCE). Logged only while they did something.
    swept = last("the heap's buffers, per frame (VICTORY_SWEEP_FIRST): ")
    if swept:
        out.append("heap buffers per frame (the last): " + scrub(swept.split("(VICTORY_SWEEP_FIRST): ", 1)[1], 300))
    asked = last("texture passes asked for as slots were written (VICTORY_TEXTURES_AT_ONCE), per frame: ")
    if asked:
        out.append("texture passes asked for per frame (the last): " + scrub(asked.split(", per frame: ", 1)[1], 300))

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
    out.extend(threads_lines(path))
    out.extend(ab_lines(head, messages))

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


def card_by_command(messages):
    """The report's lines on VICTORY_GPU_TIMING: the card's time over all commands as the
    last frame line gave it, and the heaviest commands of that line, the heaviest first."""
    at = max((i for i, (_, text) in enumerate(messages) if CARD_BY_COMMAND_ALL in text), default=None)
    if at is None:
        return []
    out = ["card time by command (the last): " + scrub(messages[at][1].split(CARD_BY_COMMAND_ALL, 1)[1], 400)]
    # (Other threads' lines can fall between them: the ones after the last total are its batch.)
    heaviest = [m for m in (CARD_BY_COMMAND.search(text) for _, text in messages[at + 1:]) if m]
    for m in heaviest[:CARD_COMMANDS_SHOWN]:
        out.append(f"  {float(m.group(1)):.2f} ms in {float(m.group(2)):.1f} a frame (longest {float(m.group(3)):.2f}): "
                   + scrub(m.group(4), 200))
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


def submitting_lines(means, span):
    """Lines on the submitting thread's split and on the line of submissions, from a
    framelog's means: each line whose columns the file has."""
    has = lambda *names: all(name in means for name in names)  # noqa: E731
    m = lambda name: f"{means[name]:.1f}"  # noqa: E731
    out = []
    if has(*SUBMIT_COLUMNS):
        steps = f"steps {m('steps_ms')} (refreshes {m('refresh_ms')}, copies and fills {m('copies_fills_ms')}"
        if has(*FINER_COLUMNS):
            steps += f", preludes {m('prelude_ms')}"
        out.append(
            f"submitting thread ms per frame ({span}): lock {m('lock_wait_ms')}, plan {m('plan_ms')}, flights "
            f"{m('flights_wait_ms')}, ask {m('ask_ms')} (finding {m('ask_finding_ms')}), under flights "
            f"{m('under_flights_ms')}, {steps}), snapshots {m('snapshots_ms')}, card copies {m('card_copies_ms')}, "
            f"heaps {m('heaps_ms')}, send {m('send_ms')}; after send {m('after_send_ms')}"
            + (f"; walks over the lists' steps {m('walks_ms')} (inside these)" if has(*FINER_COLUMNS) else "")
        )
    if has(*LINE_COLUMNS):
        out.append(
            f"line of submissions ms per frame ({span}): its thread busy {m('line_busy_ms')} (drawing "
            f"{m('line_busy_direct_ms')}, compute {m('line_busy_compute_ms')}, copy {m('line_busy_copy_ms')}), taking "
            f"lists out {m('line_unfold_ms')}, stood for lists being translated {m('line_wait_lists_ms')}; the title "
            f"waited {m('title_room_ms')} for room, {m('title_present_ms')} at presents; list threads "
            f"{means['thin_calls']:.0f} calls in {m('thin_ms')} (all threads)"
        )
    elif out:
        out.append("line of submissions: not in this framelog (a build before these columns)")
    return out


def standin_lines(rows, means, span):
    """The report's line on the grey stand-in, from a framelog's rows in the span and their means: the
    slots draws read while they showed it, a frame (the means, by reason); the longest a slot had shown
    it (the most of any window); the slots that showed it at the span's last window (by reason). None of
    a build before these columns."""
    if not rows or any(name not in rows[0] for name in STANDIN_COLUMNS):
        return []
    last = max(rows, key=lambda row: row["at_s"])
    longest = max(row["standin_longest_ms"] for row in rows)
    reads = ", ".join(f"{why} {means[f'standin_read_{why}_n']:.1f}" for why in STANDIN_REASONS)
    slots = ", ".join(f"{why} {last[f'standin_slots_{why}']:.0f}" for why in STANDIN_REASONS)
    return [
        f"the grey stand-in ({span}): {means['standin_read_n']:.1f} title slots a frame read through tables while "
        f"they showed it ({reads}); the longest a slot had shown it {longest:.0f} ms; "
        f"{last['standin_slots']:.0f} slots showed it at the span's end ({slots})"
    ] + standin_cause_lines(rows, span)


def standin_cause_lines(rows, span):
    """The report's line on why slots showed the grey stand-in, from a framelog's rows in the span: for each
    cause that had a slot at some window's end, the slots it had at a window's end (the mean of the windows,
    each counted once: a level, not per frame, and the most of any window) and the age of the oldest slot of
    that cause (the most of any window). None of a build before these columns; said so of a build that does
    not count them (slots showed the stand-in and no cause has one)."""
    if not rows or any(name not in rows[0] for name in STANDIN_CAUSE_COLUMNS):
        return []
    parts = []
    for cause in STANDIN_CAUSES:
        slots = [row[f"standin_cause_{cause}"] for row in rows]
        if max(slots) > 0:
            oldest = max(row[f"standin_cause_{cause}_ms"] for row in rows)
            parts.append(f"{cause} {sum(slots) / len(slots):.1f} (most {max(slots):.0f}, oldest {oldest:.0f} ms)")
    if parts:
        return [f"stand-ins by cause ({span}): slots that showed it at a window's end, " + "; ".join(parts)]
    if any(row.get("standin_slots", 0) > 0 for row in rows):
        return [f"stand-ins by cause ({span}): not counted (a diagnostics build counts them)"]
    return [f"stand-ins by cause ({span}): no slot showed it at a window's end"]


# The span of the report's lines per frame: the minute a playtest run ends with.
REPORT_LAST_S = 60.0


def per_frame(log_path, skip_s=10.0, seconds=60.0, last=REPORT_LAST_S, end_skip=END_SKIP_S):
    """Lines on the per-second log beside a run's log (play.sh names it RUN.framelog.csv):
    Wine's calls, what is counted beside them and the waits, per frame, over the span
    playtest.sh compares (the run's last minute; with `last` None, `seconds` after `skip_s`)."""
    beside = framelog_beside(log_path) if log_path.endswith(".log") else None
    if not beside:
        return ["per frame: no framelog beside the log (FRAMES=1 writes it)"]
    try:
        rows = read_windows(beside, skip_s, seconds, last, end_skip)
    except ValueError:
        rows = []
    if not rows:
        return [f"per frame: no framelog lines in {span_words(skip_s, seconds, last, end_skip)}"]
    means = dict(window_means(rows)[0])
    if last is not None:
        span = f"last {len(rows)} s, ending {end_skip:g} s before the end"
    else:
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
    out.extend(submitting_lines(means, span))
    out.extend(standin_lines(rows, means, span))
    return out


# A phase of VICTORY_AB (ab.rs), as the layer logs it at the phase's end.
AB_PHASE = re.compile(
    r"^A/B phase (\d+) bits (\d+) on \[([^\]]*)\]: (\d+) frames, mean ([\d.]+) ms, median ([\d.]+), "
    r"p90 ([\d.]+), (\d+) draws a frame"
)
# Phases with fewer draws a frame are not the world (the title screen, loading): left out.
AB_WORLD_DRAWS = 1000


def ab_lines(head, messages):
    """The report's lines on VICTORY_AB's turns (switches on and off while the title runs, so one
    run measures both sides in the same scene): per switch, its phases with it on against the
    phases with it off in each full cycle, as the frame time's change; and the fps of each
    combination. Only phases in the world, and only cycles whose every phase is."""
    asked = next((h.split("=", 1)[1] for h in head if h.startswith("VICTORY_AB=")), None)
    if not asked:
        return []
    parts = [p.strip() for p in asked.split(",")]
    switches = [p for p in parts[1:] if p]
    if not switches:
        return []
    phases = []
    for level, text in messages:
        m = AB_PHASE.match(text)
        if m:
            number, bits, frames, mean, draws = int(m.group(1)), int(m.group(2)), int(m.group(4)), float(m.group(5)), int(m.group(8))
            phases.append((number, bits, frames, mean, draws))
    size = 1 << len(switches)
    cycles = {}
    for number, bits, frames, mean, draws in phases:
        cycles.setdefault(number // size, {})[bits] = (frames, mean, draws)
    full = [c for _, c in sorted(cycles.items())
            if len(c) == size and all(f > 0 and d >= AB_WORLD_DRAWS for f, _, d in c.values())]
    title = f"A/B turns ({parts[0]} s a phase; {' '.join(switches)}): {len(full)} full cycles in the world"
    if len(full) < 2:
        return [title + " (too few to say: stay longer in the world)"]
    out = [title + f", phases under {AB_WORLD_DRAWS} draws a frame left out"]

    def mean_ms(cycle, keep):
        chosen = [(f, m) for bits, (f, m, _) in cycle.items() if keep(bits)]
        frames = sum(f for f, _ in chosen)
        return sum(f * m for f, m in chosen) / frames if frames else math.nan

    for k, switch in enumerate(switches):
        changes = [100.0 * (mean_ms(c, lambda b: b >> k & 1) / mean_ms(c, lambda b: not b >> k & 1) - 1.0) for c in full]
        mean = statistics.mean(changes)
        sd = statistics.stdev(changes)
        faster = sum(1 for c in changes if c < 0)
        out.append(f"  {switch} on against off: frame time {mean:+.1f} % (sd {sd:.1f} % over {len(changes)} cycles; "
                   f"faster in {faster} of {len(changes)})")
    names = []
    for bits in range(size):
        frames = sum(c[bits][0] for c in full)
        ms = sum(c[bits][0] * c[bits][1] for c in full) / frames
        on = [s for k, s in enumerate(switches) if bits >> k & 1] or ["none"]
        names.append(f"{'+'.join(on)} {1000.0 / ms:.2f} fps")
    out.append("  combinations: " + "; ".join(names))
    return out


def read_threads(path):
    """play.sh's threads file (FRAMES=1): the clock's ticks a second, and the threads' rows:
    per sample its time, the process ("title" or "wineserver"), the thread's id and name, its
    processor ticks so far (user and system) and the CPU it last ran on (None in a file from
    before that column)."""
    hz, rows = 100.0, []
    for line in complete_lines(path):
        if line.startswith("# hz "):
            hz = float(line.split()[2])
            continue
        parts = line.split(",")
        if len(parts) not in (5, 6) or parts[0] == "at_s" or parts[1] not in ("title", "wineserver"):
            continue
        try:
            cpu = int(parts[5]) if len(parts) == 6 and parts[5] != "" else None
            rows.append((float(parts[0]), parts[1], parts[2], parts[3], int(parts[4]), cpu))
        except ValueError:
            continue
    return hz, rows


def cpu_list(text):
    """A kernel CPU list (0-7,16-23) as a set of numbers."""
    cpus = set()
    for part in text.split(","):
        if "-" in part:
            low, high = part.split("-", 1)
            cpus.update(range(int(low), int(high) + 1))
        elif part.strip():
            cpus.add(int(part))
    return cpus


def read_machine(path):
    """From the same file: the CPUs that share each L3 (a die each on a processor of two dies),
    in order of their first CPU; each CPU's clock per sample, (time, cpu, kHz); and the
    processor's temperature per sample, (time, sensor, milli-degrees)."""
    groups, clocks, temps = [], [], []
    for line in complete_lines(path):
        if line.startswith("# l3 "):
            try:
                groups.append(cpu_list(line[len("# l3 "):].strip()))
            except ValueError:
                pass
            continue
        parts = line.split(",")
        if len(parts) != 6 or parts[1] not in ("clock", "temp"):
            continue
        try:
            if parts[1] == "clock":
                clocks.append((float(parts[0]), int(parts[2]), int(parts[4])))
            else:
                temps.append((float(parts[0]), parts[2], int(parts[4])))
        except ValueError:
            continue
    return sorted((g for g in groups if g), key=min), clocks, temps


def thread_group(kind, name):
    """A thread's group in the lines: wineserver's threads as one; else its name, a number at
    its end made a star (victory-list-3: victory-list-*)."""
    if kind == "wineserver":
        return "wineserver"
    return re.sub(r"\d+$", "*", name) if re.search(r"\D\d+$", name) else name


def threads_span(rows, last=REPORT_LAST_S, end_skip=END_SKIP_S):
    """The sample times in the run's last `last` s, ending `end_skip` s before the title's last
    sample; None if the title's process was never seen."""
    title = sorted({r[0] for r in rows if r[1] == "title"})
    if not title:
        return None
    end = title[-1] - end_skip
    return sorted({r[0] for r in rows if end - last <= r[0] <= end})


def thread_shares(path, last=REPORT_LAST_S, end_skip=END_SKIP_S):
    """Per group of threads, the processor over the run's last `last` s, ending `end_skip` s
    before the title's last sample, in % of one core: (seconds, [(group, threads, all, the
    busiest one)] busiest group first), or (0, []) with fewer than two samples in the span."""
    hz, rows = read_threads(path)
    times = threads_span(rows, last, end_skip)
    if times is None:
        return None
    if len(times) < 2:
        return 0.0, []
    seconds = times[-1] - times[0]
    first, final = {}, {}
    for t, kind, tid, name, ticks, _ in rows:
        if not times[0] <= t <= times[-1]:
            continue
        key = (kind, tid)
        first.setdefault(key, (t, ticks, name))
        final[key] = (t, ticks, name)
    groups = {}
    for key, (_, ticks0, _) in first.items():
        _, ticks1, name = final[key]
        pct = (ticks1 - ticks0) / hz / seconds * 100.0
        g = groups.setdefault(thread_group(key[0], name), [0, 0.0, 0.0])
        g[0] += 1
        g[1] += pct
        g[2] = max(g[2], pct)
    shares = sorted(((name, n, total, most) for name, (n, total, most) in groups.items()), key=lambda g: -g[2])
    return seconds, shares


def die_shares(rows, times, groups, wanted):
    """Per group of threads in `wanted`, the share of its processor time spent on each die:
    the ticks between two samples go to the die of the CPU the later one found it on."""
    die_of = {cpu: i for i, group in enumerate(groups) for cpu in group}
    by_thread = {}
    for t, kind, tid, name, ticks, cpu in rows:
        if times[0] <= t <= times[-1]:
            by_thread.setdefault((kind, tid), []).append((t, ticks, cpu, name))
    out = {}
    for key, samples in by_thread.items():
        group = thread_group(key[0], samples[-1][3])
        if group not in wanted:
            continue
        on = out.setdefault(group, [0] * len(groups))
        for (_, ticks0, _, _), (_, ticks1, cpu, _) in zip(samples, samples[1:]):
            if cpu in die_of and ticks1 > ticks0:
                on[die_of[cpu]] += ticks1 - ticks0
    return out


def machine_lines(path, shares, last=REPORT_LAST_S, end_skip=END_SKIP_S):
    """The report's lines on where the busiest threads ran, by die, and on the clocks and the
    temperature, over the same span as the shares; each only where the file has it."""
    _, rows = read_threads(path)
    times = threads_span(rows, last, end_skip)
    if not times or len(times) < 2:
        return []
    groups, clocks, temps = read_machine(path)
    span = f"last {times[-1] - times[0]:.0f} s"
    out = []
    shown = [g[0] for g in shares[:4]]
    if len(groups) > 1 and any(r[5] is not None for r in rows):
        placed = die_shares(rows, times, groups, set(shown))
        dies = ", ".join(f"die {i + 1} = CPUs {cpu_ranges(g)}" for i, g in enumerate(groups))
        parts = []
        for name in shown:
            ticks = placed.get(name)
            if not ticks or sum(ticks) == 0:
                continue
            parts.append(f"{name} " + ", ".join(f"die {i + 1} {100.0 * n / sum(ticks):.0f} %" for i, n in enumerate(ticks)))
        if parts:
            out.append(f"where the busiest threads ran ({span}; {dies}): " + "; ".join(parts))
    in_span = [c for c in clocks if times[0] <= c[0] <= times[-1]]
    in_temps = [x for x in temps if times[0] <= x[0] <= times[-1]]
    heat = []
    if in_span:
        mean = sum(c[2] for c in in_span) / len(in_span) / 1e6
        by_die = []
        if len(groups) > 1:
            for i, g in enumerate(groups):
                mine = [c[2] for c in in_span if c[1] in g]
                if mine:
                    by_die.append(f"die {i + 1} {sum(mine) / len(mine) / 1e6:.2f}")
        heat.append(f"clocks mean {mean:.2f} GHz" + (f" ({', '.join(by_die)})" if by_die else "")
                    + f", lowest {min(c[2] for c in in_span) / 1e6:.2f}")
    if in_temps:
        heat.append(f"{in_temps[0][1]} mean {sum(x[2] for x in in_temps) / len(in_temps) / 1000:.0f} C, "
                    f"highest {max(x[2] for x in in_temps) / 1000:.0f} C")
    if heat:
        out.append(f"the processor ({span}): " + "; ".join(heat))
    return out


def cpu_ranges(cpus):
    """A set of CPU numbers as a kernel CPU list (0-7,16-23)."""
    out, run = [], []
    for c in sorted(cpus):
        if run and c == run[-1] + 1:
            run.append(c)
            continue
        if run:
            out.append(f"{run[0]}-{run[-1]}" if len(run) > 1 else str(run[0]))
        run = [c]
    if run:
        out.append(f"{run[0]}-{run[-1]}" if len(run) > 1 else str(run[0]))
    return ",".join(out)


# Groups named in the report's line; the rest are summed.
THREAD_GROUPS_SHOWN = 8


def threads_lines(log_path, last=REPORT_LAST_S, end_skip=END_SKIP_S):
    """The report's lines on processor time by thread, from the threads file beside a run's
    log: the shares, then where the busiest threads ran and the clocks, where it has them."""
    if not log_path.endswith(".log") or not os.path.exists(log_path[: -len(".log")] + ".threads.csv"):
        return ["processor by thread: no threads file beside the log (FRAMES=1 writes it)"]
    path = log_path[: -len(".log")] + ".threads.csv"
    shares = thread_shares(path, last, end_skip)
    if shares is None:
        return ["processor by thread: the title's process was never seen (no process ran '<exe> run'?)"]
    seconds, groups = shares
    if not groups:
        return ["processor by thread: under two samples in the run's last minute"]
    span = f"last {seconds:.0f} s, ending {end_skip:g} s before the title's end"
    def one(name, n, total, most):  # noqa: E306
        return f"{name} {total:.0f}" + (f" ({n} threads, the busiest {most:.0f})" if n > 1 else "")
    shown = [one(*g) for g in groups[:THREAD_GROUPS_SHOWN]]
    rest = groups[THREAD_GROUPS_SHOWN:]
    if rest:
        shown.append(f"{len(rest)} other groups {sum(g[2] for g in rest):.0f} ({sum(g[1] for g in rest)} threads)")
    every = sum(g[2] for g in groups)
    out = [f"processor by thread, % of one core ({span}): " + "; ".join(shown) + f"; all {every:.0f} ({every / 100:.1f} cores)"]
    return out + machine_lines(path, groups, last, end_skip)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    def spans(q):
        q.add_argument("--skip", type=float, default=10.0)
        q.add_argument("--seconds", type=float)
        q.add_argument("--last", type=float, help="the S seconds that end --end-skip before the file's end")
        q.add_argument("--end-skip", type=float, default=END_SKIP_S)

    for name in ("summary", "windows"):
        q = sub.add_parser(name)
        q.add_argument("file")
        spans(q)
    r = sub.add_parser("report")
    r.add_argument("file")
    c = sub.add_parser("compare")
    c.add_argument("--a", nargs="+", required=True)
    c.add_argument("--b", nargs="+", required=True)
    spans(c)
    args = p.parse_args(argv)
    out = sys.stdout
    if args.cmd != "report" and args.last is not None and args.seconds is not None:
        p.error("--last and --seconds are two spans: name one")
    span = {} if args.cmd == "report" else dict(
        skip_s=args.skip, seconds=args.seconds, last=args.last, end_skip=args.end_skip)
    words = "" if args.cmd == "report" else span_words(**span)

    if args.cmd == "report":
        here = os.path.dirname(os.path.abspath(__file__))
        defaults = launcher_defaults(os.path.join(here, "..", "..", "apps", "victory", "src", "play.rs"))
        defaults.update(linux_defaults(os.path.join(here, "..", "linux", "play.sh")))
        out.write("\n".join(report(args.file, defaults)) + "\n")
        return
    if args.cmd == "summary":
        times = read_times(args.file, **span)
        if not times:
            sys.exit(f"{args.file}: no frames in {words}")
        table([(n, fmt(v)) for n, v in summarize(times)], out)
    elif args.cmd == "windows":
        rows = read_windows(args.file, **span)
        if not rows:
            sys.exit(f"{args.file}: no windows in {words}")
        means, peaks = window_means(rows)
        out.write(f"{len(rows)} windows; means (per-frame columns weighted by frames):\n")
        table([(n, fmt(v)) for n, v in means], out)
        out.write("peaks:\n")
        table([(n, fmt(v)) for n, v in peaks], out)
    else:
        a = [read_times(f, **span) for f in args.a]
        b = [read_times(f, **span) for f in args.b]
        for name, runs in (("A", zip(args.a, a)), ("B", zip(args.b, b))):
            for f, t in runs:
                if not t:
                    sys.exit(f"{name}: {f}: no frames in {words}")
        lines = [("", f"A ({len(a)})", "A range", f"B ({len(b)})", "B range", "B vs A")]
        rows = compare(a, b)
        draws = compare_draws(args.a, args.b, **span)
        if draws:
            rows.append(draws)
        for name, am, (alo, ahi), bm, (blo, bhi), change in rows:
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
