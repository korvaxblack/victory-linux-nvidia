# The fact files of the static passes, and the parser that refuses anything that is not a fact.
#
# A pass may write offsets, lengths, counts, hashes, yes/no and a few fixed words: never instruction text,
# decompiled text, a name or a string of the title. Every file is made of sections:
#
#     #facts <schema> 1
#     <the schema's column names, tab-separated>
#     <rows: one field a column, tab-separated>
#
# The parser checks every field against its column's type and refuses a field longer than MAX_FIELD characters,
# anything outside printable ASCII, any other comment line, and any schema, header or column count it does not
# know. Its errors name the line, the column and the rule, never the field's content (the content may be just
# what must not be shown). The writer formats rows through the same check and refuses a path inside the checkout.
#
#     python3 facts.py check FILE...      every file a fact file, or the first problem in each
#     python3 facts.py build-id FILE      the first 16 bytes of the file's BLAKE3, as 32 hex characters
#
# Runs under CPython 3 and Jython 2.7 (Ghidra's Pythons): no f-strings, no annotations.

import os
import re
import sys

MAX_FIELD = 32
MAX_LINE = 400
FORMAT = "1"

# x86-64 general registers that can hold a pointer, and argument slots: the "pointer" of pointer_use.py.
REGISTERS = ("rax", "rbx", "rcx", "rdx", "rsi", "rdi", "rbp", "rsp", "r8", "r9", "r10", "r11", "r12", "r13", "r14",
             "r15")

_TYPES = {
    "offset": re.compile(r"0x[0-9a-f]{1,8}\Z"),
    "count": re.compile(r"(0|[1-9][0-9]{0,11})\Z"),
    "yesno": re.compile(r"(yes|no)\Z"),
    "hash": re.compile(r"[0-9a-f]{32}\Z"),
    "relation": re.compile(r"(caller|callee|none)\Z"),
    "pointer": re.compile(r"(arg([1-9]|1[0-6])|" + "|".join(REGISTERS) + r")\Z"),
}

# Each schema: its columns as (name, type); a type ending in '?' also takes '-' (none).
SCHEMAS = {
    # victory re fingerprint (victory-pe): the unmasked hash of each .pdata function's bytes; one build only.
    "fingerprints-raw": (("offset", "offset"), ("length", "count"), ("hash", "hash")),
    # fingerprint.py: the masked hash, the same across builds for an unchanged function.
    "fingerprints": (("offset", "offset"), ("length", "count"), ("hash", "hash")),
    # functions.py: callers and callees counted as distinct functions; and the edges.
    "functions": (("offset", "offset"), ("length", "count"), ("callers", "count"), ("callees", "count")),
    "calls": (("caller", "offset"), ("callee", "offset")),
    # xrefs.py: per asked offset, the function holding it and that function's callers and callees.
    "xrefs": (("offset", "offset"), ("function", "offset?"), ("relation", "relation"), ("peer", "offset?")),
    # pointer_use.py
    "pointer-use": (("function", "offset"), ("pointer", "pointer"), ("loads", "count"), ("stores", "count"),
                    ("passed", "count"), ("any_load", "yesno")),
    # wait_loop.py: one row a location the loop reads (or one with none), and that location's writers.
    "wait-loop": (("offset", "offset"), ("function", "offset?"), ("loop_start", "offset?"), ("loop_end", "offset?"),
                  ("location", "offset?"), ("pointer_relative", "yesno"), ("pauses", "yesno"), ("yields", "yesno"),
                  ("sleeps", "yesno"), ("waits", "yesno"), ("other_calls", "count"), ("writers", "count")),
    "wait-writers": (("location", "offset"), ("writer", "offset"), ("function", "offset?")),
    # diff_builds.py: identities of build a missing from build b, with b's candidates.
    "missing": (("offset", "offset"), ("length", "count"), ("hash", "hash"), ("candidate", "offset?"),
                ("shared", "count"), ("callers", "count"), ("callees", "count")),
}

_PRINTABLE = re.compile(r"[\x20-\x7e\t]*\Z")

try:
    _TEXT = (str, unicode)  # noqa: F821 (Python 2: Ghidra's Jython hands back unicode)
except NameError:
    _TEXT = (str,)


class FactError(ValueError):
    """A line that is not a fact. The message names where and why, never what was there."""

    def __init__(self, line, why, column=None):
        where = "line %d" % line + ("" if column is None else ", column %s" % column)
        ValueError.__init__(self, "%s: %s" % (where, why))
        self.line, self.column, self.why = line, column, why


def check_field(text, kind):
    """Whether one field is a fact of its type: no longer than MAX_FIELD, and of the type's form."""
    if len(text) > MAX_FIELD:
        return False
    if kind.endswith("?"):
        if text == "-":
            return True
        kind = kind[:-1]
    return _TYPES[kind].match(text) is not None


def parse(text):
    """A fact file's sections: [(schema, [row tuples of strings])]. FactError on anything else."""
    if not isinstance(text, _TEXT):
        text = text.decode("ascii", "replace")
    if text and not text.endswith("\n"):
        raise FactError(text.count("\n") + 1, "the last line has no line end (cut off?)")
    sections = []
    columns = None
    expect_header = False
    for number, line in enumerate(text.split("\n")[:-1], 1):
        if len(line) > MAX_LINE:
            raise FactError(number, "longer than %d characters" % MAX_LINE)
        if not _PRINTABLE.match(line):
            raise FactError(number, "a character that is not printable ASCII")
        if line.startswith("#"):
            parts = line.split(" ")
            if len(parts) != 3 or parts[0] != "#facts" or parts[1] not in SCHEMAS or parts[2] != FORMAT:
                raise FactError(number, "not a section line of a known schema (#facts <schema> %s)" % FORMAT)
            if expect_header:
                raise FactError(number, "a section without its column names")
            columns = SCHEMAS[parts[1]]
            sections.append((parts[1], []))
            expect_header = True
            continue
        if columns is None:
            raise FactError(number, "a line before the first section line")
        fields = line.split("\t")
        if expect_header:
            if fields != [name for name, _ in columns]:
                raise FactError(number, "not the column names of schema %s" % sections[-1][0])
            expect_header = False
            continue
        if len(fields) != len(columns):
            raise FactError(number, "%d fields, schema %s has %d" % (len(fields), sections[-1][0], len(columns)))
        for field, (name, kind) in zip(fields, columns):
            if len(field) > MAX_FIELD:
                raise FactError(number, "longer than %d characters" % MAX_FIELD, name)
            if not check_field(field, kind):
                raise FactError(number, "not a fact of type %s" % kind, name)
        sections[-1][1].append(tuple(fields))
    if not sections:
        raise FactError(1, "no section")
    if expect_header:
        raise FactError(len(text.split("\n")) - 1, "a section without its column names")
    return sections


def format_field(value, kind):
    """A value as its column's type writes it: offsets as 0x hex, counts in decimal, booleans yes/no, None '-'."""
    base = kind.rstrip("?")
    if value is None:
        return "-"
    if base == "offset":
        return "0x%x" % value
    if base == "count":
        return "%d" % value
    if base == "yesno":
        return "yes" if value else "no"
    return str(value)


def render(sections):
    """The text of a fact file from [(schema, rows of values)], checked by parse() before it is returned."""
    lines = []
    for schema, rows in sections:
        columns = SCHEMAS[schema]
        lines.append("#facts %s %s" % (schema, FORMAT))
        lines.append("\t".join(name for name, _ in columns))
        for row in rows:
            if len(row) != len(columns):
                raise ValueError("a %s row has %d values, not %d" % (schema, len(row), len(columns)))
            lines.append("\t".join(format_field(v, kind) for v, (_, kind) in zip(row, columns)))
    text = "\n".join(lines) + "\n"
    parse(text)
    return text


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


def write(path, sections):
    """Writes a fact file, whole or not at all; refuses a path inside the checkout."""
    if inside_checkout(os.path.dirname(os.path.abspath(path))):
        raise ValueError("refused: the path is inside the checkout (a .victory-root above it)")
    data = render(sections).encode("ascii")
    tmp = path + ".tmp"
    f = open(tmp, "wb")
    try:
        f.write(data)
    finally:
        f.close()
    os.rename(tmp, path)


def read(path):
    """A fact file's sections, parsed (FactError when it is not one)."""
    f = open(path, "rb")
    try:
        return parse(f.read().decode("ascii", "replace"))
    finally:
        f.close()


def section(sections, schema):
    """The rows of the first section of that schema, or []."""
    for name, rows in sections:
        if name == schema:
            return rows
    return []


def build_id(path):
    """The first 16 bytes of the file's BLAKE3 as 32 hex: the blake3 module when installed, else the pure one."""
    try:
        import blake3  # optional; not a dependency of the tree
        hasher = blake3.blake3()
        finish = lambda: hasher.hexdigest()[:32]  # noqa: E731
    except ImportError:
        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import fpcore
        hasher = fpcore.Blake3()
        finish = lambda: fpcore.hex16(hasher.digest())  # noqa: E731
    f = open(path, "rb")
    try:
        while True:
            block = f.read(1 << 20)
            if not block:
                break
            hasher.update(block)
    finally:
        f.close()
    return finish()


def main(argv):
    if len(argv) >= 2 and argv[0] == "check":
        bad = 0
        for path in argv[1:]:
            try:
                rows = sum(len(r) for _, r in read(path))
                print("ok       %s (%d rows)" % (path, rows))
            except (FactError, IOError, OSError) as e:
                print("refused  %s: %s" % (path, e))
                bad += 1
        return 1 if bad else 0
    if len(argv) == 2 and argv[0] == "build-id":
        print(build_id(argv[1]))
        return 0
    sys.stderr.write("usage: facts.py check FILE... | build-id FILE\n")
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
