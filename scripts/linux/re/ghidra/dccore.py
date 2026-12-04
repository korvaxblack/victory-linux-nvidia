# The decompile pass's pure part: the offsets file, which functions to decompile (each once, with a bounded number
# of callers), the files written, and where they may be written. No Ghidra here: decompile.py hands in three
# functions (which function holds an offset, who calls a function, a function's decompiled text) and this module
# does the rest, so the tests run it without Ghidra.
#
# This is the one pass that writes code text. The owner decided (docs/reverse-engineering.md, "Static facts with
# Ghidra") that the functions the harness names may be decompiled for understanding: on the owner's machine, in
# the knowledge base, never in the repository. So the writer here refuses any folder that is not inside a
# knowledge base (a folder holding .victory-kb) or is inside the checkout (a folder holding .victory-root).
#
#     python3 dccore.py check FILE       the offsets file read: how many offsets, or the line that is not one
#     python3 dccore.py summary DIR      what a run wrote, from its index.tsv: counts only, no code text
#
# The offsets file: one image offset a line, +0x1a2b30 or 0x1a2b30; the word ret after it marks a return address
# (the function is the one holding the byte before it); # starts a comment. `victory re sites` writes one.
#
# Runs under CPython 3 and Jython 2.7 (Ghidra's Pythons): no f-strings, no annotations.

import os
import re
import sys

MAX_OFFSETS = 4096          # offsets a file may ask for
MAX_CALLER_DEPTH = 3        # --callers at most
MAX_CALLERS_EACH = 8        # callers taken of one function, lowest entry first
MAX_FUNCTIONS = 256         # functions one run decompiles, callers included
INDEX = "index.tsv"
INDEX_COLUMNS = ("offset", "function", "size", "lines", "status")
STATUSES = ("ok", "timeout", "failed", "no-function")

_OFFSET = re.compile(r"\+?0x([0-9a-fA-F]{1,8})\Z")
_C_FILE = re.compile(r"0x[0-9a-f]{1,8}\.c\Z")
_INDEX_ROW = re.compile(r"(0x[0-9a-f]{1,8}( ret)?|-)\t(0x[0-9a-f]{1,8}|-)\t([0-9]{1,10}|-)\t([0-9]{1,10}|-)\t(%s)\Z"
                        % "|".join(STATUSES))

try:
    _UNICODE = unicode  # noqa: F821 (Python 2: Ghidra's Jython)
except NameError:
    _UNICODE = str


class OffsetsError(ValueError):
    """A line of an offsets file that is not an offset. The message names the line and why, not its content."""

    def __init__(self, line, why):
        ValueError.__init__(self, "line %d: %s" % (line, why))
        self.line, self.why = line, why


def parse_offsets(text):
    """An offsets file's offsets: [(offset, is a return address)], each once, sorted."""
    asked = set()
    for number, line in enumerate(text.split("\n"), 1):
        words = line.split("#", 1)[0].split()
        if not words:
            continue
        match = _OFFSET.match(words[0])
        if match is None:
            raise OffsetsError(number, "not an image offset (+0x... or 0x..., at most 8 hex digits)")
        if len(words) > 2 or (len(words) == 2 and words[1] != "ret"):
            raise OffsetsError(number, "after the offset only the word ret, or a comment after #")
        asked.add((int(match.group(1), 16), len(words) == 2))
        if len(asked) > MAX_OFFSETS:
            raise OffsetsError(number, "more than %d offsets" % MAX_OFFSETS)
    if not asked:
        raise OffsetsError(1, "no offset in the file")
    return sorted(asked)


def asked_text(offset, returns):
    return "0x%x%s" % (offset, " ret" if returns else "")


def target(offset, returns):
    """The byte whose function an asked offset means: a return address means the call before it."""
    return offset - 1 if returns and offset > 0 else offset


# -- which functions ----------------------------------------------------------------------------------------------

def plan(asked, locate, callers_of, depth):
    """What to decompile. `locate(offset)` gives (entry, size) of the function holding an offset, or None;
    `callers_of(entry)` gives [(entry, size)] of the functions calling one. Returns (functions, rows, left_out):
    functions is {entry: {"size", "asked": [(offset, returns)], "calls": [entries it was taken as a caller of],
    "level": 0 for a function asked for, n for a caller n calls up}}; rows is [(offset, returns, entry or None)]
    in the order asked; left_out counts callers not taken because of MAX_CALLERS_EACH or MAX_FUNCTIONS."""
    if not 0 <= depth <= MAX_CALLER_DEPTH:
        raise ValueError("callers: 0 to %d levels" % MAX_CALLER_DEPTH)
    functions, rows, left_out = {}, [], 0
    for offset, returns in asked:
        found = locate(target(offset, returns))
        if found is None:
            rows.append((offset, returns, None))
            continue
        entry, size = found
        if entry not in functions and len(functions) >= MAX_FUNCTIONS:
            raise ValueError("the offsets lie in more than %d functions: ask for fewer" % MAX_FUNCTIONS)
        function = functions.setdefault(entry, {"size": size, "asked": [], "calls": [], "level": 0})
        function["asked"].append((offset, returns))
        rows.append((offset, returns, entry))
    frontier = sorted(functions)
    for level in range(1, depth + 1):
        following = []
        for entry in frontier:
            callers = sorted(set(callers_of(entry)))
            left_out += max(0, len(callers) - MAX_CALLERS_EACH)
            for caller, size in callers[:MAX_CALLERS_EACH]:
                if caller not in functions:
                    if len(functions) >= MAX_FUNCTIONS:
                        left_out += 1
                        continue
                    functions[caller] = {"size": size, "asked": [], "calls": [], "level": level}
                    following.append(caller)
                if entry not in functions[caller]["calls"] and caller != entry:
                    functions[caller]["calls"].append(entry)
        frontier = following
    return functions, rows, left_out


# -- the text of one function ---------------------------------------------------------------------------------------

def text_of(value):
    """Ghidra's string (a Java one under Jython, a JPype one under PyGhidra) as this Python's text."""
    return value if isinstance(value, _UNICODE) else _UNICODE(value)


def marked_lines(count, asked, marks):
    """Where the asked offsets lie in the decompiled text. `marks` is [(lowest offset, highest offset, line)] of
    the decompiler's tokens (lines counted from 1), `count` the number of lines. Returns
    {(offset, returns): (exact, [lines])}: the lines of the tokens whose range holds the offset's byte, else
    (exact False) those of the tokens that start nearest below it; no entry when no token is at or below it."""
    marks = [(low, high, line) for low, high, line in marks if 1 <= line <= count and low <= high]
    out = {}
    for offset, returns in asked:
        byte = target(offset, returns)
        lines = sorted(set(line for low, high, line in marks if low <= byte <= high))
        exact = bool(lines)
        if not lines:
            below = [low for low, _, _ in marks if low <= byte]
            if below:
                nearest = max(below)
                lines = sorted(set(line for low, _, line in marks if low == nearest))
        if lines:
            out[(offset, returns)] = (exact, lines)
    return out


def function_file(entry, function, status, text, marks, timeout):
    """The text of <entry>.c: our header comment, then the decompiled text with the asked offsets marked at the
    ends of their lines. The header holds offsets, sizes and our words only: nothing that names the title."""
    asked = function["asked"]
    body = [] if text is None else text_of(text).replace("\r\n", "\n").split("\n")
    while body and not body[-1].strip():
        body.pop()
    where = marked_lines(len(body), asked, marks or [])

    def header(first):
        lines = ["/*",
                 " * function  +0x%x" % entry,
                 " * size      %d bytes" % function["size"]]
        for offset, returns in asked:
            found = where.get((offset, returns))
            if found is None:
                place = "no line known"
            else:
                place = "%s %s" % ("line" if found[0] else "near line",
                                   ", ".join("%d" % (first + line) for line in found[1]))
            lines.append(" * asked     +0x%x%s: %s" % (
                offset, " (a return address: the call before it)" if returns else "", place))
        if function["level"]:
            lines.append(" * caller    %d up, of %s" % (
                function["level"], " ".join("+0x%x" % callee for callee in sorted(function["calls"]))))
        if status == "ok":
            lines.append(" * status    ok")
        elif status == "timeout":
            lines.append(" * status    the decompiler did not finish in %d seconds" % timeout)
        else:
            lines.append(" * status    the decompiler failed")
        lines += [" *",
                  " * Decompiled by Ghidra on the owner's machine, for understanding only. Local: this file stays in",
                  " * the knowledge base and never goes into the repository (docs/reverse-engineering.md).",
                  " * A mark <== +0x... at a line's end is an offset asked for, placed by the decompiler's own",
                  " * address of that line.",
                  " */",
                  ""]
        return lines

    first = len(header(0))
    for (offset, returns), (exact, lines) in sorted(where.items()):
        for line in lines:
            body[line - 1] += "  /* <== %s+0x%x */" % ("" if exact else "near ", offset)
    return u"\n".join([text_of(line) for line in header(first)] + body) + u"\n", len(body)


# -- where it may be written ----------------------------------------------------------------------------------------

def _above(path, marker):
    path = os.path.realpath(path)
    while True:
        if os.path.exists(os.path.join(path, marker)):
            return True
        parent = os.path.dirname(path)
        if parent == path:
            return False
        path = parent


def check_out_dir(path):
    """Refuses a folder that is inside the checkout, or not inside a knowledge base."""
    if _above(path, ".victory-root"):
        raise ValueError("refused: the folder is inside the checkout (a .victory-root above it)")
    if not _above(path, ".victory-kb"):
        raise ValueError("refused: the folder is not inside a knowledge base (no .victory-kb above it)")


def _write(path, data):
    tmp = path + ".tmp"
    f = open(tmp, "wb")
    try:
        f.write(data)
    finally:
        f.close()
    os.rename(tmp, path)


def index_text(rows, functions, results, left_out):
    """index.tsv: a row an offset asked (its function, the function's size, the lines written, the status), then
    a row a caller taken (offset -)."""
    lines = ["# The decompile pass's last run: a row an offset asked for; rows with offset - are callers (--callers)."]
    if left_out:
        lines.append("# %d callers were left out (at most %d of one function, %d functions a run)."
                     % (left_out, MAX_CALLERS_EACH, MAX_FUNCTIONS))
    lines.append("\t".join(INDEX_COLUMNS))
    for offset, returns, entry in rows:
        if entry is None:
            lines.append("%s\t-\t-\t-\tno-function" % asked_text(offset, returns))
        else:
            status, count = results[entry]
            lines.append("%s\t0x%x\t%d\t%d\t%s" % (asked_text(offset, returns), entry, functions[entry]["size"],
                                                 count, status))
    for entry in sorted(functions):
        if functions[entry]["level"]:
            status, count = results[entry]
            lines.append("-\t0x%x\t%d\t%d\t%s" % (entry, functions[entry]["size"], count, status))
    return "\n".join(lines) + "\n"


def run(out_dir, offsets_text, locate, callers_of, decompile, depth=0, timeout=120):
    """The pass: reads the offsets, decompiles each function once, writes <entry>.c files and index.tsv into
    `out_dir` (emptied of an earlier run's first). `decompile(entry)` gives (status, text or None, marks): status
    ok, timeout or failed; marks as marked_lines() takes them. Returns the counts by status."""
    check_out_dir(out_dir)
    asked = parse_offsets(offsets_text)
    functions, rows, left_out = plan(asked, locate, callers_of, depth)
    for name in os.listdir(out_dir):
        if name == INDEX or _C_FILE.match(name):
            os.remove(os.path.join(out_dir, name))
    results = {}
    for entry in sorted(functions):
        status, text, marks = decompile(entry)
        if status not in ("ok", "timeout", "failed"):
            raise ValueError("a status the pass does not know")
        if status == "ok" and text is None:
            status = "failed"
        if status != "ok":
            text = None
        content, count = function_file(entry, functions[entry], status, text, marks, timeout)
        if text is not None:
            _write(os.path.join(out_dir, "0x%x.c" % entry), content.encode("utf-8"))
        results[entry] = (status, count)
    _write(os.path.join(out_dir, INDEX), index_text(rows, functions, results, left_out).encode("ascii"))
    return summary(out_dir)


def summary(out_dir):
    """What index.tsv in `out_dir` says, as counts: {"offsets", "functions", "callers", "left_out", and one a
    status}. ValueError when a line is not an index row (the message names the line, not its content)."""
    f = open(os.path.join(out_dir, INDEX), "rb")
    try:
        text = f.read().decode("ascii", "replace")
    finally:
        f.close()
    counts = dict((status, 0) for status in STATUSES)
    counts.update(offsets=0, callers=0, left_out=0)
    entries = set()
    header = False
    for number, line in enumerate(text.split("\n")[:-1], 1):
        if line.startswith("#"):
            found = re.match(r"# ([0-9]{1,10}) callers were left out ", line)
            if found:
                counts["left_out"] = int(found.group(1))
            continue
        if not header:
            if line.split("\t") != list(INDEX_COLUMNS):
                raise ValueError("line %d: not the column names of an index" % number)
            header = True
            continue
        if _INDEX_ROW.match(line) is None:
            raise ValueError("line %d: not an index row" % number)
        offset, entry, _, _, status = line.split("\t")
        if offset == "-":
            counts["callers"] += 1
        else:
            counts["offsets"] += 1
        if entry != "-" and entry in entries:
            continue
        entries.add(entry)
        counts[status] += 1
    if not header:
        raise ValueError("no index")
    counts["functions"] = len(entries - set(["-"]))
    return counts


def summary_text(counts):
    text = "%d offsets in %d functions" % (counts["offsets"], counts["functions"] - counts["callers"])
    if counts["callers"]:
        text += ", %d callers" % counts["callers"]
    text += ": %d decompiled" % counts["ok"]
    for status, words in (("timeout", "not finished in time"), ("failed", "failed"),
                          ("no-function", "offsets in no function")):
        if counts[status]:
            text += ", %d %s" % (counts[status], words)
    if counts["left_out"]:
        text += "; %d callers left out" % counts["left_out"]
    return text


def main(argv):
    if len(argv) == 2 and argv[0] == "check":
        try:
            f = open(argv[1], "rb")
            try:
                asked = parse_offsets(f.read().decode("ascii", "replace"))
            finally:
                f.close()
        except (OffsetsError, IOError, OSError) as e:
            sys.stderr.write("refused  %s: %s\n" % (argv[1], e))
            return 1
        print("offsets  %d" % len(asked))
        return 0
    if len(argv) == 2 and argv[0] == "summary":
        try:
            print(summary_text(summary(argv[1])))
        except (ValueError, IOError, OSError) as e:
            sys.stderr.write("refused  %s: %s\n" % (argv[1], e))
            return 1
        return 0
    sys.stderr.write("usage: dccore.py check FILE | summary DIR\n")
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
