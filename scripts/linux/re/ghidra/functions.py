# The functions of the exception table (.pdata) and the calls between them: per entry its offset, length, and
# how many distinct functions call it and it calls; then each caller-callee pair once. Jumps that leave a function
# for another one's start (tail calls) count as calls.
# @category victory-re
#
# Run by pass.sh (pass.sh <build> functions); writes the fact file it is given (sections functions and calls).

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
    if len(args) != 1:
        raise ValueError("functions.py OUT.tsv")
    image = ghidra_glue.Image(program, get_bytes)
    sites = []
    for begin, end in image.entries:
        sites.extend(image.sites_from(begin, end))
    edges = fpcore.call_graph(image.entries, sites)
    facts.write(args[0], [("functions", fpcore.function_rows(image.entries, edges)), ("calls", edges)])
    print("functions  %d, calls %d" % (len(image.entries), len(edges)))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, getBytes, list(getScriptArgs()))  # noqa: F821
