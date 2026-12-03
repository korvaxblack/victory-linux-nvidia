# The parts of the static passes that need no Ghidra: BLAKE3, the exception-table walk, the masked fingerprint,
# the call graph, the pointer slice and the wait-loop facts. Pure Python that runs under CPython 3 (the tests,
# PyGhidra) and Jython 2.7 (Ghidra's older Python), so: no f-strings, no annotations, bytearray for bytes.
#
# Nothing here prints or returns code text: offsets, lengths, counts, hashes and yes/no only.

import binascii
import struct

MASK32 = 0xFFFFFFFF

# ---------------------------------------------------------------------------------------------------------------
# BLAKE3 (the hash of 32 bytes, unkeyed), after the reference implementation of its specification. Slow (pure
# Python), and only used where no faster one is at hand: the Rust side uses the blake3 crate, import.sh uses b3sum
# when it is installed.

_IV = (0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19)
_PERMUTATION = (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)
_BLOCK_LEN = 64
_CHUNK_LEN = 1024
_CHUNK_START = 1
_CHUNK_END = 2
_PARENT = 4
_ROOT = 8


def _schedule():
    """The message word order of each of the 7 rounds."""
    order = list(range(16))
    rounds = []
    for _ in range(7):
        rounds.append(tuple(order))
        order = [order[i] for i in _PERMUTATION]
    return tuple(rounds)


_SCHEDULE = _schedule()
_WORDS = struct.Struct("<16I")


def _compress(cv, m, counter, block_len, flags):
    """The compression function: 16 output words."""
    s = [cv[0], cv[1], cv[2], cv[3], cv[4], cv[5], cv[6], cv[7],
         _IV[0], _IV[1], _IV[2], _IV[3],
         counter & MASK32, (counter >> 32) & MASK32, block_len, flags]

    def g(a, b, c, d, x, y):
        sa = (s[a] + s[b] + x) & MASK32
        sd = s[d] ^ sa
        sd = ((sd >> 16) | (sd << 16)) & MASK32
        sc = (s[c] + sd) & MASK32
        sb = s[b] ^ sc
        sb = ((sb >> 12) | (sb << 20)) & MASK32
        sa = (sa + sb + y) & MASK32
        sd = sd ^ sa
        sd = ((sd >> 8) | (sd << 24)) & MASK32
        sc = (sc + sd) & MASK32
        sb = sb ^ sc
        sb = ((sb >> 7) | (sb << 25)) & MASK32
        s[a], s[b], s[c], s[d] = sa, sb, sc, sd

    for o in _SCHEDULE:
        g(0, 4, 8, 12, m[o[0]], m[o[1]])
        g(1, 5, 9, 13, m[o[2]], m[o[3]])
        g(2, 6, 10, 14, m[o[4]], m[o[5]])
        g(3, 7, 11, 15, m[o[6]], m[o[7]])
        g(0, 5, 10, 15, m[o[8]], m[o[9]])
        g(1, 6, 11, 12, m[o[10]], m[o[11]])
        g(2, 7, 8, 13, m[o[12]], m[o[13]])
        g(3, 4, 9, 14, m[o[14]], m[o[15]])
    for i in range(8):
        s[i] ^= s[i + 8]
        s[i + 8] ^= cv[i]
    return s


def _words(block):
    return _WORDS.unpack(bytes(block))


class _Output(object):
    def __init__(self, cv, block_words, counter, block_len, flags):
        self.cv, self.block_words, self.counter, self.block_len, self.flags = cv, block_words, counter, block_len, flags

    def chaining_value(self):
        return _compress(self.cv, self.block_words, self.counter, self.block_len, self.flags)[:8]

    def root_bytes(self, length):
        out = bytearray()
        counter = 0
        while len(out) < length:
            words = _compress(self.cv, self.block_words, counter, self.block_len, self.flags | _ROOT)
            out += bytearray(_WORDS.pack(*words))
            counter += 1
        return out[:length]


class _Chunk(object):
    def __init__(self, counter):
        self.cv = _IV
        self.counter = counter
        self.block = bytearray()
        self.blocks = 0

    def length(self):
        return _BLOCK_LEN * self.blocks + len(self.block)

    def _start(self):
        return _CHUNK_START if self.blocks == 0 else 0

    def update(self, data, at, end):
        while at < end:
            if len(self.block) == _BLOCK_LEN:
                self.cv = _compress(self.cv, _words(self.block), self.counter, _BLOCK_LEN, self._start())[:8]
                self.blocks += 1
                self.block = bytearray()
            take = min(_BLOCK_LEN - len(self.block), end - at)
            self.block += data[at:at + take]
            at += take

    def output(self):
        block = self.block + bytearray(_BLOCK_LEN - len(self.block))
        return _Output(self.cv, _words(block), self.counter, len(self.block), self._start() | _CHUNK_END)


def _parent(left, right):
    return _Output(_IV, tuple(left) + tuple(right), 0, _BLOCK_LEN, _PARENT)


class Blake3(object):
    """An incremental BLAKE3 hasher: update(bytes...), then digest(length)."""

    def __init__(self):
        self._chunk = _Chunk(0)
        self._stack = []

    def update(self, data):
        data = bytearray(data)
        at = 0
        while at < len(data):
            if self._chunk.length() == _CHUNK_LEN:
                cv = self._chunk.output().chaining_value()
                total = self._chunk.counter + 1
                while total & 1 == 0:
                    cv = _parent(self._stack.pop(), cv).chaining_value()
                    total >>= 1
                self._stack.append(cv)
                self._chunk = _Chunk(self._chunk.counter + 1)
            take = min(_CHUNK_LEN - self._chunk.length(), len(data) - at)
            self._chunk.update(data, at, at + take)
            at += take
        return self

    def digest(self, length=32):
        out = self._chunk.output()
        for cv in reversed(self._stack):
            out = _parent(cv, out.chaining_value())
        return out.root_bytes(length)


def hex16(digest):
    """The first 16 bytes of a digest as 32 lower-case hex characters, as every hash of the harness is written."""
    return binascii.hexlify(bytes(bytearray(digest)[:16])).decode("ascii")


def blake3_hex16(data):
    """BLAKE3 of the bytes, first 16 bytes, as 32 hex characters."""
    return hex16(Blake3().update(data).digest(32))


# ---------------------------------------------------------------------------------------------------------------
# The exception table (.pdata): one entry a function (or a part of one), 12 bytes: begin, end and unwind RVAs.

_E_LFANEW = 0x3C
_OPT_MAGIC_PE64 = 0x20B


def _u16(b, at):
    return b[at] | (b[at + 1] << 8)


def _u32(b, at):
    return b[at] | (b[at + 1] << 8) | (b[at + 2] << 16) | (b[at + 3] << 24)


def pe_layout(read):
    """From the headers, as read(rva, n) gives them (Ghidra maps them at the image base): the image size and the
    exception table's RVA and size. ValueError when they are not a PE32+ image's."""
    dos = read(0, 0x40)
    if dos[0:2] != bytearray(b"MZ"):
        raise ValueError("no MZ header")
    nt = _u32(dos, _E_LFANEW)
    head = read(nt, 4 + 20 + 240)
    if head[0:4] != bytearray(b"PE\0\0"):
        raise ValueError("no PE header")
    opt = 24
    if _u16(head, opt) != _OPT_MAGIC_PE64:
        raise ValueError("not PE32+")
    size_of_image = _u32(head, opt + 56)
    count = _u32(head, opt + 108)
    if count <= 3:
        return size_of_image, 0, 0
    exception = opt + 112 + 3 * 8
    return size_of_image, _u32(head, exception), _u32(head, exception + 4)


def pdata_entries(read):
    """Every exception-table entry as (begin, end) RVAs, in the table's order; all-zero entries (padding) left out.
    ValueError for an entry whose end is not after its begin."""
    _, rva, size = pe_layout(read)
    if rva == 0 or size == 0:
        return []
    table = read(rva, size - size % 12)
    entries = []
    for i in range(0, len(table), 12):
        begin, end, unwind = _u32(table, i), _u32(table, i + 4), _u32(table, i + 8)
        if begin == 0 and end == 0 and unwind == 0:
            continue
        if end <= begin:
            raise ValueError("exception table entry %d: end 0x%x is not after begin 0x%x" % (i // 12, end, begin))
        entries.append((begin, end))
    return entries


def file_reader(image):
    """read(rva, n) over a PE file's bytes, through its section table, as the loader maps them: only bytes a
    section holds in the file (the smaller of its virtual and raw sizes), the headers below the first section."""
    image = bytearray(image)
    nt = _u32(image, _E_LFANEW)
    sections_at = nt + 24 + _u16(image, nt + 20)
    count = _u16(image, nt + 6)
    sections = []
    for i in range(count):
        s = sections_at + 40 * i
        vsize, va, raw_size, raw_at = _u32(image, s + 8), _u32(image, s + 12), _u32(image, s + 16), _u32(image, s + 20)
        sections.append((va, min(vsize, raw_size), raw_at))
    first = min([va for va, _, _ in sections] or [len(image)])

    def read(rva, n):
        if rva + n <= first:
            return image[rva:rva + n]
        for va, size, raw_at in sections:
            if va <= rva and rva + n <= va + size:
                at = raw_at + rva - va
                if at + n <= len(image):
                    return image[at:at + n]
        raise ValueError("0x%x..0x%x is not held by one section in the file" % (rva, rva + n))

    return read


def raw_prints(image):
    """The unmasked fingerprints of a PE file, as victory-pe's fingerprint::fingerprints computes them:
    [(offset, length, hash)]. The tests check the two agree."""
    read = file_reader(image)
    return [(b, e - b, blake3_hex16(read(b, e - b))) for b, e in pdata_entries(read)]


# ---------------------------------------------------------------------------------------------------------------
# The masked fingerprint: the function's bytes with every address-dependent field cleared, then BLAKE3.

def operand_needs_mask(begin, end, image_base, image_size, refs, address, scalars):
    """Whether an operand's field depends on where things lie, so it is cleared before hashing (study §2.10):
    - a reference to anything outside the function [begin, end) (a call or jump target, a RIP-relative datum),
      `refs` as image offsets, None for one outside the image (an import);
    - an address operand outside the function (`address`, an offset, or None when it has none);
    - an immediate that, as an address, falls inside the image (`scalars`, unsigned values).
    References and branches inside the function are its own shape and are kept."""
    for target in refs:
        if target is None or not begin <= target < end:
            return True
    if address is not None and not begin <= address < end:
        return True
    for value in scalars:
        if image_base <= value < image_base + image_size:
            return True
    return False


def or_mask(mask, at, length, bits):
    """Adds an operand's bits to the function's mask: `bits` are the bytes of the instruction at `at` that make
    the operand (Ghidra's operand value mask); None when the decoder gave none: the whole instruction."""
    if bits is None:
        bits = [0xFF] * length
    for i in range(min(length, len(bits))):
        if at + i < len(mask):
            mask[at + i] |= bits[i] & 0xFF


def masked_digest(code, mask):
    """BLAKE3 of the code with the masked bits cleared, first 16 bytes as 32 hex."""
    code, mask = bytearray(code), bytearray(mask)
    if len(mask) != len(code):
        raise ValueError("the mask is not as long as the code")
    return blake3_hex16(bytearray(c & ~m & 0xFF for c, m in zip(code, mask)))


# ---------------------------------------------------------------------------------------------------------------
# Functions by offset, and the call graph between them.

def containing(entries, offset):
    """The (begin, end) entry holding the offset, or None. `entries` sorted by begin."""
    lo, hi = 0, len(entries)
    while lo < hi:
        mid = (lo + hi) // 2
        if entries[mid][0] <= offset:
            lo = mid + 1
        else:
            hi = mid
    if lo and entries[lo - 1][0] <= offset < entries[lo - 1][1]:
        return entries[lo - 1]
    return None


def call_graph(entries, sites):
    """From call and jump sites (from, to) as image offsets: the edges between entries, (caller begin, callee
    begin), each once, sorted. A site counts when it lies in an entry and its target is another entry's start
    (a call, or a jump that leaves the function for another's start: a tail call)."""
    entries = sorted(entries)
    starts = set(b for b, _ in entries)
    edges = set()
    for source, target in sites:
        caller = containing(entries, source)
        if caller is None or target not in starts or target == caller[0]:
            continue
        edges.add((caller[0], target))
    return sorted(edges)


def function_rows(entries, edges):
    """functions rows: (offset, length, callers, callees), callers and callees counted as distinct functions."""
    callers, callees = {}, {}
    for a, b in edges:
        callees[a] = callees.get(a, 0) + 1
        callers[b] = callers.get(b, 0) + 1
    return [(b, e - b, callers.get(b, 0), callees.get(b, 0)) for b, e in sorted(entries)]


def xref_rows(entries, offset, sites):
    """xrefs rows for one asked offset: (offset, its function, caller|callee|none, the other function), from the
    call and jump sites into and out of that function."""
    entries = sorted(entries)
    entry = containing(entries, offset)
    if entry is None:
        return [(offset, None, "none", None)]
    edges = call_graph(entries, sites)
    rows = [(offset, entry[0], "caller", a) for a, b in edges if b == entry[0]]
    rows += [(offset, entry[0], "callee", b) for a, b in edges if a == entry[0]]
    return rows or [(offset, entry[0], "none", None)]


# ---------------------------------------------------------------------------------------------------------------
# Loads and stores through a pointer, over the decompiler's SSA form given as (opcode, output, inputs) tuples of
# varnode ids.

_FOLLOW = frozenset(["COPY", "CAST", "INT_ADD", "INT_SUB", "PTRADD", "PTRSUB", "MULTIEQUAL", "INDIRECT", "INT_ZEXT",
                     "INT_SEXT"])


def pointer_counts(ops, seeds):
    """(loads, stores, passed): LOAD and STORE ops whose address derives from a seed varnode (through copies,
    casts, pointer arithmetic and joins), and calls that pass it on. A loaded value is a new value, not the
    pointer: it is not followed."""
    derived = set(seeds)
    grew = True
    while grew:
        grew = False
        for opcode, out, inputs in ops:
            if opcode in _FOLLOW and out is not None and out not in derived:
                considered = inputs if opcode not in ("INT_SUB",) else inputs[:1]
                if any(i in derived for i in considered):
                    derived.add(out)
                    grew = True
    loads = stores = passed = 0
    for opcode, _, inputs in ops:
        if opcode == "LOAD" and len(inputs) > 1 and inputs[1] in derived:
            loads += 1
        elif opcode == "STORE" and len(inputs) > 1 and inputs[1] in derived:
            stores += 1
        elif opcode in ("CALL", "CALLIND") and any(i in derived for i in inputs[1:]):
            passed += 1
    return loads, stores, passed


# ---------------------------------------------------------------------------------------------------------------
# Wait loops.

YIELDS = frozenset(["SwitchToThread", "NtYieldExecution", "ZwYieldExecution", "sched_yield"])
SLEEPS = frozenset(["Sleep", "SleepEx", "NtDelayExecution", "ZwDelayExecution"])
WAITS = frozenset(["WaitForSingleObject", "WaitForSingleObjectEx", "WaitForMultipleObjects",
                   "WaitForMultipleObjectsEx", "NtWaitForSingleObject", "NtWaitForMultipleObjects",
                   "WaitOnAddress", "RtlWaitOnAddress", "SleepConditionVariableSRW", "SleepConditionVariableCS",
                   "SignalObjectAndWait"])


def loop_bounds(jumps, at):
    """The innermost loop around the offset: of the backward jumps (source, length, target) with
    target <= at < source + length, the one spanning least, as (start, end); None when there is none."""
    best = None
    for source, length, target in jumps:
        end = source + length
        if target <= source and target <= at < end:
            if best is None or end - target < best[1] - best[0]:
                best = (target, end)
    return best


def wait_flags(instructions):
    """From a loop's instructions as (mnemonic, [called names]): (pauses, yields, sleeps, waits, other calls).
    Sleep counts as sleeping whatever its argument: Sleep(0) gives up the processor without waiting."""
    pauses = yields = sleeps = waits = False
    others = 0
    for mnemonic, names in instructions:
        if mnemonic.upper() == "PAUSE":
            pauses = True
        for name in names:
            if name in YIELDS:
                yields = True
            elif name in SLEEPS:
                sleeps = True
            elif name in WAITS:
                waits = True
            else:
                others += 1
    return pauses, yields, sleeps, waits, others


def wait_rows(offset, entry, bounds, flags, through, writers, entries):
    """The wait-loop and wait-writers rows of one asked offset. `entry` is its function's (begin, end) or None,
    `bounds` the loop's (start, end) or None, `flags` wait_flags' answer, `through` whether the loop reads memory
    through a register, `writers` {location: [writer offsets]} for the fixed locations the loop reads."""
    function = entry[0] if entry else None
    start, end = bounds if bounds else (None, None)
    pauses, yields, sleeps, waits, others = flags
    loop = []
    for location in sorted(writers) or [None]:
        count = len(set(writers[location])) if location is not None else 0
        loop.append((offset, function, start, end, location, through, pauses, yields, sleeps, waits, others, count))
    written = []
    for location in sorted(writers):
        for writer in sorted(set(writers[location])):
            holder = containing(sorted(entries), writer)
            written.append((location, writer, holder[0] if holder else None))
    return loop, written
