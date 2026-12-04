# The one pass that writes code text: for each image offset of an offsets file, the function holding it,
# decompiled once, as <function entry offset>.c in the knowledge base's ghidra/decompiled/, with index.tsv
# (offset, function, size, lines, status). With a callers depth, the callers of each function too (bounded).
# By the owner's decision the functions the harness names may be read this way, for understanding only, on the
# owner's machine: never in the repository (docs/reverse-engineering.md, "Static facts with Ghidra").
# @category victory-re
#
# Run by pass.sh (pass.sh <build> decompile <offsets file> [--callers N] [--timeout SECONDS]). What it prints
# (Ghidra's log, in the knowledge base) is counts. The logic is dccore.py; here is only what asks Ghidra.

import os
import sys

sys.dont_write_bytecode = True
try:
    _HERE = os.path.dirname(os.path.abspath(__file__))
except NameError:
    _HERE = str(getSourceFile().getParentFile().getAbsolutePath())  # noqa: F821 (Ghidra's)
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import dccore  # noqa: E402


def _marks(result, offset_of):
    """(lowest offset, highest offset, line) of each token of the decompiled text that has an address. The lines
    are those of the text getC() gave (its printer numbers them from 1 and tells each token its line). Anything
    Ghidra does not answer as expected gives no marks: the text is written all the same."""
    from java.util import ArrayList
    marks = []
    try:
        tokens = ArrayList()
        result.getCCodeMarkup().flatten(tokens)
        for token in tokens:
            low, high, line = token.getMinAddress(), token.getMaxAddress(), token.getLineParent()
            if low is None or high is None or line is None:
                continue
            low, high = offset_of(low), offset_of(high)
            if low is not None and high is not None:
                marks.append((low, high, int(line.getLineNumber())))
    except:  # noqa: E722 (a Java exception is no Python Exception under Jython)
        return []
    return marks


def main(program, monitor, args):
    from ghidra.app.decompiler import DecompInterface
    if len(args) != 4:
        raise ValueError("decompile.py OUT_DIR OFFSETS_FILE CALLER_LEVELS SECONDS_A_FUNCTION")
    out_dir, offsets_path, depth, timeout = args[0], args[1], int(args[2]), int(args[3])
    dccore.check_out_dir(out_dir)
    f = open(offsets_path, "rb")
    try:
        offsets_text = f.read().decode("ascii", "replace")
    finally:
        f.close()
    base = program.getImageBase()
    memory = program.getMemory()
    manager = program.getFunctionManager()
    by_entry = {}

    def offset_of(address):
        if address is None or not address.isMemoryAddress() or not memory.contains(address):
            return None
        value = address.subtract(base)
        return value if 0 <= value < 1 << 32 else None

    def known(function):
        """(entry offset, size in bytes) of a function of the image, remembered; None for any other."""
        if function is None or function.isExternal():
            return None
        entry = offset_of(function.getEntryPoint())
        if entry is None:
            return None
        by_entry[entry] = function
        return entry, int(function.getBody().getNumAddresses())

    def locate(offset):
        return known(manager.getFunctionContaining(base.add(offset)))

    def callers_of(entry):
        found = [known(caller) for caller in by_entry[entry].getCallingFunctions(monitor)]
        return [caller for caller in found if caller is not None]

    decompiler = DecompInterface()
    try:
        if not decompiler.openProgram(program):
            raise RuntimeError("the decompiler did not open the program")

        def decompile(entry):
            result = decompiler.decompileFunction(by_entry[entry], timeout, monitor)
            if result is None:
                return "failed", None, []
            if result.isTimedOut():
                return "timeout", None, []
            done = result.getDecompiledFunction() if result.decompileCompleted() else None
            if done is None:
                return "failed", None, []
            return "ok", dccore.text_of(done.getC()), _marks(result, offset_of)

        counts = dccore.run(out_dir, offsets_text, locate, callers_of, decompile, depth, timeout)
    finally:
        decompiler.dispose()
    print("decompile  " + dccore.summary_text(counts))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, monitor, [str(arg) for arg in getScriptArgs()])  # noqa: F821 (Java strings as Python's)
