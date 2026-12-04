#!/usr/bin/env python3
"""The `perf mem` join of the reverse-engineering harness (component C; study/re-build-spec.md, record type 12).

Joins the samples of a `perf mem record` session of the title's process with the run's record file
(`VICTORY_RE=<dir>`, `re-<stamp>.vre`): every load or store sampled in the title's code gets its site (the
instruction's offset in the title's image) and the context key of the chunk its data address lay in at that time.
Out: one AccessSample record (type 12: site u32, chunk key u64, loads u32, stores u32) a (site, key), in a side
file of the record file's format (its header, copied, then the records), next to the record file by default.

  perf script -i perf.data -F tid,time,event,addr,data_src,ip > perf.txt
  perf_mem_join.py <dir>/re-<stamp>.vre perf.txt [-o <dir>/re-<stamp>.samples.vre]
                   [--offset-us N | --offset-file <dir>/perf-mem-<stamp>.data.offset | --untimed]

The text: per sample, a time ("12345.678901:"), the event ("cpu/mem-loads,ldlat=30/P:", "ibs_op//:"), then the
data address first and the instruction's address last (bare hex; `data_src` and `weight` between them are fine,
`sym`, `dso` and `phys_addr` are not). Loads and stores are told apart by `data_src` ("OP LOAD", "OP STORE"), else
by the event's name. "-" reads the text from standard input.

Time: a chunk lives from the last Frame record before its Chunk record to the first Frame record after its
ChunkEnd record (the record file's clock: Unix microseconds, or microseconds since the header's start time). perf's
times are taken for Unix time when they are (perf recorded with `-k CLOCK_REALTIME`), or perf's time plus
`--offset-us`, or plus the `offset_us` line of the file perf_mem.sh writes beside the data when it chose the clock
(`--offset-file`). Otherwise, and with `--untimed`, chunks are matched over the whole run. An address several chunks
held is given to the innermost; where those are alike in size and differ in key, the sample is ambiguous and
counted, not given.

Malformed lines are counted, not fatal. Facts only: offsets, keys and counts; no symbol, no byte of the title. The
side file is written only outside the checkout (a folder with `.victory-root` above it is refused).
Standard library only. Tests: python3 -m unittest (in this folder).
"""

import argparse
import bisect
import os
import re
import struct
import sys
from dataclasses import dataclass, field

# The record file (study/re-build-spec.md §2.2), little-endian, packed as listed there.
MAGIC = b"VREC"
HEADER = struct.Struct("<4sHH16sQIBBQ")  # magic, version, header length, build hash, image base and size,
# console profile, flags, start time (Unix us); reserved bytes up to the header length (64)
HEADER_LEN = 64
FRAME_OF = struct.Struct("<BBH")  # type, version, body length
FRAME = struct.Struct("<IQIHBI")  # 1: frame, time us, draws, submissions, phase, dropped
CHUNK = struct.Struct("<IIQHIQQQIB6II")  # 2: id, frame, key, entry, kind, flags, address, size, parent, chain
# length, chain, protection
CHUNK_END = struct.Struct("<IIB")  # 3: id, frame, how
SAMPLE = struct.Struct("<IQII")  # 12: site, key, loads, stores
T_FRAME, T_CHUNK, T_CHUNK_END, T_SAMPLE = 1, 2, 3, 12
NEVER = float("inf")
U32 = 0xFFFF_FFFF

# A sample's time, and a bare hex number.
TIME = re.compile(r"^(\d+)\.(\d+):$")
HEX = re.compile(r"^(?:0x)?([0-9a-fA-F]+)$")


@dataclass
class Chunk:
    id: int
    key: int
    at: int
    end: int
    born: float  # us
    ended: float = NEVER


@dataclass
class Run:
    header: bytes
    base: int
    size: int
    start_us: int
    chunks: list
    counts: dict = field(default_factory=dict)


def read_run(path):
    """The record file at `path`: its header, image, and chunks with their lifetimes. Unknown record types are
    passed over by length; a cut-off last record ends the reading."""
    with open(path, "rb") as f:
        data = f.read()
    if len(data) < HEADER.size or data[:4] != MAGIC:
        raise ValueError(f"{path}: not a record file")
    _, version, header_len, _, base, size, _, _, start_us = HEADER.unpack_from(data)
    if version < 1 or header_len < HEADER.size or header_len > len(data):
        raise ValueError(f"{path}: a header this script does not read (version {version}, length {header_len})")
    counts = {"records": 0, "unknown": 0, "short": 0, "cut_off": 0}
    chunks = {}
    ending = []  # chunks ended since the last frame
    now = float(start_us)
    pos = header_len
    while pos < len(data):
        if pos + FRAME_OF.size > len(data):
            counts["cut_off"] += 1
            break
        kind, _, length = FRAME_OF.unpack_from(data, pos)
        body = data[pos + FRAME_OF.size : pos + FRAME_OF.size + length]
        if len(body) < length:
            counts["cut_off"] += 1
            break
        pos += FRAME_OF.size + length
        counts["records"] += 1
        known = {T_FRAME: FRAME, T_CHUNK: CHUNK, T_CHUNK_END: CHUNK_END}.get(kind)
        if known is None:
            counts["unknown"] += 1
            continue
        if len(body) < known.size:
            counts["short"] += 1
            continue
        if kind == T_FRAME:
            time_us = FRAME.unpack_from(body)[1]
            # (Since the start, if it is less than half the start's Unix time.)
            now = float(time_us + start_us if start_us and time_us < start_us // 2 else time_us)
            for c in ending:
                c.ended = now
            ending = []
        elif kind == T_CHUNK:
            cid, _, key, _, _, _, at, size_, *_ = CHUNK.unpack_from(body)
            chunks[cid] = Chunk(cid, key, at, at + size_, now)
        else:
            c = chunks.get(CHUNK_END.unpack_from(body)[0])
            if c is not None and c.ended == NEVER and all(e is not c for e in ending):
                ending.append(c)
    return Run(data[:header_len], base, size, start_us, [c for c in chunks.values() if c.end > c.at], counts)


class Index:
    """The chunks by address, for the chunk that held an address at a time."""

    def __init__(self, chunks, timed=True):
        self.chunks = sorted(chunks, key=lambda c: (c.at, c.id))
        self.starts = [c.at for c in self.chunks]
        self.reach = []  # the farthest end of the chunks up to each
        far = 0
        for c in self.chunks:
            far = max(far, c.end)
            self.reach.append(far)
        self.timed = timed
        self.pages = {}

    def _holding(self, page):
        """The chunks with some of 4 KiB page `page` (looked for once a page)."""
        got = self.pages.get(page)
        if got is None:
            lo, hi = page << 12, (page + 1) << 12
            got = []
            j = bisect.bisect_left(self.starts, hi) - 1
            while j >= 0 and self.reach[j] > lo:
                c = self.chunks[j]
                if c.end > lo:
                    got.append(c)
                j -= 1
            self.pages[page] = got
        return got

    def lookup(self, addr, t):
        """(key, None) for the chunk that held `addr` at `t` (us; None: any time), else (None, why): "none" or
        "ambiguous"."""
        live = [c for c in self._holding(addr >> 12) if c.at <= addr < c.end and (t is None or not self.timed or c.born <= t < c.ended)]
        if not live:
            return None, "none"
        least = min(c.end - c.at for c in live)
        keys = {c.key for c in live if c.end - c.at == least}
        if len(keys) != 1:
            return None, "ambiguous"
        return keys.pop(), None


def parse_line(line):
    """A sample of `perf script` text: (time us, event, data address, instruction address, "load" or "store" or
    None). None for a line that is no sample."""
    tokens = line.split()
    for i, token in enumerate(tokens):
        m = TIME.match(token)
        if m:
            break
    else:
        return None
    if i + 1 >= len(tokens) or not tokens[i + 1].endswith(":") or len(tokens[i + 1]) < 2:
        return None
    seconds, fraction = m.groups()
    us = int(seconds) * 1_000_000 + int(fraction[:6].ljust(6, "0"))
    event = tokens[i + 1][:-1]
    rest = tokens[i + 2 :]
    numbers = [int(h.group(1), 16) for h in map(HEX.match, rest) if h]
    if len(numbers) < 2:
        return None
    text = " ".join(rest)
    if "OP LOAD" in text:
        kind = "load"
    elif "OP STORE" in text:
        kind = "store"
    elif "load" in event.lower():
        kind = "load"
    elif "store" in event.lower():
        kind = "store"
    else:
        kind = None
    return us, event, numbers[0], numbers[-1], kind


def join(run, lines, offset_us=None, untimed=False):
    """The rows {(site, key): [loads, stores]} of the samples in `lines`, and the counts of what was left out."""
    index = Index(run.chunks, timed=not untimed)
    rows = {}
    counts = dict.fromkeys(
        ["lines", "samples", "loads", "stores", "malformed", "unclassified", "outside_image", "no_chunk", "ambiguous", "untimed"], 0
    )
    for line in lines:
        counts["lines"] += 1
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        sample = parse_line(line)
        if sample is None:
            counts["malformed"] += 1
            continue
        us, _, addr, ip, kind = sample
        counts["samples"] += 1
        if kind is None:
            counts["unclassified"] += 1
            continue
        if not run.base <= ip < run.base + run.size:
            counts["outside_image"] += 1
            continue
        if untimed:
            t = None
        elif offset_us is not None:
            t = us + offset_us
        elif us >= 1_000_000_000 * 1_000_000:
            t = us
        else:
            t = None
        if t is None:
            counts["untimed"] += 1
        key, why = index.lookup(addr, t)
        if key is None:
            counts["no_chunk" if why == "none" else "ambiguous"] += 1
            continue
        row = rows.setdefault((ip - run.base, key), [0, 0])
        row[0 if kind == "load" else 1] += 1
        counts["loads" if kind == "load" else "stores"] += 1
    return rows, counts


def side_file_bytes(run, rows):
    """The side file: the record file's header, then an AccessSample record a row, by key and site."""
    out = bytearray(run.header)
    for (site, key), (loads, stores) in sorted(rows.items(), key=lambda kv: (kv[0][1], kv[0][0])):
        out += FRAME_OF.pack(T_SAMPLE, 1, SAMPLE.size)
        out += SAMPLE.pack(site, key, min(loads, U32), min(stores, U32))
    return bytes(out)


def read_side_file(path):
    """The rows of a side file: [(site, key, loads, stores)] (for the tests and a look)."""
    with open(path, "rb") as f:
        data = f.read()
    header_len = HEADER.unpack_from(data)[2]
    rows, pos = [], header_len
    while pos + FRAME_OF.size <= len(data):
        kind, _, length = FRAME_OF.unpack_from(data, pos)
        body = data[pos + FRAME_OF.size : pos + FRAME_OF.size + length]
        pos += FRAME_OF.size + length
        if kind == T_SAMPLE and len(body) >= SAMPLE.size:
            rows.append(SAMPLE.unpack_from(body))
    return data[:header_len], rows


def inside_checkout(path):
    """The folder with `.victory-root` that holds `path`, if one does."""
    d = os.path.dirname(os.path.abspath(path))
    while True:
        if os.path.exists(os.path.join(d, ".victory-root")):
            return d
        up = os.path.dirname(d)
        if up == d:
            return None
        d = up


def read_offset_file(path):
    """The `offset_us` line of a file perf_mem.sh wrote: Unix time minus perf's clock, in microseconds."""
    with open(path, encoding="utf-8") as f:
        for line in f:
            parts = line.split()
            if len(parts) == 2 and parts[0] == "offset_us":
                return int(parts[1])
    raise ValueError(f"{path}: no offset_us line")


def main(argv=None):
    p = argparse.ArgumentParser(description="Joins `perf script` text of a `perf mem` session with a run's record file.")
    p.add_argument("record", help="the run's record file (re-<stamp>.vre)")
    p.add_argument("perf", help="`perf script` text of the session ('-': standard input)")
    p.add_argument("-o", "--out", help="the side file (default: <record>.samples.vre beside the record file)")
    when = p.add_mutually_exclusive_group()
    when.add_argument("--offset-us", type=int, help="Unix time minus perf's time, in microseconds")
    when.add_argument("--offset-file", help="the .offset file perf_mem.sh wrote beside the data")
    when.add_argument("--untimed", action="store_true", help="match chunks over the whole run")
    a = p.parse_args(argv)
    if a.offset_file:
        try:
            a.offset_us = read_offset_file(a.offset_file)
        except (OSError, ValueError) as e:
            print(f"perf_mem_join: {e}", file=sys.stderr)
            return 1
    out = a.out or (os.path.splitext(a.record)[0] + ".samples.vre")
    checkout = inside_checkout(out)
    if checkout:
        print(f"perf_mem_join: refused: {out} lies in the checkout ({checkout}); write it in the run's folder", file=sys.stderr)
        return 2
    try:
        run = read_run(a.record)
    except (OSError, ValueError) as e:
        print(f"perf_mem_join: {e}", file=sys.stderr)
        return 1
    if a.perf == "-":
        rows, counts = join(run, sys.stdin, a.offset_us, a.untimed)
    else:
        with open(a.perf, encoding="utf-8", errors="replace") as f:
            rows, counts = join(run, f, a.offset_us, a.untimed)
    with open(out, "wb") as f:
        f.write(side_file_bytes(run, rows))
    print(
        "perf_mem_join: {lines} lines, {samples} samples: {loads} loads and {stores} stores joined; left out: "
        "{malformed} malformed lines, {unclassified} neither load nor store, {outside_image} outside the title's image, "
        "{no_chunk} in no chunk, {ambiguous} ambiguous; {untimed} matched over the whole run".format(**counts)
    )
    rc = run.counts
    print(
        f"perf_mem_join: record file: {len(run.chunks)} chunks, {rc['records']} records ({rc['unknown']} of unknown types, "
        f"{rc['short']} short, {rc['cut_off']} cut off at the end); {len(rows)} rows written to {out}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
