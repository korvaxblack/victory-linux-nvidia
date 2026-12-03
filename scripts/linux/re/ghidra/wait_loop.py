# A wait loop around an offset: its bounds (the innermost backward jump around it), the fixed locations it reads
# and every instruction that writes each of them, whether it reads through a register instead (a location no
# static look can name), and whether it pauses (PAUSE), yields (SwitchToThread, NtYieldExecution), sleeps (Sleep,
# SleepEx, NtDelayExecution: Sleep(0) included) or waits (the WaitFor and WaitOnAddress families), with how many
# other calls it makes. Yes/no, counts and offsets only.
# @category victory-re
#
# Run by pass.sh (pass.sh <build> wait-loop <offset>); writes the fact file it is given (sections wait-loop and
# wait-writers).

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
    if len(args) != 2:
        raise ValueError("wait_loop.py OUT.tsv OFFSET")
    image = ghidra_glue.Image(program, get_bytes)
    offset = ghidra_glue.parse_offset(args[1])
    entry = image.entry(offset)
    bounds = None if entry is None else fpcore.loop_bounds(image.jumps(entry[0], entry[1]), offset)
    instructions, locations, through = [], set(), False
    if bounds is not None:
        for ins in image.instructions(bounds[0], bounds[1]):
            names = image.called_names(ins) if ins.getFlowType().isCall() else []
            instructions.append((ins.getMnemonicString(), names))
            for ref in ins.getReferencesFrom():
                kind = ref.getReferenceType()
                if kind.isData() and kind.isRead():
                    location = image.offset(ref.getToAddress())
                    if location is not None and image.entry(location) is None and not image.is_import_slot(location):
                        locations.add(location)
            for i in range(ins.getNumOperands()):
                through = through or image.reads_through_register(ins, i)
    writers = {}
    for location in sorted(locations):
        writers[location] = []
        for ref in image.references.getReferencesTo(image.address(location)):
            if ref.getReferenceType().isWrite():
                writer = image.offset(ref.getFromAddress())
                if writer is not None:
                    writers[location].append(writer)
    loop, written = fpcore.wait_rows(offset, entry, bounds, fpcore.wait_flags(instructions), through, writers,
                                     image.entries)
    facts.write(args[0], [("wait-loop", loop), ("wait-writers", written)])
    print("wait-loop  %d locations, %d writers" % (len(locations), len(written)))


try:
    _PROGRAM = currentProgram  # noqa: F821 (Ghidra's)
except NameError:
    _PROGRAM = None  # imported outside Ghidra (the tests)
if _PROGRAM is not None:
    main(_PROGRAM, getBytes, list(getScriptArgs()))  # noqa: F821
