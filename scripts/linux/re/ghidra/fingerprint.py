# Masked fingerprints: for each entry of the image's exception table (.pdata), its offset, its length and the
# BLAKE3 of its bytes with every address-dependent field cleared, found with Ghidra's own instruction decoder
# (study §2.10): an unchanged function keeps its hash in another build, wherever it lies.
# @category victory-re
#
# Run by pass.sh (pass.sh <build> fingerprint); writes the fact file it is given: offsets, lengths and hashes.
# Cleared: references and branches that leave the function (calls, jumps, RIP-relative data, imports), address
# operands outside it, and immediates that fall inside the image as addresses; each by the operand's bits as the
# decoder gives them (the whole instruction when it gives none).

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


def main(program, get_bytes, args):
    import ghidra_glue
    if len(args) != 1:
        raise ValueError("fingerprint.py OUT.tsv")
    image = ghidra_glue.Image(program, get_bytes)
    rows = [(begin, end - begin, image.masked_print(begin, end)) for begin, end in image.entries]
    facts.write(args[0], [("fingerprints", rows)])
    print("fingerprints  %d functions" % len(rows))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, getBytes, list(getScriptArgs()))  # noqa: F821
