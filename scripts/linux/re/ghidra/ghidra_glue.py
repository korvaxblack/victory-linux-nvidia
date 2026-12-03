# What the passes ask of Ghidra, in one place: bytes, the exception table, instructions, operands, flows and
# callee names. Imported by the passes inside Ghidra only (headless, through pass.sh); everything it hands back
# is offsets, lengths, numbers and names the passes compare and never write. Runs under PyGhidra and Jython 2.7.

import os
import sys

from ghidra.program.model.address import AddressSet
from ghidra.program.model.lang import OperandType
from ghidra.program.model.scalar import Scalar

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fpcore  # noqa: E402


def parse_offset(text):
    """An image offset given on the command line: hex, with or without 0x."""
    value = int(text, 16)
    if not 0 <= value < 1 << 32:
        raise ValueError("an image offset is 32-bit")
    return value


class Image(object):
    """The program as image offsets: its base, size, exception-table entries and instructions."""

    def __init__(self, program, get_bytes):
        self.program = program
        self.base = program.getImageBase()
        self.base_va = self.base.getOffset()
        self.memory = program.getMemory()
        self.listing = program.getListing()
        self.functions = program.getFunctionManager()
        self.references = program.getReferenceManager()
        self._get_bytes = get_bytes
        self.size = fpcore.pe_layout(self.read)[0]
        self.entries = sorted(fpcore.pdata_entries(self.read))

    def read(self, offset, length):
        return bytearray(b & 0xFF for b in self._get_bytes(self.base.add(offset), length))

    def address(self, offset):
        return self.base.add(offset)

    def offset(self, address):
        """An address as an image offset; None when it is not in the image (another space, an import)."""
        if address is None or not address.isMemoryAddress() or not self.memory.contains(address):
            return None
        value = address.subtract(self.base)
        return value if 0 <= value < self.size else None

    def instructions(self, begin, end):
        return self.listing.getInstructions(AddressSet(self.address(begin), self.address(end - 1)), True)

    def entry(self, offset):
        return fpcore.containing(self.entries, offset)

    # -- operands --------------------------------------------------------------------------------------------

    def operand_refs(self, ins, i):
        """The image offsets an operand refers to (None for one outside the image); stack and register
        references left out."""
        out = []
        for ref in ins.getOperandReferences(i):
            to = ref.getToAddress()
            if to.isStackAddress() or to.isRegisterAddress():
                continue
            out.append(self.offset(to))
        return out

    def operand_address(self, ins, i):
        """The operand's address value as an offset; -1 for one outside the image; None when it has none."""
        a = ins.getAddress(i)
        if a is None or not (a.isMemoryAddress() or a.isExternalAddress()):
            return None
        off = self.offset(a)
        return -1 if off is None else off

    def operand_scalars(self, ins, i):
        return [o.getUnsignedValue() for o in ins.getOpObjects(i) if isinstance(o, Scalar)]

    def operand_bits(self, ins, i):
        """The bytes of the instruction that make the operand (its value mask); None when the decoder gives none."""
        try:
            mask = ins.getPrototype().getOperandValueMask(i)
            return None if mask is None else [b & 0xFF for b in mask.getBytes()]
        except:  # noqa: E722 (a Java exception: the decoder has no mask for this operand)
            return None

    def reads_through_register(self, ins, i):
        """Whether the operand reads memory through a register (not the stack, not a known address)."""
        if not OperandType.isDynamic(ins.getOperandType(i)):
            return False
        if not ins.getOperandRefType(i).isRead():
            return False
        for ref in ins.getOperandReferences(i):
            to = ref.getToAddress()
            if to.isStackAddress() or to.isMemoryAddress():
                return False
        return True

    # -- the masked fingerprint ------------------------------------------------------------------------------

    def masked_print(self, begin, end):
        code = self.read(begin, end - begin)
        mask = bytearray(len(code))
        for ins in self.instructions(begin, end):
            at = self.offset(ins.getAddress())
            if at is None:
                continue
            at -= begin
            length = ins.getLength()
            if at < 0 or at + length > len(code):
                continue
            for i in range(ins.getNumOperands()):
                if fpcore.operand_needs_mask(begin, end, self.base_va, self.size, self.operand_refs(ins, i),
                                             self.operand_address(ins, i), self.operand_scalars(ins, i)):
                    fpcore.or_mask(mask, at, length, self.operand_bits(ins, i))
        return fpcore.masked_digest(code, mask)

    # -- flows -----------------------------------------------------------------------------------------------

    def sites_from(self, begin, end):
        """(site, target) offsets of the calls and jumps in [begin, end)."""
        sites = []
        for ins in self.instructions(begin, end):
            flow = ins.getFlowType()
            if not (flow.isCall() or flow.isJump()):
                continue
            source = self.offset(ins.getAddress())
            for target in ins.getFlows():
                t = self.offset(target)
                if source is not None and t is not None:
                    sites.append((source, t))
        return sites

    def sites_to(self, offset):
        """(site, offset) of the calls and jumps that reach the offset."""
        sites = []
        for ref in self.references.getReferencesTo(self.address(offset)):
            kind = ref.getReferenceType()
            if kind.isCall() or kind.isJump():
                source = self.offset(ref.getFromAddress())
                if source is not None:
                    sites.append((source, offset))
        return sites

    def jumps(self, begin, end):
        """(site, length, target) of the jumps in [begin, end) that stay in it."""
        out = []
        for ins in self.instructions(begin, end):
            if not ins.getFlowType().isJump():
                continue
            source = self.offset(ins.getAddress())
            for target in ins.getFlows():
                t = self.offset(target)
                if source is not None and t is not None and begin <= t < end:
                    out.append((source, ins.getLength(), t))
        return out

    def called_names(self, ins):
        """The names of what a call reaches when it is an import (through a thunk or a pointer slot), '' for
        anything else: compared with fpcore's lists, never written."""
        targets = list(ins.getFlows()) + [ref.getToAddress() for ref in ins.getReferencesFrom()]
        names = []
        for target in targets:
            name = self._import_name(target, 0)
            if name is not None:
                names.append(name)
        return sorted(set(names)) or [""]

    def is_import_slot(self, offset):
        """Whether the image offset holds a pointer to an import (an IAT slot)."""
        for ref in self.references.getReferencesFrom(self.address(offset)):
            if ref.isExternalReference():
                return True
        return False

    def _import_name(self, address, depth):
        if address is None or depth > 2:
            return None
        if address.isExternalAddress():
            symbol = self.program.getSymbolTable().getPrimarySymbol(address)
            return None if symbol is None else symbol.getName()
        function = self.functions.getFunctionAt(address)
        if function is not None:
            if function.isThunk():
                thunked = function.getThunkedFunction(True)
                if thunked is not None and thunked.isExternal():
                    return thunked.getName()
            return function.getName() if function.isExternal() else ""
        # An import slot: its reference to the import.
        for ref in self.references.getReferencesFrom(address):
            if ref.isExternalReference():
                return self._import_name(ref.getToAddress(), depth + 1)
        data = self.listing.getDataAt(address)
        if data is not None and data.isPointer():
            return self._import_name(data.getValue(), depth + 1)
        return None
