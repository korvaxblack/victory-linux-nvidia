"""Tests of perf_mem_join.py: python3 -m unittest (in scripts/linux/re). Synthetic record files and `perf script`
text, made here."""

import contextlib
import io
import os
import random
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_mem_join as pmj  # noqa: E402

BASE = 0x1_4000_0000
SIZE = 0x80_0000
START = 1_764_000_000_000_000  # Unix us


def header(base=BASE, size=SIZE, start=START, length=pmj.HEADER_LEN):
    h = pmj.HEADER.pack(pmj.MAGIC, 1, length, bytes(range(16)), base, size, 1, 3, start)
    return h + bytes(length - len(h))


def record(kind, body, version=1):
    return pmj.FRAME_OF.pack(kind, version, len(body)) + body


def frame(n, time_us):
    return record(pmj.T_FRAME, pmj.FRAME.pack(n, time_us, 100, 2, 1, 0))


def chunk(cid, key, at, size, n=0):
    return record(pmj.T_CHUNK, pmj.CHUNK.pack(cid, n, key, 1, 0, 0, at, size, 0, 1, 0x1234, 0, 0, 0, 0, 0, 4))


def chunk_end(cid, n=0):
    return record(pmj.T_CHUNK_END, pmj.CHUNK_END.pack(cid, n, 0))


def sample(t_us, addr, ip, op="LOAD", amd=False):
    """A line of `perf script -F tid,time,event,addr,data_src,ip`, Intel's or AMD's."""
    t = f"{t_us // 1_000_000}.{t_us % 1_000_000:06d}123:"
    if amd:
        event = "ibs_op//:"
    else:
        event = "cpu_core/mem-loads,ldlat=30/P:" if op == "LOAD" else "cpu_core/mem-stores/P:"
    src = f"{0x6a100142:16x} |OP {op}|LVL L1 hit|SNP None|TLB L1 or L2 hit|LCK No|BLK  N/A"
    return f"    4321/4322 {t:>24} {event:>32} {addr:16x} {src:<70} {ip:16x}\n"


class Files(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp()

    def write(self, name, data):
        path = os.path.join(self.dir, name)
        with open(path, "wb" if isinstance(data, bytes) else "w") as f:
            f.write(data)
        return path

    def run_file(self, *records, **kw):
        return pmj.read_run(self.write("run.vre", header(**kw) + b"".join(records)))


class RecordFile(Files):
    def test_chunks_live_from_the_frame_before_them_to_the_frame_after_their_end(self):
        run = self.run_file(
            chunk(1, 0xA, 0x1000, 0x100),
            frame(1, START + 1000),
            chunk(2, 0xB, 0x2000, 0x100),
            chunk_end(1),
            frame(2, START + 2000),
            frame(3, START + 3000),
        )
        got = {c.id: (c.key, c.at, c.end, c.born, c.ended) for c in run.chunks}
        self.assertEqual(got, {1: (0xA, 0x1000, 0x1100, START, START + 2000), 2: (0xB, 0x2000, 0x2100, START + 1000, pmj.NEVER)})
        self.assertEqual((run.base, run.size, run.start_us), (BASE, SIZE, START))

    def test_frame_times_since_the_start_are_made_unix_times(self):
        run = self.run_file(frame(1, 5000), chunk(1, 0xA, 0x1000, 0x100))
        self.assertEqual(run.chunks[0].born, START + 5000)

    def test_unknown_types_are_passed_over_and_a_cut_off_end_read_to_its_last_whole_record(self):
        data = header() + record(99, b"\x01" * 37) + chunk(1, 0xA, 0x1000, 0x100) + record(pmj.T_CHUNK, b"\x00" * 10)
        data += chunk(2, 0xB, 0x3000, 0x100)[:-5]
        run = pmj.read_run(self.write("cut.vre", data))
        self.assertEqual([c.id for c in run.chunks], [1])
        self.assertEqual(run.counts, {"records": 3, "unknown": 1, "short": 1, "cut_off": 1})

    def test_a_longer_header_and_longer_bodies_are_read(self):
        long_chunk = record(pmj.T_CHUNK, chunk(1, 0xA, 0x1000, 0x100)[4:] + b"later")
        run = self.run_file(long_chunk, length=96)
        self.assertEqual(len(run.header), 96)
        self.assertEqual([(c.id, c.key) for c in run.chunks], [(1, 0xA)])

    def test_another_file_is_refused(self):
        with self.assertRaises(ValueError):
            pmj.read_run(self.write("other.vre", b"RIFF" + bytes(80)))


class Lines(unittest.TestCase):
    def test_intel_and_amd_samples(self):
        self.assertEqual(pmj.parse_line(sample(START + 7, 0x7F00_1234, BASE + 0x40, "LOAD")), (START + 7, "cpu_core/mem-loads,ldlat=30/P", 0x7F00_1234, BASE + 0x40, "load"))
        self.assertEqual(pmj.parse_line(sample(START, 0x10, BASE, "STORE", amd=True))[2:], (0x10, BASE, "store"))
        # Without data_src: by the event's name.
        self.assertEqual(pmj.parse_line(" 1/1 12.5: cpu/mem-stores/P: 7f00 140001000\n"), (12_500_000, "cpu/mem-stores/P", 0x7F00, 0x1_4000_1000, "store"))
        self.assertEqual(pmj.parse_line("12.000001: cycles: 7f00 140001000")[4], None)

    def test_lines_that_are_no_sample(self):
        for line in ["", "garbage", "12.5:", "12.5: cpu/mem-loads/P:", "12.5: cpu/mem-loads/P: 7f00", "12.5 cpu/mem-loads/P: 7f00 1400", "12.5: : 7f00 1400"]:
            self.assertIsNone(pmj.parse_line(line), line)


def reference(chunks, addr, t):
    """The chunk that held `addr` at `t`, the slow way: every chunk looked at."""
    live = [c for c in chunks if c.at <= addr < c.end and (t is None or c.born <= t < c.ended)]
    if not live:
        return None
    least = min(c.end - c.at for c in live)
    keys = {c.key for c in live if c.end - c.at == least}
    return keys.pop() if len(keys) == 1 else None


class Attribution(unittest.TestCase):
    @staticmethod
    def agrees(make_index, seed):
        """Whether an index answers as `reference` for random chunks (nested, reused, alike) and addresses."""
        r = random.Random(seed)
        chunks = []
        for cid in range(1, 200):
            at = r.choice([0x10000, 0x20000, 0x20800, 0x40000]) + r.randrange(0, 0x3000, 0x100)
            born = r.randrange(0, 10_000)
            ended = born + r.randrange(1, 5000) if r.random() < 0.7 else pmj.NEVER
            chunks.append(pmj.Chunk(cid, r.randrange(1, 12), at, at + r.choice([0x100, 0x1000, 0x8000]), born, ended))
        index = make_index(chunks)
        for _ in range(3000):
            addr = r.randrange(0x10000, 0x50000)
            t = r.choice([None, r.randrange(0, 16_000)])
            if index.lookup(addr, t)[0] != reference(chunks, addr, t):
                return False
        return True

    def test_the_index_answers_as_the_reference(self):
        for seed in range(5):
            self.assertTrue(self.agrees(pmj.Index, seed), seed)

    def test_an_index_that_ignores_time_fails(self):
        # The deliberately broken variant: the test above must catch it.
        self.assertFalse(all(self.agrees(lambda chunks: pmj.Index(chunks, timed=False), seed) for seed in range(5)))


class Join(Files):
    def setUp(self):
        super().setUp()
        # Heap 0xA with a resource 0xB in it; then 0xC, ended, and 0xD at its address.
        self.run = self.run_file(
            chunk(1, 0xA, 0x10_0000, 0x10_0000),
            chunk(2, 0xB, 0x10_8000, 0x1000),
            chunk(3, 0xC, 0x30_0000, 0x2000),
            frame(1, START + 1_000_000),
            chunk_end(3),
            frame(2, START + 2_000_000),
            chunk(4, 0xD, 0x30_0000, 0x2000),
            frame(3, START + 3_000_000),
        )

    def test_samples_are_joined_to_sites_and_keys(self):
        t = START + 500_000
        lines = [
            sample(t, 0x10_0010, BASE + 0x100),
            sample(t, 0x10_0020, BASE + 0x100),
            sample(t, 0x10_0030, BASE + 0x100, "STORE"),
            sample(t, 0x10_8010, BASE + 0x100),  # in the resource: its key
            sample(t, 0x10_8010, BASE + 0x200, "STORE", amd=True),
            sample(t, 0x30_0000, BASE + 0x200),
        ]
        rows, counts = pmj.join(self.run, lines)
        self.assertEqual(rows, {(0x100, 0xA): [2, 1], (0x100, 0xB): [1, 0], (0x200, 0xB): [0, 1], (0x200, 0xC): [1, 0]})
        self.assertEqual((counts["samples"], counts["loads"], counts["stores"], counts["untimed"]), (6, 4, 2, 0))

    def test_a_reused_address_goes_to_the_chunk_of_the_time(self):
        lines = [sample(START + 1_500_000, 0x30_0100, BASE + 8), sample(START + 2_500_000, 0x30_0100, BASE + 8)]
        rows, _ = pmj.join(self.run, lines)
        self.assertEqual(rows, {(8, 0xC): [1, 0], (8, 0xD): [1, 0]})
        # Over the whole run, the address is either's: ambiguous, left out.
        rows, counts = pmj.join(self.run, lines, untimed=True)
        self.assertEqual((rows, counts["ambiguous"], counts["untimed"]), ({}, 2, 2))
        # perf's own clock with the offset to Unix time.
        offset = START
        lines = [sample(1_500_000, 0x30_0100, BASE + 8), sample(2_500_000, 0x30_0100, BASE + 8)]
        self.assertEqual(pmj.join(self.run, lines, offset_us=offset)[0], {(8, 0xC): [1, 0], (8, 0xD): [1, 0]})
        # Without it, perf's times are no Unix times: matched over the whole run.
        self.assertEqual(pmj.join(self.run, lines)[1]["untimed"], 2)

    def test_what_is_left_out_is_counted_and_malformed_lines_are_not_fatal(self):
        t = START + 500_000
        lines = [
            "# perf script header\n",
            "\n",
            "garbage line\n",
            sample(t, 0x10_0010, BASE + 0x100)[:40] + "\n",  # cut short
            sample(t, 0x10_0010, BASE - 4),  # our code, not the title's
            sample(t, 0x10_0010, BASE + SIZE),
            sample(t, 0x90_0000, BASE + 0x10),  # in no chunk
            sample(START - 10, 0x10_0010, BASE + 0x10),  # before the heap was there
            "12.000001: cycles: 7f00 140001000\n",
            sample(t, 0x10_0010, BASE + 0x10),
        ]
        rows, counts = pmj.join(self.run, lines)
        self.assertEqual(rows, {(0x10, 0xA): [1, 0]})
        want = {"lines": 10, "samples": 6, "loads": 1, "stores": 0, "malformed": 2, "unclassified": 1, "outside_image": 2, "no_chunk": 2, "ambiguous": 0, "untimed": 0}
        self.assertEqual(counts, want)

    def test_the_side_file(self):
        rows = {(0x200, 0xB): [3, 1], (0x100, 0xB): [1, 0], (0x10, 0xA): [2**33, 2]}
        path = self.write("out.vre", pmj.side_file_bytes(self.run, rows))
        head, got = pmj.read_side_file(path)
        self.assertEqual(head, self.run.header)
        self.assertEqual(got, [(0x10, 0xA, pmj.U32, 2), (0x100, 0xB, 1, 0), (0x200, 0xB, 3, 1)])
        with open(path, "rb") as f:
            data = f.read()
        self.assertEqual(len(data), pmj.HEADER_LEN + 3 * (4 + 20))
        self.assertEqual(data[pmj.HEADER_LEN : pmj.HEADER_LEN + 4], bytes([12, 1, 20, 0]))


class Main(Files):
    def test_a_run_writes_the_side_file_beside_the_record_file(self):
        run = self.write("re-1.vre", header() + chunk(1, 0xA, 0x10_0000, 0x1000) + frame(1, START + 1))
        perf = self.write("perf.txt", sample(START + 5, 0x10_0010, BASE + 0x44) + "junk\n")
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(pmj.main([run, perf]), 0)
        self.assertEqual(pmj.read_side_file(os.path.join(self.dir, "re-1.samples.vre"))[1], [(0x44, 0xA, 1, 0)])
        self.assertIn("1 malformed lines", out.getvalue())

    def test_the_offset_file_of_perf_mem_sh_reads_as_its_offset(self):
        # perf's own clock (monotonic) with the offset perf_mem.sh wrote: as --offset-us with its value.
        run = self.write("re-1.vre", header() + chunk(1, 0xA, 0x10_0000, 0x1000) + frame(1, START + 1))
        perf = self.write("perf.txt", sample(5, 0x10_0010, BASE + 0x44))
        offset = self.write("perf-mem-t.data.offset", f"# Unix time minus perf's clock\nbefore {START - 2}\n"
                                                      f"after {START + 2}\noffset_us {START}\n")
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(pmj.main([run, perf, "--offset-file", offset, "-o", os.path.join(self.dir, "a.vre")]), 0)
            self.assertEqual(pmj.main([run, perf, "--offset-us", str(START), "-o", os.path.join(self.dir, "b.vre")]), 0)
        with open(os.path.join(self.dir, "a.vre"), "rb") as a, open(os.path.join(self.dir, "b.vre"), "rb") as b:
            self.assertEqual(a.read(), b.read())
        self.assertEqual(pmj.read_side_file(os.path.join(self.dir, "a.vre"))[1], [(0x44, 0xA, 1, 0)])
        bad = self.write("bad.offset", "before 1\n")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(pmj.main([run, perf, "--offset-file", bad]), 1)
        self.assertIn("no offset_us line", err.getvalue())

    def test_a_side_file_in_the_checkout_is_refused(self):
        self.write(".victory-root", "")
        os.mkdir(os.path.join(self.dir, "runs"))
        run = self.write(os.path.join("runs", "re-1.vre"), header())
        perf = self.write("perf.txt", "")
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            self.assertEqual(pmj.main([run, perf]), 2)
        self.assertFalse(os.path.exists(os.path.join(self.dir, "runs", "re-1.samples.vre")))
        self.assertIn("refused", err.getvalue())

    def test_a_bad_record_file_is_an_error(self):
        run = self.write("bad.vre", b"nothing")
        perf = self.write("perf.txt", "")
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(pmj.main([run, perf]), 1)



def fixture(section):
    """A section of the shared golden fixture (fixtures/side_files.txt): bytes written as hex text."""
    path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "fixtures", "side_files.txt")
    data, inside = bytearray(), False
    with open(path, encoding="ascii") as f:
        for line in f:
            line = line.strip()
            if not line or line.startswith("#"):
                continue
            if line.startswith("["):
                inside = line == f"[{section}]"
            elif inside:
                data += bytes(int(b, 16) for b in line.split())
    assert data, f"no section [{section}] in {path}"
    return bytes(data)


def hex_lines(data):
    return [" ".join(f"{b:02x}" for b in data[i : i + 16]) for i in range(0, len(data), 16)]


class GoldenFixture(Files):
    """One format on both sides: the record file the Rust crate writes is read here, and the side file written
    here is the one the Rust reader's test reads (crates/victory-re/src/format.rs)."""

    KEY = 0x1122_3344_5566_7788

    def test_the_record_file_the_rust_writer_writes_is_read(self):
        run = pmj.read_run(self.write("run.vre", fixture("run")))
        self.assertEqual(len(run.header), 64)
        self.assertEqual((run.base, run.size, run.start_us), (0x1_4000_0000, 0x80_0000, 1_764_000_000_000_000))
        self.assertEqual(run.counts, {"records": 4, "unknown": 0, "short": 0, "cut_off": 0})
        # The chunk (its body ends with the protection field) lives from the start to the frame after its end.
        self.assertEqual(
            [(c.id, c.key, c.at, c.end, c.born, c.ended) for c in run.chunks],
            [(1, self.KEY, 0x2_0000_1000, 0x2_0000_5000, 1_764_000_000_000_000.0, 1_764_000_000_032_000.0)],
        )
        self.assertEqual(pmj.CHUNK.size, 0x4F)  # the body length the Rust writer gives a chunk

    def test_the_side_file_written_is_the_fixture(self):
        run = pmj.read_run(self.write("run.vre", fixture("run")))
        rows = {(0x1234, self.KEY): [3, 1], (0x40, 0xA): [0, 7]}
        written = pmj.side_file_bytes(run, rows)
        self.assertEqual(hex_lines(written), hex_lines(fixture("samples")))
        # And read back by this script's own reader.
        path = self.write("run.samples.vre", written)
        self.assertEqual(pmj.read_side_file(path)[1], [(0x40, 0xA, 0, 7), (0x1234, self.KEY, 3, 1)])


if __name__ == "__main__":
    unittest.main()
