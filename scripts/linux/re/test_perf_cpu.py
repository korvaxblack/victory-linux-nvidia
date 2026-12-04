"""Tests of perf_cpu.py and perf_cpu.sh: python3 -m unittest (in scripts/linux/re). Synthetic PE files, maps,
/proc trees and `perf script` text, all made here; a stand-in perf on PATH for the shell script."""

import bisect
import contextlib
import io
import os
import random
import shutil
import struct
import subprocess
import sys
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "ghidra"))
import dccore  # noqa: E402
import fpcore  # noqa: E402
import perf_cpu  # noqa: E402
from test_re import clean_env, make_proc, run, tmpdir, write  # noqa: E402

PERF_CPU_SH = os.path.join(HERE, "perf_cpu.sh")
BASH = shutil.which("bash") or "/bin/bash"

# -- a synthetic PE32+ ---------------------------------------------------------------------------------------------
# Section alignment 0x1000, file alignment 0x200: .text at RVA 0x1000 from file 0x400, .rdata (the unwind data) at
# RVA 0x3000 from file 0x2000 (its virtual size below its raw size), .pdata at RVA 0x4000, and a .bss with nothing
# in the file. The code is int3 (CC) but where `code` puts bytes.

TEXT_RVA, TEXT_RAW, TEXT_SIZE = 0x1000, 0x400, 0x1C00
RDATA_RVA, RDATA_RAW = 0x3000, 0x2000
PDATA_RVA, PDATA_RAW = 0x4000, 0x2200
U_PLAIN, U_F2, U_CHAIN = 0x3000, 0x3010, 0x3020
SPIN_LOOP = bytes([0x31, 0xC0]  # 0x1200 xor eax, eax
                  + [0x90] * 14  # nops up to 0x1210
                  + [0xF3, 0x90,  # 0x1210 pause
                     0x8B, 0x01,  # 0x1212 mov eax, [rcx]
                     0x85, 0xC0,  # 0x1214 test eax, eax
                     0x74, 0xF8,  # 0x1216 je 0x1210
                     0xC3])  # 0x1218 ret


def entry_rva(i):
    return PDATA_RVA + 12 * i


# The exception table of the main test image, sorted by begin: a plain function F1, F2 with three more parts (one
# chained by UNW_FLAG_CHAININFO, one by bit 0 of its unwind RVA, one by bit 0 to the CHAININFO part: two steps),
# the spin function F3, an entry chained to itself (followed MAX_CHAIN steps, then given up), and padding.
ENTRIES = [
    (0x1000, 0x1040, U_PLAIN),  # 0 F1
    (0x1100, 0x1180, U_F2),  # 1 F2
    (0x1200, 0x1240, U_PLAIN),  # 2 F3, the spin loop
    (0x1800, 0x1840, U_CHAIN),  # 3 F2's part, by CHAININFO
    (0x1900, 0x1920, entry_rva(1) + 1),  # 4 F2's part, by bit 0
    (0x1A00, 0x1A10, entry_rva(3) + 1),  # 5 bit 0 to entry 3, then CHAININFO to F2
    (0x1B00, 0x1B10, entry_rva(6) + 1),  # 6 itself
    (0, 0, 0),  # padding
]


def rdata():
    """The unwind data: a plain UNWIND_INFO (version 1, no codes) at 0x3000, F2's with two codes at 0x3010, and at
    0x3020 one with UNW_FLAG_CHAININFO and three codes (rounded up to four), then F2's RUNTIME_FUNCTION."""
    d = bytearray(0x100)
    d[0:4] = bytes([0x01, 0, 0, 0])
    d[0x10:0x18] = bytes([0x01, 0x04, 0x02, 0x00, 0x04, 0x01, 0x02, 0x30])
    d[0x20:0x24] = bytes([0x01 | (perf_cpu.UNW_FLAG_CHAININFO << 3), 0, 3, 0])
    d[0x24:0x2C] = bytes([0x04, 0x01, 0x02, 0x30, 0x01, 0x50, 0x00, 0x00])  # 3 codes and the padding one
    d[0x2C:0x38] = struct.pack("<III", 0x1100, 0x1180, U_F2)
    return bytes(d)


def make_pe(entries=ENTRIES, code=None, image_base=0x1_8000_0000, pdata=True, size_of_image=None):
    """A PE32+ file's bytes. `code`: {rva: bytes} written into .text."""
    pdata_size = 12 * len(entries) if pdata else 0
    pdata_raw = max(0x200, (pdata_size + 0x1FF) // 0x200 * 0x200)
    bss_rva = (PDATA_RVA + max(pdata_size, 1) + 0xFFF) // 0x1000 * 0x1000
    size_of_image = size_of_image or bss_rva + 0x1000
    d = bytearray(PDATA_RAW + pdata_raw)

    def put(at, data):
        d[at:at + len(data)] = data

    put(0, b"MZ")
    put(0x3C, struct.pack("<I", 0x80))
    put(0x80, b"PE\0\0")
    put(0x84, struct.pack("<HH", 0x8664, 4))
    put(0x94, struct.pack("<HH", 240, 0x2022))
    opt = 0x98
    put(opt, struct.pack("<H", 0x20B))
    put(opt + 24, struct.pack("<QII", image_base, 0x1000, 0x200))
    put(opt + 56, struct.pack("<II", size_of_image, 0x400))
    put(opt + 108, struct.pack("<I", 16))
    if pdata:
        put(opt + 112 + 24, struct.pack("<II", PDATA_RVA, pdata_size))
    sections = [(b".text", TEXT_SIZE, TEXT_RVA, TEXT_SIZE, TEXT_RAW), (b".rdata", 0x100, RDATA_RVA, 0x200, RDATA_RAW),
                (b".pdata", pdata_size, PDATA_RVA, pdata_raw, PDATA_RAW), (b".bss", 0x800, bss_rva, 0, 0)]
    for i, (name, vsize, rva, raw_size, raw) in enumerate(sections):
        put(opt + 240 + 40 * i, name + bytes(8 - len(name)) + struct.pack("<IIII", vsize, rva, raw_size, raw))
    put(TEXT_RAW, b"\xCC" * TEXT_SIZE)
    for rva, data in (code or {}).items():
        put(TEXT_RAW + rva - TEXT_RVA, data)
    put(RDATA_RAW, rdata())
    if pdata:
        put(PDATA_RAW, b"".join(struct.pack("<III", *e) for e in entries))
    return bytes(d)


TITLE_CODE = {0x1200: SPIN_LOOP}


def pe_file(d, name, **kw):
    kw.setdefault("code", TITLE_CODE)
    return write(d, name, make_pe(**kw), "wb")


class Image(unittest.TestCase):
    def setUp(self):
        self.d = tmpdir(self)
        self.data = make_pe(code=TITLE_CODE)
        self.path = write(self.d, "x.dll", self.data, "wb")
        self.image = perf_cpu.PEImage(self.path)
        self.addCleanup(self.image.close)

    def test_the_seek_reader_reads_as_the_whole_file_reader(self):
        whole = fpcore.file_reader(self.data)
        r = random.Random(7)
        asks = [(r.randrange(0, 0x6000), r.randrange(0, 40)) for _ in range(3000)]
        asks += [(0, 0x40), (0x3FF, 1), (0x2BFF, 1), (0x2BFF, 2), (0x30FF, 2), (0x4000, 96), (0x5000, 1)]
        for rva, n in asks:
            try:
                want = bytes(whole(rva, n))
            except ValueError:
                want = ValueError
            try:
                got = bytes(self.image.read(rva, n))
            except ValueError:
                got = ValueError
            self.assertEqual(got, want, (hex(rva), n))
        # And a reader that ignored the sections (file offset = RVA) is caught by the same comparison.
        self.assertNotEqual(self.data[0x1210:0x1212], bytes(whole(0x1210, 2)))

    def test_the_layout_and_the_table(self):
        self.assertEqual((self.image.size_of_image, self.image.exception_rva, self.image.exception_size),
                         fpcore.pe_layout(fpcore.file_reader(self.data)))
        self.assertEqual(self.image.size_of_image, 0x6000)
        self.assertEqual(self.image.image_base, 0x1_8000_0000)
        self.assertEqual([(b, e) for b, e, _ in self.image.entries()],
                         sorted(fpcore.pdata_entries(fpcore.file_reader(self.data))))
        self.assertEqual(len(self.image.entries()), 7)  # the padding left out

    def test_functions_and_their_chains(self):
        f = self.image.function_of
        self.assertEqual(f(0x1000), ("function", 0x1000, 0x40))
        self.assertEqual(f(0x103F), ("function", 0x1000, 0x40))
        self.assertEqual(f(0x1040), ("block", 0x1000, 256))  # past F1's end: in no entry
        self.assertEqual(f(0x1150), ("function", 0x1100, 0x80))
        self.assertEqual(f(0x1810), ("function", 0x1100, 0x80))  # CHAININFO
        self.assertEqual(f(0x1905), ("function", 0x1100, 0x80))  # bit 0
        self.assertEqual(f(0x1A00), ("function", 0x1100, 0x80))  # bit 0, then CHAININFO
        self.assertEqual(f(0x1304), ("block", 0x1300, 256))  # a leaf: no entry
        self.assertEqual(self.image.long_chains, 0)
        self.assertEqual(f(0x1B04), ("function", 0x1B00, 0x10))  # a loop: given up after MAX_CHAIN steps
        self.assertEqual(self.image.long_chains, 1)
        f(0x1B08)  # the answer is kept: not counted again
        self.assertEqual(self.image.long_chains, 1)

    def test_a_chain_followed_one_step_short_is_caught(self):
        # The deliberately broken variant: no step at all leaves the parts as functions of their own.
        with mock.patch.object(perf_cpu, "MAX_CHAIN", 0):
            image = perf_cpu.PEImage(self.path)
            self.addCleanup(image.close)
            self.assertEqual(image.function_of(0x1810), ("function", 0x1800, 0x40))
        with mock.patch.object(perf_cpu, "MAX_CHAIN", 1):
            image = perf_cpu.PEImage(self.path)
            self.addCleanup(image.close)
            self.assertEqual(image.function_of(0x1A00), ("function", 0x1800, 0x40))  # one step of two

    def test_spin_samples(self):
        spins = self.image.spins
        self.assertTrue(spins(0x1210))  # on the PAUSE
        self.assertTrue(spins(0x1212))  # the instruction after it
        self.assertTrue(spins(0x1216))  # 6 bytes after it
        self.assertFalse(spins(0x1217))  # 7 bytes after: the PAUSE's first byte is outside the window
        self.assertFalse(spins(0x120F))  # before it: its second byte is outside the window
        self.assertFalse(spins(0x1004))  # the window starts in the headers: not one section
        self.assertFalse(spins(0x1008))
        self.assertFalse(spins(0x5004))  # .bss: nothing in the file
        self.assertFalse(spins(2))

    def test_the_lookup_answers_as_a_plain_scan(self):
        r = random.Random(3)
        entries, at = [], 0x1000
        while at < 0x2800:
            at += r.choice([0, 0, 4, 16])
            size = r.randrange(1, 64)
            if at + size > 0x2C00:
                break
            entries.append((at, at + size, U_PLAIN))
            at += size
        r.shuffle(entries)  # the table's order is not the lookup's
        path = write(self.d, "many.dll", make_pe(entries), "wb")
        image = perf_cpu.PEImage(path)
        self.addCleanup(image.close)
        ordered = sorted(entries)
        missed = 0
        for _ in range(4000):
            rva = r.randrange(0xF00, 0x2D00)
            plain = next((e for e in entries if e[0] <= rva < e[1]), None)
            self.assertEqual(image.entry_at(rva), plain, hex(rva))
            # The deliberately broken variant, the entry before without its end checked, must differ somewhere.
            j = bisect.bisect_right([e[0] for e in ordered], rva) - 1
            missed += (ordered[j] if j >= 0 else None) != plain
        self.assertGreater(missed, 0)

    def test_an_image_without_pdata_is_counted_by_block(self):
        path = write(self.d, "bare.dll", make_pe(pdata=False), "wb")
        image = perf_cpu.PEImage(path)
        self.addCleanup(image.close)
        self.assertFalse(image.has_table())
        self.assertEqual(image.function_of(0x1234), ("block", 0x1200, 256))

    def test_other_files_are_refused(self):
        for name, data in (("elf.so", b"\x7fELF" + bytes(60)), ("short", b"MZ"), ("pe32", self.data[:0x98] +
                                                                                    b"\x0b\x01" + self.data[0x9A:])):
            with self.assertRaises(ValueError, msg=name):
                perf_cpu.PEImage(write(self.d, name, data, "wb"))


# -- modules -------------------------------------------------------------------------------------------------------

class Roles(unittest.TestCase):
    def test_roles_by_basename_and_folder(self):
        pe = {
            "/c/cache/victory-image-0123456789abcdef.dll": "title",
            "/c/cache/victory-image-0123456789abcdef-p89abcdef.dll": "title",
            "/c/cache/victory-image-0123.dll": "wine",
            "/o/bin/victory.exe": "layer",
            "/p/files/lib/wine/vkd3d-proton/x86_64-windows/d3d12.dll": "vkd3d-proton",
            "/p/files/lib/wine/vkd3d-proton/x86_64-windows/d3d12core.dll": "vkd3d-proton",
            "/p/files/lib/wine/dxvk/x86_64-windows/dxgi.dll": "dxgi",
            "/p/files/lib/wine/nvapi/x86_64-windows/nvapi64.dll": "nvapi",
            "/pfx/drive_c/windows/system32/nvngx_dlss.dll": "dlss",
            "/pfx/drive_c/windows/system32/_nvngx.dll": "dlss",
            "/p/files/lib/wine/x86_64-windows/winevulkan.dll": "vulkan",
            "/p/files/lib/wine/x86_64-windows/ntdll.dll": "wine",
        }
        elf = {
            "/p/files/lib/wine/x86_64-unix/ntdll.so": "wine-unix",
            "/usr/lib/wine/x86_64-unix/win32u.so": "wine-unix",
            "/p/files/bin/wine64-preloader": "wine-unix",
            "/p/files/lib/wine/x86_64-unix/winevulkan.so": "vulkan",
            "/usr/lib/libvulkan.so.1": "vulkan",
            "/usr/lib/libnvidia-glcore.so.570.1": "driver",
            "/usr/lib/libGLX_nvidia.so.0": "driver",
            "/usr/lib/libcuda.so.1": "driver",
            "/usr/lib/libc.so.6": "system",
            "/usr/lib/winelib/x.so": "system",
        }
        for path, role in pe.items():
            self.assertEqual(perf_cpu.role_of(path, True), role, path)
        for path, role in elf.items():
            self.assertEqual(perf_cpu.role_of(path, False), role, path)

    def test_the_kernel_and_what_no_module_holds(self):
        index = perf_cpu.ModuleIndex([])
        self.assertIs(index.find(0), perf_cpu.KERNEL)
        self.assertIs(index.find(1 << 47), perf_cpu.KERNEL)
        self.assertIs(index.find(0xFFFF_FFFF_8100_0000), perf_cpu.KERNEL)
        self.assertIs(index.find((1 << 47) - 1), perf_cpu.ANONYMOUS)


def reference_find(modules, ip):
    """The module holding an ip, the slow way: every range looked at; of those holding it, the one starting last,
    and of two starting alike the one listed later."""
    if ip == 0 or ip >= 1 << 47:
        return perf_cpu.KERNEL
    best = None
    for order, m in enumerate(modules):
        for start, end in m.ranges:
            if start <= ip < end and (best is None or (start, order) > best[0]):
                best = ((start, order), m)
    return best[1] if best else perf_cpu.ANONYMOUS


class Index(unittest.TestCase):
    def test_the_index_answers_as_the_reference(self):
        for seed in range(5):
            r = random.Random(seed)
            modules = []
            for i in range(60):
                ranges = []
                for _ in range(r.randrange(1, 4)):
                    start = r.randrange(0x10000, 0x90000, 0x1000)
                    ranges.append((start, start + r.choice([0x1000, 0x3000, 0x20000])))
                modules.append(perf_cpu.Module("system", "/m%d" % i, "elf", ranges))
            index = perf_cpu.ModuleIndex(modules)
            for _ in range(3000):
                ip = r.randrange(0x8000, 0xC0000)
                self.assertIs(index.find(ip), reference_find(modules, ip), (seed, hex(ip)))

    def test_an_index_that_looks_at_one_range_only_is_caught(self):
        # The deliberately broken variant: the range starting last below the ip, without walking back to a longer
        # one that holds it. The comparison above must catch it.
        class OneRange(perf_cpu.ModuleIndex):
            def find(self, ip):
                j = bisect.bisect_right(self.starts, ip) - 1
                return self.modules[j] if j >= 0 and self.ends[j] > ip else perf_cpu.ANONYMOUS

        r = random.Random(0)
        modules = [perf_cpu.Module("system", "/a", "elf", [(0x10000, 0x30000)]),
                   perf_cpu.Module("system", "/b", "elf", [(0x18000, 0x19000)])]
        broken = OneRange(modules)
        self.assertIs(broken.find(0x1A000), perf_cpu.ANONYMOUS)
        self.assertIs(perf_cpu.ModuleIndex(modules).find(0x1A000), reference_find(modules, 0x1A000))
        self.assertEqual(reference_find(modules, 0x1A000).path, "/a")
        self.assertTrue(any(broken.find(ip) is not reference_find(modules, ip)
                            for ip in (r.randrange(0x8000, 0x40000) for _ in range(500))))


# -- a process: its files, maps, threads and samples ------------------------------------------------------------------

PID = 4242
TITLE_AT = 0x1_4000_0000
TITLE2_AT = 0x1_5000_0000
D3D_AT = 0x6FFF_0000_0000
NTDLL_SO_AT = 0x7F00_0000_0000
JIT_AT = 0x7F20_0000_0000
LAYER_AT = 0x7FF6_0000_0000
VDSO_AT = 0x7FFC_0000_0000
KERNEL_IP = 0xFFFF_FFFF_8100_0010


class Process:
    """The files of a synthetic process under `d`, its maps at the start and the end of a span, its threads, and
    perf's text for it."""

    def __init__(self, d):
        self.d = d
        self.title = pe_file(d, "cache/victory-image-0123456789abcdef.dll")
        # A title DLL, loaded during the span: smaller, without .pdata (counted by block).
        self.title2 = write(d, "cache/victory-image-fedcba9876543210-p01234567.dll",
                            make_pe(pdata=False, size_of_image=0x5000), "wb")
        self.layer = pe_file(d, "deploy/victory.exe", code={})
        self.d3d = pe_file(d, "proton/files/lib/wine/vkd3d-proton/x86_64-windows/d3d12core.dll", code={})
        self.ntdll_so = write(d, "proton/files/lib/wine/x86_64-unix/ntdll.so", b"\x7fELF" + bytes(60), "wb")
        self.other = pe_file(d, "games/Some Folder/thing.dll", code={})
        self.start_maps = "\n".join([
            "%x-%x r--p 00000000 08:01 11                         %s" % (TITLE_AT, TITLE_AT + 0x1000, self.title),
            "%x-%x r-xp 00000000 00:00 0 " % (TITLE_AT + 0x1000, TITLE_AT + 0x3000),
            "%x-%x rw-p 00000000 00:00 0" % (TITLE_AT + 0x3000, TITLE_AT + 0x6000),
            "%x-%x r--p 00000000 08:01 13 %s" % (D3D_AT, D3D_AT + 0x1000, self.d3d),
            "%x-%x r-xp 00000400 08:01 13 %s" % (D3D_AT + 0x1000, D3D_AT + 0x3000, self.d3d),
            "%x-%x r--p 00000000 08:01 14 %s" % (NTDLL_SO_AT, NTDLL_SO_AT + 0x1000, self.ntdll_so),
            "%x-%x r-xp 00001000 08:01 14 %s" % (NTDLL_SO_AT + 0x1000, NTDLL_SO_AT + 0x5000, self.ntdll_so),
            "%x-%x rwxp 00000000 00:00 0 " % (JIT_AT, JIT_AT + 0x10000),
            "%x-%x r--p 00000000 08:01 15 %s" % (LAYER_AT, LAYER_AT + 0x1000, self.layer),
            "%x-%x r-xp 00000000 00:00 0" % (LAYER_AT + 0x1000, LAYER_AT + 0x6000),
            "%x-%x rw-p 00000000 00:00 0                          [heap]" % (0x5000_0000, 0x5100_0000),
            "%x-%x r-xp 00000000 00:00 0                          [vdso]" % (VDSO_AT, VDSO_AT + 0x2000),
        ]) + "\n"
        self.end_maps = self.start_maps + "\n".join([
            "%x-%x r--p 00000000 08:01 12 %s" % (TITLE2_AT, TITLE2_AT + 0x1000, self.title2),
            "%x-%x r--p 00000000 08:01 16 %s" % (0x1_6000_0000, 0x1_6000_1000, self.other),
        ]) + "\n"


# Threads: (tid, name, ticks, run ns, wait ns) at the start and the end of the span.
START_TASKS = [
    (100, "title-main", 0, 1_000_000_000, 0),
    (101, "victory-list-0", 0, 2_000_000_000, 0),
    (102, "Worker (x) 1", 0, 500_000_000, 0),
    (103, "Worker (z) 3", 0, 700_000_000, 0),  # ends during the span
    (105, "victory-heap-sy", 0, 10_000_000, 0),
]
END_TASKS = [
    (100, "title-main", 0, 1_600_000_000, 0),  # 600 ms
    (101, "victory-list-0", 0, 2_800_000_000, 0),  # 800 ms
    (102, "Worker (x) 1", 0, 640_000_000, 0),  # 140 ms
    (105, "victory-heap-sy", 0, 40_000_000, 0),  # 30 ms, never sampled
]


def perf_line(tid, period, ip, event="cycles", pid=None):
    """A line of `perf script -F tid,period,event,ip` as perf 6.8 prints it (fields in its own order)."""
    who = "%d/%d" % (pid, tid) if pid else "%d" % tid
    return "%7s %10d %s:  %16x\n" % (who, period, event, ip)


# The samples: (tid, period units, ip). Thread 100 has 0.1 ms a unit (600 ms over 6000), 101 0.2 ms (800 over
# 4000), 102 0.14 ms (140 over 1000); the process's average is 1540 ms over 11000 units, 0.14 ms: thread 103 (ended
# during the span) and 104 (in neither snapshot) take it.
SAMPLES = [
    (100, 1000, TITLE_AT + 0x1004),
    (100, 1000, TITLE_AT + 0x1004),
    (100, 1000, TITLE_AT + 0x1008),
    (100, 1000, TITLE_AT + 0x1212),  # the spin loop: in the title's anonymous code mapping, past its headers
    (100, 2000, KERNEL_IP),
    (101, 3000, LAYER_AT + 0x1004),
    (101, 1000, D3D_AT + 0x1110),  # in a section mapped from the file
    (102, 300, JIT_AT + 0x10),
    (102, 200, TITLE_AT + 0x1304),  # a leaf: in no .pdata entry
    (102, 500, NTDLL_SO_AT + 0x1100),
    (103, 300, TITLE_AT + 0x1810),  # a chained part of F2
    (103, 200, TITLE2_AT + 0x1010),  # in a module of the end's maps only
    (104, 100, TITLE_AT + 0x1004),
]

# What they make, in ms over the span (100 frames: ms a frame is a hundredth).
EXPECTED_GROUPS = {"title-main-workers": 600, "list": 800, "title-other": 210, "unseen": 14, "heap-sync-records": 30}
EXPECTED_ROLES = {"title": 512, "kernel": 200, "layer": 600, "vkd3d-proton": 200, "anonymous": 42,
                  "wine-unix": 70, "unsampled": 30}
# (module name, kind, entry): (ms, spin ms, hottest ip RVA, {group: ms})
EXPECTED_ROWS = {
    ("title", "function", 0x1000): (314, 0, 0x1004, {"title-main-workers": 300, "unseen": 14}),
    ("title", "function", 0x1200): (100, 100, 0x1212, {"title-main-workers": 100}),
    ("title", "function", 0x1100): (42, 0, 0x1810, {"title-other": 42}),
    ("title", "block", 0x1300): (28, 0, 0x1304, {"title-other": 28}),
    ("title.2", "block", 0x1000): (28, 0, 0x1010, {"title-other": 28}),
    ("victory.exe", "function", 0x1000): (600, 0, 0x1004, {"list": 600}),
    ("d3d12core.dll", "function", 0x1100): (200, 0, 0x1110, {"list": 200}),
    ("kernel", "module", None): (200, 0, None, {"title-main-workers": 200}),
    ("anonymous", "module", None): (42, 0, None, {"title-other": 42}),
    ("ntdll.so", "module", None): (70, 0, None, {"title-other": 70}),
    ("unsampled", "module", None): (30, 0, None, {"heap-sync-records": 30}),
}
EXPECTED_OFFSETS = ("+0x1004\t# 3.14 ms a frame, 0% spin, function +0x1000\n"
                    "+0x1212\t# 1.00 ms a frame, 100% spin, function +0x1200\n"
                    "+0x1810\t# 0.42 ms a frame, 0% spin, function +0x1100\n"
                    "+0x1304\t# 0.28 ms a frame, 0% spin, block +0x1300 (in no .pdata entry)\n")


def perf_text():
    lines = [perf_line(tid, period, ip) for tid, period, ip in SAMPLES]
    lines[1] = perf_line(100, 1000, TITLE_AT + 0x1004, pid=PID)  # with the pid: pid/tid
    return "".join(lines)


def make_trees(d, process):
    start, end = os.path.join(d, "proc-start"), os.path.join(d, "proc-end")
    make_proc(start, PID, START_TASKS, ["Z:\\v\\victory.exe", "run", "Z:\\t\\title.exe"])
    make_proc(end, PID, END_TASKS)
    write(start, "%d/maps" % PID, process.start_maps)
    write(end, "%d/maps" % PID, process.end_maps)
    return start, end


def ms(ns):
    return round(ns / 1e6, 6)


def tokens(text, label):
    """The words after `label` on the first line of the summary that starts with it and a space."""
    for line in text.split("\n"):
        if line.startswith(label + " "):
            return line[len(label):].split()
    raise AssertionError("no line starts with %r" % label)


class Samples(unittest.TestCase):
    def test_lines_as_perf_prints_them(self):
        p = perf_cpu.parse_sample
        self.assertEqual(p("   1665    1001001 task-clock:  ffffffff82215155\n"), (1665, 1001001, "task-clock",
                                                                                   0xFFFF_FFFF_8221_5155))
        self.assertEqual(p("   1665    1001001 cycles:           1633727\n"), (1665, 1001001, "cycles", 0x1633727))
        self.assertEqual(p("1665/1666 250000 cpu_core/cycles/:  7f0012345678"), (1666, 250000, "cpu_core/cycles/",
                                                                                0x7F00_1234_5678))
        self.assertEqual(p("   1665    1001001      7fdcbaf9bc62"), (1665, 1001001, None, 0x7FDC_BAF9_BC62))
        for bad in ["", "# header", "garbage", "1665 cycles: 7f00", "1665 12 13 cycles: 7f00", "x 12 cycles: 7f00",
                    "1665 12 cycles: zz", "1665 12 cycles:", "1665 0x12 cycles: 7f00"]:
            self.assertIsNone(p(bad), bad)

    def test_samples_are_summed_by_thread_and_ip(self):
        lines = [perf_line(1, 10, 0x100), perf_line(1, 5, 0x100), perf_line(2, 7, 0x100, "cpu-clock"), "junk\n",
                 "# comment\n", "\n"]
        by_thread, events, counts = perf_cpu.read_samples(lines)
        self.assertEqual(by_thread, {1: {0x100: 15}, 2: {0x100: 7}})
        self.assertEqual(events, {"cycles": 2, "cpu-clock": 1})
        self.assertEqual(counts, {"lines": 6, "samples": 3, "malformed": 1})


class Threads(unittest.TestCase):
    def test_span_times_and_scales(self):
        start = {1: ("list", 100), 2: ("list", 500), 3: ("wide", 50)}
        end = {1: ("submit", 300), 2: ("list", 20), 4: ("storage", 70)}
        times = perf_cpu.span_times(start, end)
        # The end's group; a reused id (time went down) counts whole; ended: not known; new: whole.
        self.assertEqual(times, {1: ("submit", 200), 2: ("list", 20), 3: ("wide", None), 4: ("storage", 70)})
        scales, average, averaged = perf_cpu.thread_scales({1: {0x10: 50, 0x20: 50}, 3: {0x10: 10}, 9: {0x10: 1},
                                                            4: {0x30: 35}}, times)
        self.assertEqual(scales[1], 2.0)
        self.assertEqual(scales[4], 2.0)
        self.assertEqual(average, 270 / 135)
        self.assertEqual((scales[3], scales[9], averaged), (2.0, 2.0, [3, 9]))

    def test_the_snapshot_holds_groups_and_times_not_names(self):
        d = tmpdir(self)
        process = Process(d)
        start, _ = make_trees(d, process)
        csv = write(d, "f.csv", "frame,at_us,frame_us\n100,1,1\n")
        clock, frame, groups, maps = perf_cpu.snapshot(start, PID, [], csv)
        self.assertEqual(frame, 100)
        self.assertEqual(maps, process.start_maps)
        self.assertEqual(groups, {100: ("title-main-workers", 1_000_000_000), 101: ("list", 2_000_000_000),
                                  102: ("title-other", 500_000_000), 103: ("title-other", 700_000_000),
                                  105: ("heap-sync-records", 10_000_000)})
        text = perf_cpu.snapshot_text(clock, frame, groups)
        self.assertNotIn("Worker", text)
        path = write(d, "s.threads", text)
        self.assertEqual(perf_cpu.read_snapshot(path), (clock, 100, groups))
        self.assertEqual(perf_cpu.read_snapshot(write(d, "n.threads", perf_cpu.snapshot_text(5, None, {})))[1], None)
        with self.assertRaises(ValueError):
            perf_cpu.read_snapshot(write(d, "bad.threads", "clock_ns 1\n7\tnot-a-group\t3\n"))


class Profile(unittest.TestCase):
    def setUp(self):
        self.d = tmpdir(self)
        self.process = Process(self.d)
        self.start_tree, self.end_tree = make_trees(self.d, self.process)
        csv = write(self.d, "f.csv", "frame,at_us,frame_us\n100,1,1\n")
        s = perf_cpu.snapshot(self.start_tree, PID, [], csv)
        write(self.d, "f.csv", "frame,at_us,frame_us\n100,1,1\n200,2,1\n")
        e = perf_cpu.snapshot(self.end_tree, PID, [], csv)
        self.start, self.end = s[:3], e[:3]
        self.maps = [s[3], e[3]]
        self.out = os.path.join(self.d, "out", "cpu-t")
        os.makedirs(os.path.dirname(self.out))

    def analyse(self, text=None):
        return perf_cpu.analyse(io.StringIO(text or perf_text()), self.start, self.end, self.maps, self.out, 40, "999")

    def test_modules_from_both_snapshots(self):
        modules, notes = perf_cpu.build_modules(self.maps)
        self.addCleanup(lambda: [m.pe.close() for m in modules if m.pe is not None])
        got = {m.name: (m.role, m.kind, sorted(m.ranges)) for m in modules}
        self.assertEqual(got, {
            # A PE image spans SizeOfImage from its headers' mapping, over the anonymous mappings of its sections.
            "title": ("title", "pe", [(TITLE_AT, TITLE_AT + 0x6000)]),
            "title.2": ("title", "pe", [(TITLE2_AT, TITLE2_AT + 0x5000)]),
            "d3d12core.dll": ("vkd3d-proton", "pe", [(D3D_AT, D3D_AT + 0x6000)]),
            "victory.exe": ("layer", "pe", [(LAYER_AT, LAYER_AT + 0x6000)]),
            "pe-other": ("wine", "pe", [(0x1_6000_0000, 0x1_6000_6000)]),  # not Wine's folder: no name printed
            "ntdll.so": ("wine-unix", "elf", [(NTDLL_SO_AT, NTDLL_SO_AT + 0x1000), (NTDLL_SO_AT + 0x1000,
                                                                                     NTDLL_SO_AT + 0x5000)]),
            "vdso": ("system", "vdso", [(VDSO_AT, VDSO_AT + 0x2000)]),
        })
        self.assertEqual(notes, [])

    def test_an_image_range_stops_at_another_files_mapping(self):
        maps = self.process.start_maps.replace("%x-%x rw-p 00000000 00:00 0\n" % (TITLE_AT + 0x3000, TITLE_AT + 0x6000),
                                               "%x-%x r--p 00000000 08:01 14 %s\n" % (TITLE_AT + 0x4000, TITLE_AT + 0x5000,
                                                                                    self.process.ntdll_so))
        modules, _ = perf_cpu.build_modules([maps])
        self.addCleanup(lambda: [m.pe.close() for m in modules if m.pe is not None])
        self.assertEqual([m.ranges for m in modules if m.name == "title"], [[(TITLE_AT, TITLE_AT + 0x4000)]])

    def test_each_threads_time_is_exact_and_split_by_its_samples(self):
        _, p = self.analyse()
        self.assertEqual({g: ms(ns) for g, ns in p.groups.items()}, EXPECTED_GROUPS)
        self.assertEqual({r: ms(ns) for r, ns in p.roles.items()}, EXPECTED_ROLES)
        self.assertEqual(ms(p.total), 1654)
        got = {(row.module.name, row.kind, row.entry): (ms(row.ns), ms(row.spin), row.hottest(),
                                                        {g: ms(ns) for g, ns in row.groups.items()})
               for row in p.rows.values()}
        self.assertEqual(got, EXPECTED_ROWS)
        self.assertEqual({g: ms(ns) for g, ns in p.group_spin.items()}, {"title-main-workers": 100})
        self.assertEqual({r: ms(ns) for r, ns in p.role_spin.items()}, {"title": 100})
        self.assertEqual(ms(p.cells[("title-main-workers", "kernel")]), 200)
        self.assertEqual((p.averaged, ms(p.averaged_ns), p.unsampled_threads), ([103, 104], 84, 1))
        # Scaling every thread by the process's average instead (one ratio for all) gives the layer 420 ms, not
        # 600: the per-thread totals are what the test pins.
        self.assertNotEqual(ms(3000 * 1540 / 11000 * 1e6), 600)

    def test_the_outputs(self):
        text, _ = self.analyse()
        with open(self.out + ".txt") as f:
            self.assertEqual(f.read(), text)
        with open(self.out + ".offsets.txt") as f:
            offsets = f.read()
        self.assertTrue(offsets.endswith(EXPECTED_OFFSETS), offsets)
        self.assertEqual(dccore.parse_offsets(offsets), [(0x1004, False), (0x1212, False), (0x1304, False),
                                                         (0x1810, False)])
        with open(self.out + ".functions.tsv") as f:
            rows = [line.rstrip("\n").split("\t") for line in f]
        self.assertEqual(rows[0], ["role", "module", "kind", "entry", "size", "ms_a_frame", "share_pct", "spin_pct",
                                   "hottest", "groups", "name"])
        self.assertEqual(rows[1], ["layer", "victory.exe", "function", "0x1000", "64", "6.0000", "36.28", "0.00",
                                   "0x1004", "list 100%", "-"])
        self.assertIn(["title", "title", "function", "0x1200", "64", "1.0000", "6.05", "100.00", "0x1212",
                       "title-main-workers 100%", "-"], rows)
        self.assertIn(["title", "title", "function", "0x1000", "64", "3.1400", "18.98", "0.00", "0x1004",
                       "title-main-workers 96%, unseen 4%", "-"], rows)
        self.assertIn(["kernel", "kernel", "module", "-", "-", "2.0000", "12.09", "0.00", "-",
                       "title-main-workers 100%", "-"], rows)
        self.assertEqual(len(rows), 1 + len(EXPECTED_ROWS))
        self.assertAlmostEqual(sum(float(r[5]) for r in rows[1:]), 16.54)
        # The summary: per frame, the tables asked for, and nothing local.
        self.assertIn("total      16.54 ms a frame of processor time", text)
        self.assertIn("frames 100 to 200 (100 frames)", text)
        self.assertEqual(tokens(text, "title-main-workers"), ["6.00", "36.3%", "16.7%", "33.3%", "1"])
        self.assertEqual(tokens(text, "list"), ["8.00", "48.4%", "0.0%", "0.0%", "1"])
        self.assertEqual(tokens(text, "title"), ["5.12", "31.0%", "19.5%"])  # the role
        self.assertEqual(tokens(text, "+0x1200"), ["1.00", "100.0%", "title-main-workers", "100%"])
        self.assertEqual(tokens(text, "+0x1000"), ["3.14", "0.0%", "title-main-workers", "96%,", "unseen", "4%"])
        self.assertEqual(tokens(text, "title.2 +0x1000 block"), ["0.28", "0.0%", "title-other", "100%"])
        self.assertEqual(tokens(text, "victory.exe"), ["6.00", "36.3%", "0.0%", "layer"])  # the module
        self.assertEqual(tokens(text, "d3d12core.dll +0x1100"), ["2.00", "0.0%", "list", "100%"])
        self.assertEqual(tokens(text, "title-main-workers x kernel"), ["2.00", "12.1%"])
        self.assertIn("unattributed 5.9%: 2.5% in no module (anonymous code), 3.4% in PE code", text)
        self.assertIn("averaged    5.1%: 2 threads", text)
        for local in (self.d, "Worker", "victory-image", "Some Folder", "thing.dll", "deploy", "x86_64-", "cache"):
            self.assertNotIn(local, text + offsets)

    def test_our_layers_names(self):
        # With victory.pdb beside victory.exe and a stand-in llvm-symbolizer that names an address by itself: a
        # function is asked by its entry, a block by its hottest offset (the preferred base 0x180000000 plus it).
        write(self.d, "deploy/victory.pdb", b"", "wb")
        bin_dir = os.path.join(self.d, "bin")
        os.chmod(write(bin_dir, "llvm-symbolizer", "#!/usr/bin/env bash\nwhile read -r a; do printf "
                       "'{\"Address\":\"%s\",\"Symbol\":[{\"FunctionName\":\"ours::at_%s\"}]}\\n' \"$a\" \"$a\"; done\n"),
                 0o755)
        with mock.patch.dict(os.environ, {"PATH": bin_dir + os.pathsep + os.environ.get("PATH", "")}):
            text, _ = self.analyse(perf_text() + perf_line(101, 10, LAYER_AT + 0x1304))
        self.assertIn("list 100% | ours::at_0x180001000", text)
        self.assertIn("list 100% | ours::at_0x180001304", text)
        self.assertNotIn("no names", text)
        with open(self.out + ".functions.tsv") as f:
            names = {line.split("\t")[3]: line.rstrip("\n").split("\t")[10] for line in f if line.startswith("layer")}
        self.assertEqual(names, {"0x1000": "ours::at_0x180001000", "0x1300": "ours::at_0x180001304"})

    def test_per_second_without_frames(self):
        start = (self.start[0], None, self.start[2])
        end = (self.start[0] + 4_000_000_000, None, self.end[2])
        text, _ = perf_cpu.analyse(io.StringIO(perf_text()), start, end, self.maps, self.out)
        self.assertIn("figures are ms a second", text)
        self.assertIn("total      413.50 ms a second", text)  # 1654 ms over 4 s
        with open(self.out + ".offsets.txt") as f:
            self.assertIn("+0x1004\t# 78.50 ms a second, 0% spin, function +0x1000\n", f.read())

    def test_another_event_and_bad_lines_are_said(self):
        text, _ = self.analyse(perf_text().replace("cycles:", "task-clock:", 1) + "not a sample\n")
        self.assertIn("perf sampled another event than cycles", text)
        self.assertIn("1 lines of perf's text were no sample", text)

    def test_no_title_sample_writes_no_offsets_file(self):
        self.analyse(perf_line(101, 10, LAYER_AT + 0x1004))
        self.assertFalse(os.path.exists(self.out + ".offsets.txt"))
        with self.assertRaises(ValueError):
            self.analyse("junk\n")

    def test_main_refuses_the_checkout_and_runs_from_files(self):
        start = write(self.d, "out/cpu-t.start.threads", perf_cpu.snapshot_text(*self.start))
        end = write(self.d, "out/cpu-t.end.threads", perf_cpu.snapshot_text(*self.end))
        maps = [write(self.d, "out/cpu-t.maps", self.maps[0]), write(self.d, "out/cpu-t.end.maps", self.maps[1])]
        perf = write(self.d, "perf.txt", perf_text())
        argv = ["analyse", "--start", start, "--end", end, "--maps", maps[0], "--maps", maps[1], "--perf", perf]
        with contextlib.redirect_stdout(io.StringIO()) as said:
            self.assertEqual(perf_cpu.main(argv + ["--out-prefix", self.out, "--hz", "999"]), 0)
        self.assertIn("16.54 ms a frame", said.getvalue())
        checkout = os.path.join(self.d, "checkout")
        write(checkout, ".victory-root", "")
        with contextlib.redirect_stderr(io.StringIO()) as said:
            self.assertEqual(perf_cpu.main(argv + ["--out-prefix", os.path.join(checkout, "cpu-t")]), 1)
            self.assertEqual(perf_cpu.main(["snapshot", "--pid", str(PID), "--out", os.path.join(checkout, "s")]), 1)
            self.assertEqual(perf_cpu.main(argv + ["--out-prefix", self.out, "--top", "257"]), 2)
        self.assertIn("inside the checkout", said.getvalue())
        self.assertEqual(os.listdir(checkout), [".victory-root"])


# -- our layer's names ---------------------------------------------------------------------------------------------

class LayerNames(unittest.TestCase):
    def layer(self, d, pdb=True):
        path = pe_file(d, "deploy/victory.exe", code={}, image_base=0x1_4000_0000)
        if pdb:
            write(d, "deploy/victory.pdb", b"", "wb")
        maps = "%x-%x r--p 00000000 08:01 15 %s\n" % (LAYER_AT, LAYER_AT + 0x1000, path)
        modules, _ = perf_cpu.build_modules([maps])
        self.addCleanup(lambda: [m.pe.close() for m in modules if m.pe is not None])
        return modules[0]

    def stand_in(self, d, body):
        bin_dir = os.path.join(d, "bin")
        os.chmod(write(bin_dir, "llvm-symbolizer", "#!/usr/bin/env bash\n" + body), 0o755)
        return mock.patch.dict(os.environ, {"PATH": bin_dir + os.pathsep + os.environ.get("PATH", "")})

    def test_names_come_from_the_preferred_base_plus_the_rva(self):
        d = tmpdir(self)
        layer = self.layer(d)
        echo = ('while read -r a; do printf \'{"Address":"%s","ModuleName":"m","Symbol":[{"FunctionName":"ours::at_%s"'
                '}]}\\n\' "$a" "$a"; done\n')
        with self.stand_in(d, echo):
            self.assertEqual(perf_cpu.layer_names(layer, [0x1000, 0x1100]),
                             ({0x1000: "ours::at_0x140001000", 0x1100: "ours::at_0x140001100"}, None))

    def test_it_fails_soft(self):
        d = tmpdir(self)
        layer = self.layer(d)
        with self.stand_in(d, "echo not json; exit 3\n"):
            self.assertEqual(perf_cpu.layer_names(layer, [0x1000]), ({}, "llvm-symbolizer named none of them"))
        with self.stand_in(d, 'echo \'{"Address":"0x0","Error":{"Message":"no pdb"}}\'\n'):
            self.assertEqual(perf_cpu.layer_names(layer, [0x1000])[0], {})
        with self.stand_in(d, "sleep 5\n"):
            self.assertEqual(perf_cpu.layer_names(layer, [0x1000], timeout=0.5), ({}, "llvm-symbolizer did not run"))
        with mock.patch.dict(os.environ, {"PATH": os.path.join(d, "nothing")}):
            self.assertEqual(perf_cpu.layer_names(layer, [0x1000]), ({}, "llvm-symbolizer is not on PATH"))
        with self.stand_in(d, "exit 0\n"):
            self.assertEqual(perf_cpu.layer_names(self.layer(tmpdir(self), pdb=False), [0x1000]),
                             ({}, "no victory.pdb beside victory.exe"))

    @unittest.skipUnless(all(shutil.which(t) for t in ("clang-cl", "lld-link", "llvm-symbolizer")),
                         "needs clang-cl, lld-link and llvm-symbolizer")
    def test_a_real_pe_and_pdb(self):
        # A PE linked with its PDB elsewhere, the PDB then moved beside it: llvm-symbolizer must find it there and
        # take the preferred image base plus the RVA.
        d = tmpdir(self)
        source = write(d, "build/t.c", "volatile int g;\n"
                       "__declspec(noinline) int leaf(int a) { return a + 1; }\n"
                       "__declspec(noinline) int big(int x) { int a[64]; for (int i = 0; i < 64; i++) a[i] = leaf(i);"
                       " return a[x & 63] + g; }\n"
                       "int start(void) { return big(3); }\n")
        build = os.path.dirname(source)
        subprocess.run(["clang-cl", "/nologo", "/O1", "/Z7", "/GS-", "/c", source, "/Fo" + os.path.join(build, "t.obj")],
                       check=True, capture_output=True)
        subprocess.run(["lld-link", "/nologo", "/entry:start", "/subsystem:console", "/nodefaultlib", "/debug",
                        "/pdb:" + os.path.join(build, "victory.pdb"), "/out:" + os.path.join(build, "victory.exe"),
                        os.path.join(build, "t.obj")], check=True, capture_output=True)
        deploy = os.path.join(d, "deploy")
        os.makedirs(deploy)
        shutil.copy(os.path.join(build, "victory.exe"), deploy)
        shutil.move(os.path.join(build, "victory.pdb"), deploy)
        maps = "%x-%x r--p 00000000 08:01 15 %s\n" % (LAYER_AT, LAYER_AT + 0x1000, os.path.join(deploy, "victory.exe"))
        modules, _ = perf_cpu.build_modules([maps])
        self.addCleanup(lambda: [m.pe.close() for m in modules if m.pe is not None])
        layer = modules[0]
        entries = layer.pe.entries()
        self.assertEqual(len(entries), 1)  # big has a frame; leaf and start need no unwind data
        names, why = perf_cpu.layer_names(layer, [entries[0][0]])
        self.assertEqual((names, why), ({entries[0][0]: "big"}, None))


# -- perf_cpu.sh -----------------------------------------------------------------------------------------------------

class Script(unittest.TestCase):
    def setUp(self):
        self.d = tmpdir(self)
        self.process = Process(self.d)
        self.start_tree, self.end_tree = make_trees(self.d, self.process)
        self.csv = write(self.d, "logs/play-t.frametime.csv", "frame,at_us,frame_us\n100,1,1\n")
        self.bin = os.path.join(self.d, "bin")
        self.said = os.path.join(self.d, "perf-args.txt")
        fixture = write(self.d, "perf-script.txt", perf_text())
        # A stand-in perf: `record` writes its data file and lets 100 frames pass; `script` prints the fixture.
        os.chmod(write(self.bin, "perf", "#!/usr/bin/env bash\n"
                       f"echo \"$*\" >> {self.said}\n"
                       "case \"$1\" in\n"
                       "  record) while [ $# -gt 0 ]; do [ \"$1\" = -o ] && out=\"$2\"; shift; done\n"
                       "          echo data > \"$out\"\n"
                       f"          echo 200,2,1 >> {self.csv} ;;\n"
                       f"  script) cat {fixture} ;;\n"
                       "esac\n"), 0o755)

    def env(self, **extra):
        env = clean_env(VL_PROC=self.start_tree, VL_PROC_END=self.end_tree, RE_STAMP="t",
                        VL_RE=os.path.join(self.d, "kb"), **extra)
        env["PATH"] = self.bin + os.pathsep + env.get("PATH", "")
        return env

    def test_the_dry_run(self):
        out = os.path.join(self.d, "s")
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--dry-run"], self.env(), 0)
        record, script = done.stdout.strip().split("\n")
        self.assertEqual(record, f"perf record -e cycles -F 999 -p {PID} -o {out}/perf-cpu-t.data -- sleep 60")
        self.assertEqual(script, f"perf script -i {out}/perf-cpu-t.data -F tid,period,event,ip | python3 -I "
                                 f"{HERE}/perf_cpu.py analyse --start {out}/cpu-t.start.threads --end "
                                 f"{out}/cpu-t.end.threads --maps {out}/cpu-t.maps --maps {out}/cpu-t.end.maps "
                                 f"--out-prefix {out}/cpu-t --top 40 --hz 999")
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--dry-run", "--pid", "77", "--seconds", "5", "--freq", "499",
                    "--top", "8"], self.env(), 0)
        self.assertTrue(done.stdout.startswith("perf record -e cycles -F 499 -p 77 -o "), done.stdout)
        self.assertIn(" -- sleep 5\n", done.stdout)
        self.assertIn(" --top 8 --hz 499", done.stdout)
        self.assertFalse(os.path.exists(out))
        for bad in (["--seconds", "0"], ["--freq", "x"], ["--top", "300"], ["--pid", "1x"], ["--bogus"], []):
            args = [BASH, PERF_CPU_SH] + (["--dir", out] if bad else []) + bad + ["--dry-run"]
            self.assertEqual(run(args, self.env()).returncode, 2, bad)
        help_text = run([BASH, PERF_CPU_SH, "--help"], self.env(), 0).stdout
        self.assertIn("--frametime CSV", help_text)
        self.assertNotIn("set -euo", help_text)

    def test_a_folder_inside_the_checkout_is_refused(self):
        checkout = os.path.join(self.d, "checkout")
        write(checkout, ".victory-root", "")
        done = run([BASH, PERF_CPU_SH, "--dir", os.path.join(checkout, "s"), "--seconds", "1"], self.env(), 1)
        self.assertIn("inside the checkout", done.stderr)
        self.assertEqual(os.listdir(checkout), [".victory-root"])
        self.assertFalse(os.path.exists(self.said))

    def test_perf_must_be_there_and_allowed(self):
        out = os.path.join(self.d, "s")
        write(self.start_tree, "sys/kernel/perf_event_paranoid", "2\n")
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--seconds", "1"], self.env(), 1)
        self.assertIn("sudo sysctl -w kernel.perf_event_paranoid=1", done.stderr)
        self.assertFalse(os.path.exists(self.said))
        # With CAP_PERFMON (bit 38) in this shell's effective set, it runs.
        write(self.start_tree, "self/status", "Name:\tbash\nCapEff:\t0000004000000000\n")
        run([BASH, PERF_CPU_SH, "--dir", out, "--seconds", "1"], self.env(), 0)
        # Without perf: said, and nothing run.
        bare = os.path.join(self.d, "bare")
        os.makedirs(bare)
        for tool in ("dirname", "realpath"):
            os.symlink(shutil.which(tool), os.path.join(bare, tool))
        env = self.env()
        env["PATH"] = bare
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--seconds", "1"], env, 1)
        self.assertIn("no perf", done.stderr)

    def test_a_run_writes_the_profile(self):
        out = os.path.join(self.d, "s")
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--seconds", "3", "--frametime", self.csv], self.env(), 0)
        with open(self.said) as f:
            said = f.read().split("\n")
        self.assertEqual(said[0], f"record -e cycles -F 999 -p {PID} -o {out}/perf-cpu-t.data -- sleep 3")
        self.assertEqual(said[1], f"script -i {out}/perf-cpu-t.data -F tid,period,event,ip")
        self.assertEqual(sorted(os.listdir(out)), ["cpu-t.end.maps", "cpu-t.end.threads", "cpu-t.functions.tsv",
                                                   "cpu-t.maps", "cpu-t.offsets.txt", "cpu-t.start.threads",
                                                   "cpu-t.txt", "perf-cpu-t.data"])
        with open(os.path.join(out, "cpu-t.maps")) as f:
            self.assertEqual(f.read(), self.process.start_maps)
        with open(os.path.join(out, "cpu-t.end.maps")) as f:
            self.assertEqual(f.read(), self.process.end_maps)
        with open(os.path.join(out, "cpu-t.offsets.txt")) as f:
            offsets = f.read()
        self.assertTrue(offsets.endswith(EXPECTED_OFFSETS), offsets)
        self.assertEqual(len(dccore.parse_offsets(offsets)), 4)
        with open(os.path.join(out, "cpu-t.txt")) as f:
            summary = f.read()
        self.assertIn(summary, done.stdout)
        self.assertIn("total      16.54 ms a frame", summary)
        self.assertIn("frames 100 to 200", summary)
        for local in (self.d, "Worker", "victory-image", "Some Folder", "thing.dll"):
            self.assertNotIn(local, summary)
            self.assertNotIn(local, done.stdout.replace(summary, ""))
        # The groups file is the knowledge base's by default, as threads.sh reads it.
        write(self.d, "kb/thread-groups.tsv", "Worker*\tstorage\n")
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--seconds", "3", "--frametime", self.csv], self.env(), 0)
        self.assertIn("storage ", done.stdout)
        self.assertNotIn("title-other ", done.stdout)

    def test_the_process_is_found_by_its_command_line(self):
        out = os.path.join(self.d, "s")
        make_proc(self.start_tree, 777, [], ["bash", "scripts/linux/play.sh"])
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--dry-run"], self.env(), 0)
        self.assertIn(f" -p {PID} ", done.stdout)
        make_proc(self.start_tree, 5000, [], ["/proton/files/bin/wine", "Z:\\v\\victory.exe", "run", "Z:\\x.exe"])
        done = run([BASH, PERF_CPU_SH, "--dir", out, "--dry-run"], self.env(), 1)
        self.assertIn("2 processes", done.stderr)


if __name__ == "__main__":
    unittest.main()
