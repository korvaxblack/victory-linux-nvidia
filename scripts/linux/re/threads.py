"""The thread sampler of threads.sh: per-thread processor time and run-queue wait of one process over a span, read
from /proc/<pid>/task/*/stat and schedstat at its start and end, summed by thread group and written as Thread
records (type 28) in a side file in the record format of the harness (study §2.2; docs/reverse-engineering.md).

Read-only, from outside the process. Only group numbers, times and frame numbers reach the file; thread names
stay in memory unless --names lists them on the terminal.

    python3 threads.py --pid PID --out FILE [--seconds N] [--frames FIRST:LAST | --frametime CSV]
                       [--groups FILE] [--names]

VL_PROC: where /proc is (the tests' synthetic trees); VL_PROC_END: where the span's end is read, when not there.
"""

import argparse
import fnmatch
import os
import struct
import sys
import time

# The groups of record 28, in their numbers' order (victory_re::ThreadGroup).
GROUPS = (
    "title-main-workers",
    "title-other",
    "list",
    "submit",
    "wide",
    "relay-land",
    "heap-sync-records",
    "storage",
    "pipelines",
    "other-ours",
)
TITLE_OTHER = 1

# Built-in rules: a glob over the kernel's name of a thread (15 bytes at most, so victory-pipelines-3 is
# victory-pipelin) and its group; the first match wins. The title's main thread is ours to name (title-main, in
# the loader), and threads the title makes without a name of their own carry it on. A name no rule matches is the
# title's (title-other); the knowledge base's thread-groups.tsv sorts the title's own names locally.
RULES = (
    ("title-main", 0),
    ("victory-list-*", 2),
    ("victory-submit", 3),
    ("victory-wide-*", 4),
    ("victory-relay", 5),
    ("victory-land-*", 5),
    ("victory-under-*", 5),
    ("victory-late-wa*", 5),
    ("victory-heap-sy*", 6),
    ("victory-records*", 6),
    ("victory-views-*", 6),
    ("dstorage *", 7),
    ("victory-pipelin*", 8),
    ("victory-pieces", 8),
    ("victory-program*", 8),
    ("victory-known", 8),
    ("victory*", 9),
    ("main", 9),
    ("wine*", 9),
    ("vkd3d*", 9),
    ("dxvk*", 9),
    ("uploads ahead *", 9),
    ("mapping *", 9),
    ("slot check", 9),
    ("settings menu*", 9),
    ("probe-worker", 9),
    ("pop watch", 9),
    ("card accounting", 9),
    ("PlayStation pad*", 9),
)

# The record file (study §2.2): a 64-byte header, then records framed as type u8, version u8, body length u16.
MAGIC = b"VREC"
FORMAT = 1
HEADER_LEN = 64
FLAG_WINE = 1 << 1
THREAD_TYPE = 28
THREAD_VERSION = 1
THREAD_BODY = struct.Struct("<IIBQQ")  # first frame, last frame, group, processor ns, run-queue wait ns


def read_rules(path):
    """A thread-groups file: a glob, a tab, a group (its word or number) a line; # comments and blank lines skipped."""
    rules = []
    with open(path, encoding="utf-8") as f:
        for number, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line.strip() or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) != 2 or not parts[0]:
                raise ValueError(f"{path}: line {number}: a pattern, a tab and a group")
            word = parts[1].strip()
            if word in GROUPS:
                group = GROUPS.index(word)
            elif word.isdigit() and int(word) < len(GROUPS):
                group = int(word)
            else:
                raise ValueError(f"{path}: line {number}: no such group (one of {', '.join(GROUPS)}, or 0 to 9)")
            rules.append((parts[0], group))
    return rules


def group_of(name, rules=()):
    """The group of a thread by its name: the local rules first, then the built-in ones; else the title's."""
    for pattern, group in tuple(rules) + RULES:
        if fnmatch.fnmatchcase(name, pattern):
            return group
    return TITLE_OTHER


def parse_stat(text):
    """A thread's name and its processor ticks (user and system) from its stat line. The name is between the
    first '(' and the last ')': it may hold spaces and parentheses itself."""
    open_at, close_at = text.index("("), text.rindex(")")
    name = text[open_at + 1:close_at]
    fields = text[close_at + 2:].split()
    # utime and stime, fields 14 and 15 of stat: the 12th and 13th after the name.
    return name, int(fields[11]) + int(fields[12])


def read_tasks(proc, pid, hz=None):
    """Every thread of the process now: {tid: (name, processor ns, run-queue wait ns or None)}. Processor time
    from schedstat where the kernel gives it, else from stat's ticks."""
    hz = hz or os.sysconf("SC_CLK_TCK")
    tasks = {}
    root = os.path.join(proc, str(pid), "task")
    for tid in os.listdir(root):
        if not tid.isdigit():
            continue
        try:
            with open(os.path.join(root, tid, "stat"), encoding="utf-8", errors="replace") as f:
                name, ticks = parse_stat(f.read())
        except (OSError, ValueError, IndexError):
            continue  # ended between the listing and the read
        run_ns, wait_ns = ticks * 1_000_000_000 // hz, None
        try:
            with open(os.path.join(root, tid, "schedstat"), encoding="ascii") as f:
                parts = f.read().split()
            run_ns, wait_ns = int(parts[0]), int(parts[1])
        except (OSError, ValueError, IndexError):
            pass
        tasks[int(tid)] = (name, run_ns, wait_ns)
    return tasks


def span_by_group(start, end, rules=()):
    """Each group's threads, processor ns and run-queue wait ns between two readings, and what could not be
    counted: (groups {group: [threads, cpu_ns, wait_ns]}, threads ended during the span, threads without
    schedstat). A thread first seen at the end started during the span: all of its time is in it. A thread whose
    times went down is another one under a reused id, counted as new. The name at the end decides the group (a
    thread may be named after it starts)."""
    groups, without = {}, 0
    for tid, (name, run1, wait1) in end.items():
        before = start.get(tid)
        run0, wait0 = (before[1], before[2]) if before else (0, 0)
        if before and (run1 < run0 or (wait1 is not None and wait0 is not None and wait1 < wait0)):
            run0, wait0 = 0, 0
        if wait1 is None:
            without += 1
            wait = 0
        else:
            wait = wait1 - (wait0 or 0)
        g = groups.setdefault(group_of(name, rules), [0, 0, 0])
        g[0] += 1
        g[1] += run1 - run0
        g[2] += wait
    ended = sum(1 for tid in start if tid not in end)
    return groups, ended, without


def last_frame(path):
    """The last frame play.sh's frame-time file (frame,at_us,frame_us) holds now; 0 when it holds none. A last
    line without its end is being written: left out."""
    try:
        with open(path, encoding="ascii", errors="replace") as f:
            text = f.read()
    except OSError:
        return 0
    lines = text.split("\n")[:-1]  # the part after the last line end is not a whole line
    for line in reversed(lines):
        first = line.split(",", 1)[0].strip()
        if first.isdigit():
            return int(first)
    return 0


def header(start_us):
    """The side file's header: what the sampler cannot know (the build hash, the image, the console profile) is 0."""
    head = MAGIC + struct.pack("<HH", FORMAT, HEADER_LEN) + bytes(16) + struct.pack("<QIBBQ", 0, 0, 0, FLAG_WINE, start_us)
    return head + bytes(HEADER_LEN - len(head))


def thread_records(groups, first, last):
    """Record 28 for every group that had threads, in group order."""
    out = b""
    for group in sorted(groups):
        _, cpu_ns, wait_ns = groups[group]
        body = THREAD_BODY.pack(first, last, group, max(cpu_ns, 0), max(wait_ns, 0))
        out += struct.pack("<BBH", THREAD_TYPE, THREAD_VERSION, len(body)) + body
    return out


def read_side_file(data):
    """The side file back: (start time us, [(first, last, group, cpu_ns, wait_ns)]). Other types are skipped by
    their length, as any reader of the format does."""
    if data[:4] != MAGIC:
        raise ValueError("not a record file")
    _, head_len = struct.unpack_from("<HH", data, 4)
    (start_us,) = struct.unpack_from("<Q", data, 38)
    at, rows = head_len, []
    while at + 4 <= len(data):
        kind, _, length = struct.unpack_from("<BBH", data, at)
        body = data[at + 4:at + 4 + length]
        if len(body) < length:
            break  # cut off
        if kind == THREAD_TYPE:
            rows.append(THREAD_BODY.unpack_from(body))
        at += 4 + length
    return start_us, rows


def inside_checkout(path):
    """Whether the path lies in a directory that holds .victory-root (the checkout), or is one."""
    path = os.path.realpath(path)
    while True:
        if os.path.exists(os.path.join(path, ".victory-root")):
            return True
        parent = os.path.dirname(path)
        if parent == path:
            return False
        path = parent


def frames_arg(text):
    first, _, last = text.partition(":")
    if not (first.isdigit() and last.isdigit()) or int(last) < int(first) or int(last) >= 1 << 32:
        raise argparse.ArgumentTypeError("FIRST:LAST, two frame numbers")
    return int(first), int(last)


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("--pid", type=int, required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--seconds", type=float, default=60.0)
    p.add_argument("--frames", type=frames_arg)
    p.add_argument("--frametime")
    p.add_argument("--groups")
    p.add_argument("--names", action="store_true")
    a = p.parse_args(argv)
    if a.frames and a.frametime:
        p.error("--frames or --frametime, not both")
    if inside_checkout(os.path.dirname(os.path.abspath(a.out)) or "."):
        print(f"ERROR: {a.out} is inside the checkout (a .victory-root above it)", file=sys.stderr)
        return 1
    rules = read_rules(a.groups) if a.groups else []
    proc = os.environ.get("VL_PROC", "/proc")
    proc_end = os.environ.get("VL_PROC_END", proc)

    start_us = int(time.time() * 1_000_000)
    try:
        start = read_tasks(proc, a.pid)
    except OSError:
        print(f"ERROR: no process {a.pid}", file=sys.stderr)
        return 1
    frame0 = last_frame(a.frametime) if a.frametime else None
    print(f"threads  {len(start)} threads of process {a.pid}, {a.seconds:g} s")
    time.sleep(max(a.seconds, 0.0))
    try:
        end = read_tasks(proc_end, a.pid)
    except OSError:
        print(f"ERROR: process {a.pid} ended during the span", file=sys.stderr)
        return 1
    if a.frames:
        first, last = a.frames
    elif a.frametime:
        first, last = frame0, last_frame(a.frametime)
    else:
        first, last = 0, 0

    groups, ended, without = span_by_group(start, end, rules)
    data = header(start_us) + thread_records(groups, first, last)
    tmp = a.out + ".tmp"
    with open(tmp, "wb") as f:
        f.write(data)
    os.replace(tmp, a.out)

    frames = last - first
    print(f"frames   {first} to {last}" + ("" if frames > 0 else " (not known: per-frame figures left out)"))
    print(f"{'group':<20} {'threads':>7} {'cpu ms':>10} {'wait ms':>10}" + (f" {'cpu ms/frame':>13}" if frames > 0 else ""))
    for group in sorted(groups):
        n, cpu, wait = groups[group]
        row = f"{GROUPS[group]:<20} {n:>7} {cpu / 1e6:>10.1f} {wait / 1e6:>10.1f}"
        if frames > 0:
            row += f" {cpu / 1e6 / frames:>13.2f}"
        print(row)
    if ended:
        print(f"note     {ended} threads ended during the span: their time is not counted")
    if without:
        print(f"note     {without} threads without schedstat: no run-queue wait, processor time from ticks")
    if a.names:
        for name in sorted({t[0] for t in end.values()}):
            print(f"name     {GROUPS[group_of(name, rules)]:<20} {name}", file=sys.stderr)
    print(f"records  {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
