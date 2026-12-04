"""The processor profile of perf_cpu.sh: where the title's process spends its processor time, by module, by
function and by thread group, and how much of it is spinning (docs/reverse-engineering.md, "The processor profile").

    python3 perf_cpu.py snapshot --pid PID --out FILE [--maps-out FILE] [--frametime CSV] [--groups FILE] [--end]
    perf script -i DATA -F tid,period,event,ip | python3 perf_cpu.py analyse --start FILE --end FILE
        --maps FILE [--maps FILE] --out-prefix DIR/cpu-<stamp> [--top N] [--hz HZ] [--perf TEXT]

snapshot: every thread's group (threads.py's rules, by its name; the name itself is not written) and processor
time, the last frame of play.sh's frame-time file, and a copy of /proc/PID/maps (local only: it holds paths).

analyse: the samples, streamed, weighted by their period (cycles), placed in modules from the maps snapshots, in
functions through the PE exception tables (.pdata), and in thread groups. Each thread's total is its processor time
between the two snapshots, from /proc: only the split within a thread comes from the samples. Writes PREFIX.txt
(the summary, as printed), PREFIX.functions.tsv and PREFIX.offsets.txt (the title's top functions, for the
decompile pass), and refuses a folder inside the checkout.

What it prints names roles, thread groups, offsets and the basenames of modules that are not the title's: the
title is only ever "title", and no path and no thread name is printed. VL_PROC (VL_PROC_END for snapshot --end):
where /proc is, for the tests. Standard library only.
"""

import argparse
import bisect
import json
import os
import re
import shutil
import struct
import subprocess
import sys
import time

sys.dont_write_bytecode = True
# python3 -I leaves the script's own folder out of sys.path: its siblings are imported from here.
_HERE = os.path.dirname(os.path.abspath(__file__))
for _path in (os.path.join(_HERE, "ghidra"), _HERE):
    if _path not in sys.path:
        sys.path.insert(0, _path)

import dccore  # noqa: E402
import fpcore  # noqa: E402
import threads  # noqa: E402

KERNEL_FROM = 1 << 47  # an ip at or above it (or 0) is the kernel's
BLOCK = 256  # PE code in no .pdata entry is counted by blocks of this many bytes
PAUSE = b"\xf3\x90"
SPIN_WINDOW = 8  # a spin sample: a PAUSE wholly in the 8 bytes ending at ip + 2 (the sample skids past it)
SPIN_AFTER = 2
MAX_CHAIN = 4  # chained .pdata entries followed at most this many steps
UNW_FLAG_CHAININFO = 0x4
TOP_MAX = dccore.MAX_FUNCTIONS  # the decompile pass takes at most this many functions a run
UNSEEN = "unseen"  # a thread neither snapshot saw (it started and ended during the span)
TITLE_FILE = re.compile(r"victory-image-[0-9a-f]{16}(-p[0-9a-f]{8})?\.dll\Z")
PE_NAMES = (".dll", ".exe", ".drv", ".sys", ".ocx", ".cpl", ".acm", ".ax")
NOT_FILES = ("/memfd:", "/dev/", "/SYSV", "anon_inode:")
DELETED = " (deleted)"
# Folders whose PE files are Wine's or Windows' own: their names may be printed. Any other PE file that is not one
# of ours is printed as pe-other: a file loaded from the title's folder may carry the title's text in its name.
PRINTABLE_FOLDERS = frozenset(["wine", "windows", "system32", "syswow64"])
OTHER_PE = "pe-other"


def _u16(b, at):
    return struct.unpack_from("<H", b, at)[0]


def _u32(b, at):
    return struct.unpack_from("<I", b, at)[0]


# -- a PE file on disk, read through seeks -------------------------------------------------------------------------

class PEImage:
    """A PE32+ file on disk, read through seeks (the title's is several hundred MB): read(rva, n) gives what
    fpcore.file_reader gives over the whole file's bytes (only bytes a section holds in the file, the headers below
    the first section) without reading the file. ValueError when it is no PE32+ file."""

    def __init__(self, path):
        self.path = path
        self.file = open(path, "rb")
        try:
            self.length = os.fstat(self.file.fileno()).st_size
            dos = self._raw(0, 0x40)
            if dos[:2] != b"MZ" or len(dos) < 0x40:
                raise ValueError("no MZ header")
            nt = _u32(dos, 0x3C)
            head = self._raw(nt, 24)
            if len(head) < 24 or head[:4] != b"PE\0\0":
                raise ValueError("no PE header")
            count, optional = _u16(head, 6), _u16(head, 20)
            table = self._raw(nt + 24 + optional, 40 * count)
            if len(table) < 40 * count:
                raise ValueError("the section table is cut off")
            self.sections = []
            for i in range(count):
                vsize, va, raw_size, raw_at = struct.unpack_from("<IIII", table, 40 * i + 8)
                self.sections.append((va, min(vsize, raw_size), raw_at))
            self.first = min([va for va, _, _ in self.sections] or [self.length])
            self.size_of_image, self.exception_rva, self.exception_size = fpcore.pe_layout(self.read)
            self.image_base = struct.unpack_from("<Q", self.read(nt + 24 + 24, 8))[0]
        except (ValueError, struct.error):
            self.file.close()
            raise
        self._entries = None
        self._begins = None
        self._primary = {}
        self.unreadable_table = False
        self.long_chains = 0

    def close(self):
        self.file.close()

    def _raw(self, offset, n):
        self.file.seek(offset)
        return self.file.read(n)

    def read(self, rva, n):
        """n bytes at an RVA as the loader maps them from the file; ValueError where no section holds them all."""
        if rva < 0 or n < 0:
            raise ValueError("a negative RVA or length")
        if rva + n <= self.first:
            return self._raw(rva, n)
        for va, size, raw_at in self.sections:
            if va <= rva and rva + n <= va + size:
                at = raw_at + rva - va
                if at + n <= self.length:
                    return self._raw(at, n)
        raise ValueError("0x%x..0x%x is not held by one section in the file" % (rva, rva + n))

    def entries(self):
        """The exception table's entries as (begin, end, unwind), sorted by begin; padding (all zero) and entries
        whose end is not after their begin left out. Empty for an image without one."""
        if self._entries is None:
            out = []
            size = self.exception_size - self.exception_size % 12
            if self.exception_rva and size:
                try:
                    table = self.read(self.exception_rva, size)
                except ValueError:
                    table = b""
                    self.unreadable_table = True
                for begin, end, unwind in struct.iter_unpack("<III", table):
                    if end > begin:
                        out.append((begin, end, unwind))
            out.sort()
            self._entries = out
            self._begins = [e[0] for e in out]
        return self._entries

    def has_table(self):
        return bool(self.entries())

    def entry_at(self, rva):
        """The exception-table entry holding the RVA, as (begin, end, unwind), or None."""
        entries = self.entries()
        j = bisect.bisect_right(self._begins, rva) - 1
        if j >= 0 and rva < entries[j][1]:
            return entries[j]
        return None

    def primary(self, entry):
        """The primary function's entry of an entry: an entry whose unwind RVA has bit 0 set points (RVA - 1) to
        another entry; an UNWIND_INFO with UNW_FLAG_CHAININFO holds the entry it continues after its unwind codes
        (their count rounded up to even). At most MAX_CHAIN steps; where the bytes cannot be read, the entry
        reached."""
        if entry in self._primary:
            return self._primary[entry]
        at = entry
        for _ in range(MAX_CHAIN):
            begin, end, unwind = at
            try:
                if unwind & 1:
                    at = struct.unpack("<III", self.read(unwind - 1, 12))
                    continue
                info = self.read(unwind, 4)
                if (info[0] >> 3) & UNW_FLAG_CHAININFO:
                    codes = (info[2] + 1) & ~1
                    at = struct.unpack("<III", self.read(unwind + 4 + 2 * codes, 12))
                    continue
            except ValueError:
                pass
            break
        else:
            self.long_chains += 1
        self._primary[entry] = at
        return at

    def function_of(self, rva):
        """(kind, entry RVA, size) of the code at an RVA: ("function", the primary entry's begin, its size), or
        ("block", the 256-byte block, 256) for code in no entry (a leaf function, or an image without .pdata)."""
        found = self.entry_at(rva)
        if found is None:
            return "block", rva - rva % BLOCK, BLOCK
        begin, end, _ = self.primary(found)
        return "function", begin, end - begin

    def spins(self, rva):
        """Whether a PAUSE (F3 90) lies wholly in the 8 bytes ending at rva + 2, as the file holds them."""
        start = rva + SPIN_AFTER - SPIN_WINDOW
        try:
            return PAUSE in self.read(start, SPIN_WINDOW)
        except ValueError:
            return False


# -- modules, from the maps snapshots ------------------------------------------------------------------------------

class Module:
    """A module of the process: its role, the name printed, its path (never printed), its address ranges, and for
    a PE image its file and base."""

    def __init__(self, role, path, kind, ranges=None, pe=None):
        self.role, self.path, self.kind = role, path, kind
        self.ranges = list(ranges or [])
        self.pe = pe
        self.base = self.ranges[0][0] if pe is not None and self.ranges else None
        self.name = role

    @property
    def key(self):
        return self.path or self.role


KERNEL = Module("kernel", "", "kernel")
ANONYMOUS = Module("anonymous", "", "anonymous")
NO_SAMPLE = Module("unsampled", "", "unsampled")  # a thread's time without a sample of it


def parse_maps(text):
    """The lines of /proc/PID/maps as (start, end, permissions, offset, path or "")."""
    rows = []
    for line in text.split("\n"):
        parts = line.split(None, 5)
        if len(parts) < 5:
            continue
        low, dash, high = parts[0].partition("-")
        try:
            start, end, offset = int(low, 16), int(high, 16), int(parts[2], 16)
        except ValueError:
            continue
        if dash and end > start:
            rows.append((start, end, parts[1], offset, parts[5] if len(parts) == 6 else ""))
    return rows


def file_kind(path):
    """"pe", "elf" or "other" by the file's first bytes; None when it cannot be read."""
    try:
        with open(path, "rb") as f:
            head = f.read(0x40)
            if head[:4] == b"\x7fELF":
                return "elf"
            if head[:2] == b"MZ" and len(head) == 0x40:
                f.seek(_u32(head, 0x3C))
                if f.read(4) == b"PE\0\0":
                    return "pe"
            return "other"
    except OSError:
        return None


def _folders(path):
    return [part.lower() for part in path.split("/")[:-1] if part]


def role_of(path, is_pe):
    """A module's role by its file's basename and folders."""
    name = os.path.basename(path).lower()
    if is_pe:
        if TITLE_FILE.match(name):
            return "title"
        if name == "victory.exe":
            return "layer"
        if name in ("d3d12.dll", "d3d12core.dll"):
            return "vkd3d-proton"
        if name == "dxgi.dll":
            return "dxgi"
        if name.startswith(("nvapi", "nvofapi")):
            return "nvapi"
        if "nvngx" in name:
            return "dlss"
        if name.startswith("winevulkan") or name == "vulkan-1.dll":
            return "vulkan"
        return "wine"
    if name.startswith(("libvulkan", "winevulkan")):
        return "vulkan"
    if name.startswith(("libnvidia-", "libglx_nvidia", "libegl_nvidia", "libcuda")):
        return "driver"
    folders = _folders(path)
    under_wine = any(f == "wine" and i and folders[i - 1] in ("lib", "lib32", "lib64") for i, f in enumerate(folders))
    if under_wine or name.startswith("wine"):
        return "wine-unix"
    return "system"


def _strip_deleted(path):
    return path[:-len(DELETED)] if path.endswith(DELETED) else path


def _is_file_path(path):
    return bool(path) and not path.startswith("[") and not path.startswith(NOT_FILES)


def build_modules(maps_texts, open_image=PEImage):
    """The modules of the maps snapshots, both read: modules loaded or unloaded during the span are in one of them.
    A PE file's module starts at its offset-0 mapping (the headers, at the image base) and spans SizeOfImage from
    there: Wine may read an image's sections into anonymous memory, so the mappings' own extents are not the
    image's. (Clipped at the next mapping of another file, which an image's range never holds.) An ELF or other
    file: its own mappings. [vdso]: the system's. Returns (modules, notes)."""
    kinds, images = {}, {}
    instances, files = {}, {}
    notes = []
    for text in maps_texts:
        rows = sorted(parse_maps(text))
        for i, (start, end, _, offset, path) in enumerate(rows):
            if path == "[vdso]":
                module = files.setdefault(path, Module("system", path, "vdso"))
                if (start, end) not in module.ranges:
                    module.ranges.append((start, end))
                continue
            if not _is_file_path(path):
                continue
            real = _strip_deleted(path)
            if real not in kinds:
                kinds[real] = None if path.endswith(DELETED) else file_kind(real)
            kind = kinds[real]
            if kind == "pe" and real not in images:
                try:
                    images[real] = open_image(real)
                except (OSError, ValueError):
                    images[real] = None
                    notes.append("a PE file could not be read: counted by its mappings (%s)" % _printable_hint(real))
            image = images.get(real) if kind == "pe" else None
            if image is not None:
                if offset != 0 or (real, start) in instances:
                    continue  # a section mapped from the file: inside its image's range
                limit = start + image.size_of_image
                for later in rows[i + 1:]:
                    if later[0] >= limit:
                        break
                    if _is_file_path(later[4]) and _strip_deleted(later[4]) != real:
                        limit = later[0]
                        break
                instances[(real, start)] = Module(role_of(real, True), real, "pe", [(start, limit)], image)
                continue
            is_pe = kind == "pe" or (kind is None and real.lower().endswith(PE_NAMES))
            module = files.get(real)
            if module is None:
                module = files[real] = Module(role_of(real, is_pe), real, kind or "file")
            if (start, end) not in module.ranges:
                module.ranges.append((start, end))
    modules = list(instances.values()) + list(files.values())
    name_modules(modules)
    return modules, notes


def _printable_hint(path):
    """What a note may say of a file: its basename where that may be printed, else its kind of file."""
    name = os.path.basename(path)
    if TITLE_FILE.match(name.lower()):
        return "title"
    return name if PRINTABLE_FOLDERS.intersection(_folders(path)) else "a file elsewhere"


def name_modules(modules):
    """The names printed: the title's images "title" (the largest: the executable), "title.2", ... by size; a PE
    file that is Wine's or Windows' (or beside victory.exe) by its basename, any other PE file pe-other; other
    files by their basename."""
    titles = {}
    for m in modules:
        if m.role == "title":
            size = m.pe.size_of_image if m.pe is not None else 0
            titles[m.path] = max(titles.get(m.path, 0), size)
    order = sorted(titles, key=lambda p: (-titles[p], p))
    title_names = {p: ("title" if i == 0 else "title.%d" % (i + 1)) for i, p in enumerate(order)}
    ours = set(os.path.dirname(m.path) for m in modules if m.role == "layer")
    for m in modules:
        if m.role == "title":
            m.name = title_names[m.path]
        elif m.kind == "vdso":
            m.name = "vdso"
        elif m.role == "wine" and not (PRINTABLE_FOLDERS.intersection(_folders(m.path))
                                       or os.path.dirname(m.path) in ours):
            m.name = OTHER_PE
        else:
            m.name = os.path.basename(m.path)


class ModuleIndex:
    """The module holding an ip: kernel at or above 1 << 47 (or 0), anonymous where no module is. Where ranges
    overlap (a module replaced during the span), the one starting last, and of two starting alike the later."""

    def __init__(self, modules):
        ranges = []
        for order, m in enumerate(modules):
            for start, end in m.ranges:
                ranges.append((start, order, end, m))
        ranges.sort(key=lambda r: (r[0], r[1]))
        self.starts = [r[0] for r in ranges]
        self.ends = [r[2] for r in ranges]
        self.modules = [r[3] for r in ranges]
        self.reach = []
        far = 0
        for end in self.ends:
            far = max(far, end)
            self.reach.append(far)

    def find(self, ip):
        if ip == 0 or ip >= KERNEL_FROM:
            return KERNEL
        j = bisect.bisect_right(self.starts, ip) - 1
        while j >= 0 and self.reach[j] > ip:
            if self.ends[j] > ip:
                return self.modules[j]
            j -= 1
        return ANONYMOUS


# -- the samples -----------------------------------------------------------------------------------------------------

def parse_sample(line):
    """(tid, period, event, ip) of a line of `perf script -F tid,period,event,ip`, None for a line that is none.
    perf prints its fields in its own order (tid, period, event, ip); the event ends with ':'."""
    tokens = line.split()
    if not tokens or tokens[0].startswith("#"):
        return None
    at = next((i for i, t in enumerate(tokens) if t.endswith(":")), None)
    if at is None:
        before, event, after = tokens[:2], None, tokens[2:]
    else:
        before, event, after = tokens[:at], tokens[at][:-1], tokens[at + 1:]
    if not before or not after:
        return None
    numbers = before[1:] + after[:-1]
    if len(numbers) != 1 or not numbers[0].isdigit():
        return None
    try:
        tid = int(before[0].rsplit("/", 1)[-1])
        ip = int(after[-1], 16)
    except ValueError:
        return None
    return tid, int(numbers[0]), event, ip


def read_samples(lines):
    """{tid: {ip: summed period}}, {event: samples}, and the counts of lines and samples."""
    by_thread, events = {}, {}
    counts = {"lines": 0, "samples": 0, "malformed": 0}
    for line in lines:
        counts["lines"] += 1
        sample = parse_sample(line)
        if sample is None:
            if line.strip() and not line.lstrip().startswith("#"):
                counts["malformed"] += 1
            continue
        tid, period, event, ip = sample
        counts["samples"] += 1
        events[event] = events.get(event, 0) + 1
        ips = by_thread.get(tid)
        if ips is None:
            ips = by_thread[tid] = {}
        ips[ip] = ips.get(ip, 0) + period
    return by_thread, events, counts


# -- the threads -----------------------------------------------------------------------------------------------------

def snapshot(proc, pid, rules=(), frametime=None):
    """(clock ns, frame or None, {tid: (group, processor ns)}, the maps text) of the process now."""
    with open(os.path.join(proc, str(pid), "maps"), encoding="utf-8", errors="surrogateescape") as f:
        maps = f.read()
    clock = time.monotonic_ns()
    tasks = threads.read_tasks(proc, pid)
    frame = threads.last_frame(frametime) if frametime else None
    groups = {tid: (threads.GROUPS[threads.group_of(name, rules)], ns) for tid, (name, ns, _) in tasks.items()}
    return clock, frame, groups, maps


def snapshot_text(clock, frame, groups):
    lines = ["# perf_cpu.py snapshot: each thread's group and processor ns (no thread names). Local only.",
             "clock_ns %d" % clock, "frame %s" % ("-" if frame is None else frame)]
    lines += ["%d\t%s\t%d" % (tid, groups[tid][0], groups[tid][1]) for tid in sorted(groups)]
    return "\n".join(lines) + "\n"


def read_snapshot(path):
    """(clock ns, frame or None, {tid: (group, processor ns)}) of a snapshot file."""
    clock, frame, groups = None, None, {}
    with open(path, encoding="utf-8") as f:
        for number, line in enumerate(f, 1):
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            words = line.split()
            if words[0] == "clock_ns" and len(words) == 2:
                clock = int(words[1])
            elif words[0] == "frame" and len(words) == 2:
                frame = None if words[1] == "-" else int(words[1])
            else:
                parts = line.split("\t")
                if len(parts) != 3 or parts[1] not in threads.GROUPS:
                    raise ValueError("%s: line %d is no thread" % (path, number))
                groups[int(parts[0])] = (parts[1], int(parts[2]))
    if clock is None:
        raise ValueError("%s: no clock_ns line" % path)
    return clock, frame, groups


def span_times(start, end):
    """{tid: (group, processor ns over the span, or None when not known)}, as threads.span_by_group counts: a
    thread first seen at the end counts whole, one whose time went down is another under a reused id (counted as
    new), the group is the end's; a thread seen only at the start ended during the span: not known."""
    out = {}
    for tid, (group, ns) in end.items():
        before = start.get(tid)
        out[tid] = (group, ns - (before[1] if before and before[1] <= ns else 0))
    for tid, (group, _) in start.items():
        if tid not in end:
            out[tid] = (group, None)
    return out


def thread_scales(by_thread, times):
    """ns per unit of period for each sampled thread: its processor time over the span divided by its samples'
    periods, so its total is exact. A thread without a known time (ended during the span, or seen by neither
    snapshot) takes the process's average over the threads with one. Returns ({tid: scale}, the average,
    [tids scaled by the average])."""
    known_ns = known_period = 0
    for tid, ips in by_thread.items():
        ns = times.get(tid, (None, None))[1]
        if ns:
            known_ns += ns
            known_period += sum(ips.values())
    average = known_ns / known_period if known_period else 0.0
    scales, averaged = {}, []
    for tid, ips in by_thread.items():
        ns = times.get(tid, (None, None))[1]
        period = sum(ips.values())
        if ns and period:
            scales[tid] = ns / period
        else:
            scales[tid] = average
            averaged.append(tid)
    return scales, average, sorted(averaged)


# -- the profile -----------------------------------------------------------------------------------------------------

class Row:
    """A function, a 256-byte block, or a whole module (ELF, kernel, anonymous, a thread's unsampled time)."""

    def __init__(self, module, kind, entry, size):
        self.module, self.kind, self.entry, self.size = module, kind, entry, size
        self.ns = 0.0
        self.spin = 0.0
        self.ips = {}
        self.groups = {}

    def hottest(self):
        return max(self.ips, key=lambda ip: (self.ips[ip], -ip)) if self.ips else None


class Profile:
    """The time (ns over the span) by thread group, role, module and row, with its spinning part."""

    def __init__(self):
        self.total = 0.0
        self.groups, self.group_spin, self.group_threads = {}, {}, {}
        self.roles, self.role_spin = {}, {}
        self.cells = {}
        self.modules = {}  # key: [module, ns, spin ns]
        self.rows = {}
        self.averaged = []  # tids scaled by the average
        self.averaged_ns = 0.0
        self.unsampled_threads = 0


def _add(d, key, value):
    d[key] = d.get(key, 0.0) + value


def build_profile(by_thread, times, index):
    """The profile: every thread's processor time over the span, split by its samples."""
    p = Profile()
    scales, _, p.averaged = thread_scales(by_thread, times)
    averaged = set(p.averaged)
    places = {}
    for tid in sorted(by_thread):
        group = times[tid][0] if tid in times else UNSEEN
        scale = scales[tid]
        p.group_threads.setdefault(group, set()).add(tid)
        for ip, period in by_thread[tid].items():
            ns = period * scale
            if tid in averaged:
                p.averaged_ns += ns
            place = places.get(ip)
            if place is None:
                module = index.find(ip)
                if module.pe is not None:
                    rva = ip - module.base
                    kind, entry, size = module.pe.function_of(rva)
                    place = places[ip] = (module, (module.key, kind, entry), (kind, entry, size), rva,
                                          module.pe.spins(rva))
                else:
                    place = places[ip] = (module, (module.key, "module", None), ("module", None, None), None, False)
            module, key, (kind, entry, size), rva, spin = place
            _account(p, group, module, key, kind, entry, size, rva, ns, spin)
    for tid, (group, ns) in times.items():
        if tid not in by_thread and ns:
            p.unsampled_threads += 1
            p.group_threads.setdefault(group, set()).add(tid)
            _account(p, group, NO_SAMPLE, (NO_SAMPLE.key, "module", None), "module", None, None, None, float(ns),
                     False)
    return p


def _account(p, group, module, key, kind, entry, size, rva, ns, spin):
    role = module.role
    p.total += ns
    _add(p.groups, group, ns)
    _add(p.roles, role, ns)
    _add(p.cells, (group, role), ns)
    held = p.modules.setdefault(module.key, [module, 0.0, 0.0])
    held[1] += ns
    row = p.rows.get(key)
    if row is None:
        row = p.rows[key] = Row(module, kind, entry, size)
    row.ns += ns
    _add(row.groups, group, ns)
    if rva is not None:
        _add(row.ips, rva, ns)
    if spin:
        held[2] += ns
        row.spin += ns
        _add(p.group_spin, group, ns)
        _add(p.role_spin, role, ns)


# -- names of our layer's functions --------------------------------------------------------------------------------

def layer_names(module, rvas, timeout=60):
    """{rva: name} of our layer's functions, by llvm-symbolizer, when it is on PATH and victory.pdb lies beside the
    mapped victory.exe; and why there are none, else None. llvm-symbolizer takes a PE's addresses as its preferred
    image base plus the RVA, and finds the PDB the image names, or one of its name beside the image (both checked
    with LLVM 18 and a PE that lld-link linked). Fails soft: any failure gives no names."""
    tool = shutil.which("llvm-symbolizer")
    if not rvas or module is None or module.pe is None:
        return {}, None
    if tool is None:
        return {}, "llvm-symbolizer is not on PATH"
    if not os.path.isfile(os.path.join(os.path.dirname(module.path), "victory.pdb")):
        return {}, "no victory.pdb beside victory.exe"
    addresses = [module.pe.image_base + rva for rva in rvas]
    try:
        done = subprocess.run([tool, "--obj=" + module.path, "--output-style=JSON", "--no-inlines"],
                              input="".join("0x%x\n" % a for a in addresses), capture_output=True, text=True,
                              timeout=timeout)
    except (OSError, subprocess.SubprocessError, ValueError):
        return {}, "llvm-symbolizer did not run"
    names = {}
    lines = [line for line in done.stdout.split("\n") if line.strip()]
    for rva, address, line in zip(rvas, addresses, lines):
        try:
            answer = json.loads(line)
            if int(answer.get("Address", "0"), 16) != address:
                continue
            name = answer["Symbol"][0]["FunctionName"]
        except (ValueError, KeyError, IndexError, TypeError, AttributeError):
            continue
        if isinstance(name, str) and name:
            names[rva] = name
    return names, None if names else "llvm-symbolizer named none of them"


# -- the outputs -----------------------------------------------------------------------------------------------------

class Unit:
    """The figures' unit: ms a frame when the frames are known, else ms a second, else ms over the span."""

    def __init__(self, frames, seconds):
        if frames and frames > 0:
            self.words, self.column, self.divisor = "a frame", "ms_a_frame", frames
        elif seconds and seconds > 0:
            self.words, self.column, self.divisor = "a second", "ms_a_second", seconds
        else:
            self.words, self.column, self.divisor = "over the span", "ms_over_the_span", 1

    def ms(self, ns):
        return ns / 1e6 / self.divisor


def _pct(part, whole):
    return 100.0 * part / whole if whole else 0.0


def _groups_text(row, count=2):
    best = sorted(row.groups.items(), key=lambda kv: (-kv[1], kv[0]))[:count]
    return ", ".join("%s %.0f%%" % (g, _pct(ns, row.ns)) for g, ns in best)


def _where(row):
    """A row's place as printed: the module's name, then its entry (+0x...) or block."""
    if row.kind == "module":
        return row.module.name
    text = "+0x%x" % row.entry
    if row.kind == "block":
        text += " block"
    return text


def ranked(p, role=None, module_name=None):
    rows = [r for r in p.rows.values() if (role is None or r.module.role == role)
            and (module_name is None or r.module.name == module_name)]
    return sorted(rows, key=lambda r: (-r.ns, r.module.name, r.entry if r.entry is not None else -1))


def summary_text(p, unit, span_s, frames_at, hz, counts, events, notes, names, name_note):
    """The summary, short enough to paste into a chat: no path, no thread name, the title only as "title"."""
    out = []
    w = out.append
    w("processor profile (perf_cpu.sh)")
    span = "%.1f s" % span_s if span_s is not None else "not known"
    if unit.words == "a frame":
        w("span       %s, frames %d to %d (%d frames): figures are ms a frame" % (span, frames_at[0], frames_at[1],
                                                                                  unit.divisor))
    else:
        w("span       %s, frames not known: figures are ms %s" % (span, unit.words))
    event_text = ", ".join("%s %d" % (e or "?", n) for e, n in sorted(events.items(), key=lambda kv: -kv[1]))
    threads_seen = len(set().union(*p.group_threads.values())) if p.group_threads else 0
    w("samples    %d at %s Hz (%s), %d threads: each thread's total from /proc, its split from the samples"
      % (counts["samples"], hz or "?", event_text or "none", threads_seen))
    w("total      %.2f ms %s of processor time" % (unit.ms(p.total), unit.words))
    w("")
    w("%-22s %9s %6s %6s %7s %7s" % ("thread group", "ms", "share", "spin", "kernel", "threads"))
    for group, ns in sorted(p.groups.items(), key=lambda kv: (-kv[1], kv[0])):
        kernel = p.cells.get((group, "kernel"), 0.0)
        w("%-22s %9.2f %5.1f%% %5.1f%% %6.1f%% %7d" % (group, unit.ms(ns), _pct(ns, p.total),
                                                    _pct(p.group_spin.get(group, 0.0), ns), _pct(kernel, ns),
                                                    len(p.group_threads.get(group, ()))))
    w("")
    w("%-22s %9s %6s %6s" % ("role", "ms", "share", "spin"))
    for role, ns in sorted(p.roles.items(), key=lambda kv: (-kv[1], kv[0])):
        w("%-22s %9.2f %5.1f%% %5.1f%%" % (role, unit.ms(ns), _pct(ns, p.total), _pct(p.role_spin.get(role, 0.0), ns)))
    w("")
    w("%-22s %9s %6s %6s  %s" % ("module, top 15", "ms", "share", "spin", "role"))
    modules = sorted(p.modules.values(), key=lambda m: (-m[1], m[0].name))
    for module, ns, spin in modules[:15]:
        w("%-22s %9.2f %5.1f%% %5.1f%%  %s" % (module.name[:22], unit.ms(ns), _pct(ns, p.total), _pct(spin, ns),
                                             module.role))
    w("")
    w("%-38s %9s %6s" % ("group x role, the biggest cells", "ms", "share"))
    for (group, role), ns in sorted(p.cells.items(), key=lambda kv: (-kv[1], kv[0]))[:12]:
        w("%-38s %9.2f %5.1f%%" % ("%s x %s" % (group, role), unit.ms(ns), _pct(ns, p.total)))

    def table(title, rows, count, with_module=False, with_names=False):
        w("")
        w("%-26s %9s %6s  %s" % (title, "ms", "spin", "groups" + (" | name" if with_names else "")))
        if not rows:
            w("  (none sampled)")
        for row in rows[:count]:
            where = _where(row)
            if with_module or (row.module.role == "title" and row.module.name != "title"):
                where = "%s %s" % (row.module.name, where)
            line = "%-26s %9.2f %5.1f%%  %s" % (where, unit.ms(row.ns), _pct(row.spin, row.ns), _groups_text(row))
            if with_names and row.entry in names:
                line += " | " + names[row.entry][:70]
            w(line)

    table("title functions, top 20", ranked(p, "title"), 20)
    table("layer functions, top 20", ranked(p, "layer"), 20, with_names=bool(names))
    if name_note:
        w("  (no names: %s)" % name_note)
    table("vkd3d-proton, top 10", ranked(p, "vkd3d-proton"), 10, with_module=True)
    w("")
    anonymous = p.roles.get("anonymous", 0.0)
    blocks = sum(r.ns for r in p.rows.values() if r.kind == "block")
    by_module = sum(r.ns for r in p.rows.values() if r.kind == "module" and r.module.role not in ("anonymous",
                                                                                                  "unsampled"))
    unsampled = p.roles.get("unsampled", 0.0)
    w("unattributed %.1f%%: %.1f%% in no module (anonymous code), %.1f%% in PE code in no .pdata entry (counted by"
      " 256-byte block)" % (_pct(anonymous + blocks, p.total), _pct(anonymous, p.total), _pct(blocks, p.total)))
    w("by module   %.1f%% in modules without functions (ELF files, the kernel, the vdso, PE files not read)"
      % _pct(by_module, p.total))
    if unsampled:
        w("unsampled   %.1f%%: %d threads with processor time and no sample (role unsampled)"
          % (_pct(unsampled, p.total), p.unsampled_threads))
    if p.averaged:
        w("averaged    %.1f%%: %d threads without a processor time over the span (ended during it, or seen by no"
          " snapshot): their samples are scaled by the process's average" % (_pct(p.averaged_ns, p.total),
                                                                            len(p.averaged)))
    w("spin        a sample within 6 bytes after a PAUSE (F3 90), read from the module's file on disk: not reliable"
      " for code that is protected, decrypted or changed in memory")
    w("skid        a sample may land a few instructions after the one that spent the cycles; a function's edges and"
      " its hottest offset are approximate")
    if counts.get("malformed"):
        w("note        %d lines of perf's text were no sample" % counts["malformed"])
    if any(e is None or "cycles" not in e for e in events):
        w("note        perf sampled another event than cycles (no hardware counter, as in a VM): the periods are its"
          " own units; each thread's total is still exact")
    for note in notes:
        w("note        " + note)
    return "\n".join(out) + "\n"


TSV_COLUMNS = ("role", "module", "kind", "entry", "size", None, "share_pct", "spin_pct", "hottest", "groups", "name")


def functions_tsv(p, unit, names):
    """A row a function, block or module, by time: role, module ("title" for the title), kind, entry RVA, size, ms
    a frame (or second), share, spin share, hottest ip RVA, the top two thread groups, our layer's names."""
    lines = ["\t".join(c or unit.column for c in TSV_COLUMNS)]
    for row in ranked(p):
        name = names.get(row.entry, "-") if row.module.role == "layer" and row.kind != "module" else "-"
        hottest = row.hottest()
        lines.append("\t".join([
            row.module.role, row.module.name, row.kind,
            "-" if row.entry is None else "0x%x" % row.entry,
            "-" if row.size is None else "%d" % row.size,
            "%.4f" % unit.ms(row.ns), "%.2f" % _pct(row.ns, p.total), "%.2f" % _pct(row.spin, row.ns),
            "-" if hottest is None else "0x%x" % hottest,
            _groups_text(row) or "-", name.replace("\t", " ")]))
    return "\n".join(lines) + "\n"


def offsets_text(p, unit, top):
    """The decompile pass's offsets file (dccore.parse_offsets reads it): the hottest sampled instruction of each of
    the title's top functions, a line, with its time, spin share and function after #. Only the image named
    "title" (the executable): its offsets are the build's. None when it has no sample."""
    rows = ranked(p, "title", "title")[:top]
    if not rows:
        return None
    lines = ["# Title offsets for the decompile pass (scripts/linux/re/ghidra/pass.sh <build id> decompile <this"
             " file>).",
             "# The title's %d functions with the most processor time (perf_cpu.sh): the hottest sampled instruction"
             % len(rows),
             "# of each, then its time, its share spinning and its function's entry (or its 256-byte block when no",
             "# .pdata entry holds it). Local only: this file stays outside the source tree."]
    for row in rows:
        if row.kind == "function":
            what = "function +0x%x" % row.entry
        else:
            what = "block +0x%x (in no .pdata entry)" % row.entry
        lines.append("+0x%x\t# %.2f ms %s, %.0f%% spin, %s" % (row.hottest(), unit.ms(row.ns), unit.words,
                                                               _pct(row.spin, row.ns), what))
    text = "\n".join(lines) + "\n"
    dccore.parse_offsets(text)  # the pass must read it
    return text


def inside_checkout(path):
    return threads.inside_checkout(path)


def _write(path, text):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        f.write(text)
    os.replace(tmp, path)


def analyse(lines, start, end, maps_texts, out_prefix, top=40, hz=None):
    """The whole analysis, written beside out_prefix; returns the summary text."""
    by_thread, events, counts = read_samples(lines)
    if not counts["samples"]:
        raise ValueError("no sample in perf's text: perf recorded nothing of the process")
    modules, notes = build_modules(maps_texts)
    try:
        times = span_times(start[2], end[2])
        p = build_profile(by_thread, times, ModuleIndex(modules))
        span_s = (end[0] - start[0]) / 1e9 if end[0] > start[0] else None
        frames = end[1] - start[1] if start[1] is not None and end[1] is not None else 0
        unit = Unit(frames, span_s)
        for m in modules:
            if m.pe is not None and m.role in ("title", "layer", "vkd3d-proton") and m.key in p.modules:
                if not m.pe.has_table():
                    notes.append("%s has no readable .pdata: counted by 256-byte block" % m.name)
        long_chains = sum(m.pe.long_chains for m in modules if m.pe is not None)
        if long_chains:
            notes.append("%d chained .pdata entries longer than %d steps: the last entry reached is counted"
                         % (long_chains, MAX_CHAIN))
        # Our layer's top functions by name: a function by its entry, a block by its hottest offset (the block's
        # start may lie in the function before).
        layer = next((m for m in modules if m.role == "layer" and m.pe is not None), None)
        asked = [(r.entry, r.entry if r.kind == "function" else r.hottest()) for r in ranked(p, "layer")
                 if r.kind != "module"][:20]
        found, name_note = layer_names(layer, [rva for _, rva in asked]) if asked else ({}, None)
        names = {entry: found[rva] for entry, rva in asked if rva in found}
        text = summary_text(p, unit, span_s, (start[1], end[1]), hz, counts, events, notes, names, name_note)
        _write(out_prefix + ".txt", text)
        _write(out_prefix + ".functions.tsv", functions_tsv(p, unit, names))
        offsets = offsets_text(p, unit, top)
        if offsets is not None:
            _write(out_prefix + ".offsets.txt", offsets)
        return text, p
    finally:
        for m in modules:
            if m.pe is not None:
                m.pe.close()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    s = sub.add_parser("snapshot", help="each thread's group and processor time, and the maps, now")
    s.add_argument("--pid", type=int, required=True)
    s.add_argument("--out", required=True)
    s.add_argument("--maps-out")
    s.add_argument("--frametime")
    s.add_argument("--groups")
    s.add_argument("--end", action="store_true", help="read VL_PROC_END where it is set (the tests)")
    a = sub.add_parser("analyse", help="perf's text against the snapshots")
    a.add_argument("--start", required=True)
    a.add_argument("--end", required=True)
    a.add_argument("--maps", action="append", required=True)
    a.add_argument("--out-prefix", required=True)
    a.add_argument("--top", type=int, default=40)
    a.add_argument("--hz")
    a.add_argument("--perf", help="perf's text (default: standard input)")
    args = parser.parse_args(argv)

    if args.command == "snapshot":
        targets = [args.out] + ([args.maps_out] if args.maps_out else [])
        if any(inside_checkout(os.path.dirname(os.path.abspath(t))) for t in targets):
            print("ERROR: %s is inside the checkout (a .victory-root above it)" % args.out, file=sys.stderr)
            return 1
        proc = os.environ.get("VL_PROC", "/proc")
        if args.end:
            proc = os.environ.get("VL_PROC_END", proc)
        try:
            rules = threads.read_rules(args.groups) if args.groups else []
        except (OSError, ValueError) as e:
            print("ERROR: %s" % e, file=sys.stderr)
            return 1
        try:
            clock, frame, groups, maps = snapshot(proc, args.pid, rules, args.frametime)
        except OSError:
            print("ERROR: no process %d%s" % (args.pid, " (it ended during the span)" if args.end else ""),
                  file=sys.stderr)
            return 1
        _write(args.out, snapshot_text(clock, frame, groups))
        if args.maps_out:
            with open(args.maps_out + ".tmp", "w", encoding="utf-8", errors="surrogateescape") as f:
                f.write(maps)
            os.replace(args.maps_out + ".tmp", args.maps_out)
        return 0

    if not 1 <= args.top <= TOP_MAX:
        print("ERROR: --top takes 1 to %d (the decompile pass takes at most %d functions)" % (TOP_MAX, TOP_MAX),
              file=sys.stderr)
        return 2
    if inside_checkout(os.path.dirname(os.path.abspath(args.out_prefix))):
        print("ERROR: %s is inside the checkout (a .victory-root above it)" % args.out_prefix, file=sys.stderr)
        return 1
    try:
        start, end = read_snapshot(args.start), read_snapshot(args.end)
        maps = []
        for path in args.maps:
            with open(path, encoding="utf-8", errors="surrogateescape") as f:
                maps.append(f.read())
        if args.perf:
            with open(args.perf, encoding="utf-8", errors="replace") as f:
                text, _ = analyse(f, start, end, maps, args.out_prefix, args.top, args.hz)
        else:
            text, _ = analyse(sys.stdin, start, end, maps, args.out_prefix, args.top, args.hz)
    except (OSError, ValueError) as e:
        print("ERROR: %s" % e, file=sys.stderr)
        return 1
    sys.stdout.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
