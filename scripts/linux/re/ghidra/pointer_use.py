# Loads and stores through a pointer: for the function at an offset and one of its arguments (arg1 to arg16) or
# a 64-bit register it receives, how many loads and how many stores use an address derived from it (copies, casts,
# pointer arithmetic, joins), how many calls pass it on, and whether any path loads through it: the "is it ever
# read here" question. From Ghidra's decompiler's data flow, held in memory only; nothing decompiled is printed.
# @category victory-re
#
# Run by pass.sh (pass.sh <build> pointer-use <function> <argN|register>); writes the fact file it is given.
# A pointer passed on to a call may be read there: `passed` says how often, and xrefs.py names the callees.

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


def _seeds(program, high, pointer):
    """The varnodes the pointer enters the function as."""
    if pointer.startswith("arg"):
        symbol = high.getLocalSymbolMap().getParamSymbol(int(pointer[3:]) - 1)
        if symbol is None:
            raise ValueError("the function has no %s" % pointer)
        instances = list(symbol.getHighVariable().getInstances())
        inputs = [vn.getUniqueId() for vn in instances if vn.isInput()]
        return inputs or [vn.getUniqueId() for vn in instances]
    seeds = set()
    for op in high.getPcodeOps():
        for vn in op.getInputs():
            if vn.isInput() and vn.isRegister():
                register = program.getRegister(vn.getAddress(), vn.getSize())
                if register is not None and register.getBaseRegister().getName().lower() == pointer:
                    seeds.add(vn.getUniqueId())
    if not seeds:
        raise ValueError("%s is not an input of the function" % pointer)
    return sorted(seeds)


def main(program, get_bytes, monitor, args):
    import ghidra_glue
    from ghidra.app.decompiler import DecompInterface
    if len(args) != 3:
        raise ValueError("pointer_use.py OUT.tsv FUNCTION argN|REGISTER")
    image = ghidra_glue.Image(program, get_bytes)
    offset, pointer = ghidra_glue.parse_offset(args[1]), args[2].lower()
    if not facts.check_field(pointer, "pointer"):
        raise ValueError("the pointer is arg1 to arg16 or a 64-bit general register")
    function = image.functions.getFunctionAt(image.address(offset))
    if function is None:
        function = image.functions.getFunctionContaining(image.address(offset))
    if function is None:
        raise ValueError("no function at 0x%x" % offset)
    decompiler = DecompInterface()
    try:
        decompiler.openProgram(program)
        result = decompiler.decompileFunction(function, 300, monitor)
        high = None if result is None else result.getHighFunction()
        if high is None:
            raise RuntimeError("the decompiler did not finish the function at 0x%x" % offset)
        ops = []
        for op in high.getPcodeOps():
            out = op.getOutput()
            ops.append((op.getMnemonic(), None if out is None else out.getUniqueId(),
                        [vn.getUniqueId() for vn in op.getInputs()]))
        loads, stores, passed = fpcore.pointer_counts(ops, _seeds(program, high, pointer))
    finally:
        decompiler.dispose()
    entry = image.offset(function.getEntryPoint())
    facts.write(args[0], [("pointer-use", [(entry, pointer, loads, stores, passed, loads > 0)])])
    print("pointer-use  loads %d, stores %d, passed %d" % (loads, stores, passed))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, getBytes, monitor, list(getScriptArgs()))  # noqa: F821
