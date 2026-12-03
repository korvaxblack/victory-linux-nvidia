# For each offset asked: the exception-table function that holds it, and that function's callers and callees,
# by their offsets (a row each; "none" when it has neither, or when no function holds the offset).
# @category victory-re
#
# Run by pass.sh (pass.sh <build> xrefs <offset>...); writes the fact file it is given.

import os
import sys

sys.dont_write_bytecode = True
try:
    _HERE = os.path.dirname(os.path.abspath(__file__))
except NameError:
    _HERE = str(getSourceFile().getParentFile().getAbsolutePath())  # noqa: F821 (Ghidra's)
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import facts  # noqa: E402
import fpcore  # noqa: E402


def main(program, get_bytes, args):
    import ghidra_glue
    if len(args) < 2:
        raise ValueError("xrefs.py OUT.tsv OFFSET...")
    image = ghidra_glue.Image(program, get_bytes)
    rows = []
    for text in args[1:]:
        offset = ghidra_glue.parse_offset(text)
        entry = image.entry(offset)
        sites = [] if entry is None else image.sites_to(entry[0]) + image.sites_from(entry[0], entry[1])
        rows.extend(fpcore.xref_rows(image.entries, offset, sites))
    facts.write(args[0], [("xrefs", rows)])
    print("xrefs  %d offsets, %d rows" % (len(args) - 1, len(rows)))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, getBytes, list(getScriptArgs()))  # noqa: F821
