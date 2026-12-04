# Placement by table (`VICTORY_PLACE`): the study, the plan, what is blocked

Written before the code (2026-12-04). The goal is the owner's: memory the placement table puts in class 2 (CPU
writes, card reads) or class 3 (the same, remapped) lives in card memory the processor writes through the
resizable BAR, and the layer neither watches nor refreshes nor sends it.

## 1. What the study found

### Where title memory comes from

| Entry | Who chooses the address | Where the bytes are |
|---|---|---|
| `XMemVirtualAlloc`, no base, committed | the system, inside the range the call's flags allow (`xmem.rs` `address_range`: 4 GiB up to 2^40, or to 2^46 down to 2^40 by the flags' field; below 4 GiB for 32-bit memory; decision 0001) | private memory of the process |
| `XMemVirtualAlloc`, a base given | the title (a commit inside its reservation) | private memory |
| `XMemVirtualAlloc`, a reservation (64 KiB pages or not) | the system, same range | nothing yet: later commits, or physical pages mapped in |
| Physical pages and their mappings | the title maps them where it likes | one section; a mapping is a view of it (or the host's `mmap` of it, `wine_map.rs`) |
| A heap made through the device (`resource.rs` `create_heap`) | the layer (`Memory::new`, the process's allocator) | the process's heap |
| A committed resource | the title's allocator hook where it exports one (`Memory::for_resource`) | wherever that allocator has its pools: one of the rows above |
| A resource placed in a heap or at an address | the title | inside one of the rows above |

### What a key is at allocation, with the harness off

`victory_re::context_key` needs only the title's image (set by the launcher in the diagnostics build) and one
stack capture; no recorder. The rule of `attribution.rs` (`Keyer::key`) needs no other chunk for a virtual
allocation (the chain's key and what the title asked for) and for a heap (the chain's key). It needs the
recorder's address map for a resource of the layer's own and for a mapping without a title frame (the key of
the outermost chunk they lie in): those keys cannot be had without the recorder, and they name memory that lies
inside another chunk anyway.

### What must hold for an area in card memory

1. The title's processor never reads it (a read of write-combined card memory crosses the bus a few bytes at a
   time). Only a read watch or a perf join sees reads; a placed area itself cannot be read-watched.
2. Shaders do not write it, or the layer's paths that bring shader writes back must know the memory is the
   card's own (the in-place form of `Shadow` already does nothing there).
3. The layer's own processor steps do not read it: texture uploads and detiling, constant fills, the title's
   buffer copies done on the processor, indirect-argument checks. A class says nothing of these.
4. Nothing is mapped into it: pages of the title's section cannot be shown inside a card mapping.
5. **The address is one the title may be given.** Card memory is mapped where the driver maps it
   (`ID3D12Resource::Map`); the layer cannot choose. A virtual allocation's address must lie in the range its
   flags allow.
6. **The system knows the memory.** Under Wine a mapping the host's driver made is in none of Wine's books:
   `VirtualQuery` calls it free, `VirtualProtect` and `VirtualFree` fail, and a file read straight into it may
   be refused before the kernel is asked. The title makes such calls on its memory (`xmem.rs` wraps
   `VirtualQuery`, `VirtualProtect`, `VirtualFree`; the storage path and `ReadFile` write title memory from the
   kernel).

### What this rules out today

- **Class 3, and every reservation pages are mapped into**: its bytes are the section's pages, shown by views.
  A view cannot show card memory. Not placeable by any means the layer has.
- **Commits at a base the title gives, committed resources, resources placed at an address**: the address is
  the title's. Card memory cannot be put at a chosen address through Direct3D.
- **A virtual allocation at an address of the system's choice**: placeable only if the driver's mapping lies in
  the allowed range (point 5) and every call of point 6 is answered for it. Where a driver maps is not known
  here; on Linux a host `mmap` without a hint lands near the top of the 47-bit space, above every range the
  title's flags allow. The layer measures it once per run (below) instead of assuming.
- **Anything allocated before the device exists**: there is no card to ask yet. The log counts it
  (`Why::NoDevice`); placing it would mean moving it later.
- **A heap made through the device**: the one place the layer chooses the address. Point 6 still holds (the
  title may query it or read a file into it), and whether the title makes such heaps at all is not known
  without a session.

No substitution of title memory could be proven safe in a tree without the card, the driver and the title. So
none ships. What ships is everything up to the substitution, proven on its own, and a log that says for every
class 2 and class 3 area what stands between it and card memory.

## 2. What is built

1. `crates/victory-re/src/place.rs`, pure: the decision.
   - `Request` (key, entry, size, `Shape`: an address of the system's choice with its bounds, the title's
     address, a reservation). `Placer::decide`: placed only if the key is in the table as class 2, was not
     contradicted, and the shape leaves the address to the system. Class 3 is never placed (`Why::Remapped`).
   - `Card`: where card memory comes from (its budget and what is used; `give`). `Placer::place` asks it only
     after `decide` and the budget guard (a fifth of the card's budget stays free, as for the windows; a card
     whose budget is not known gives none; before there is a device the card cannot be asked at all, and the
     hook does not make one: `Why::NoDevice`), checks the address given against the request's bounds, and keeps the
     books (bytes alive by key; `freed` gives them back).
   - `Placer::contradicted`: a contradiction of a class 2 or 3 key puts the key on today's path from then on.
   - A log line once per key when first placed (with its bytes), for every reason a key falls back (the first
     time and at each power of two, with the count and bytes so far), and for every contradiction.
   - `key_at_allocation`: the key of a chunk where it needs no other chunk, `None` where it does.
   - Model tests against an oracle written apart, with broken variants that must fail: contradictions ignored,
     the budget ignored, class 3 placed, the address not checked, freed bytes not given back.
2. `crates/victory-gpu/src/re_place.rs` (diagnostics builds, as the harness): the switch
   (`VICTORY_PLACE=<table file>`; off: one relaxed load and a branch at each hook), the table read as check
   mode reads it (the same build check; a Linux path is also tried through Wine's `Z:` drive, since `play.sh`
   does not translate this variable), the check (a `victory_re::check::Session` of its own on the run's records,
   whose contradictions go to the placer and, unless check mode records them already, to the record file), and
   the hooks: `XMemVirtualAlloc` and `create_heap`, after the allocation, observing.
   - The layer's `Card` today has **no way to give memory** (`Why::NoWay`), so every decision to place ends in a
     fallback that is logged with its bytes. Once per run, at the first such decision with a device, it makes
     one 64 KiB buffer in card memory the processor maps (`Host::mapped_card_buffer`, the windows' own), logs
     where the driver mapped it, and lets it go: from then on a request whose bounds that address breaks falls
     back as `Why::Address`, with the address in the line. That is the measurement point 5 needs.
3. `docs/reverse-engineering.md`, "From the report to a placement": the table from the report, check mode
   first, then the placed run, and what the log says.

Nothing on a per-frame path is touched: the two hooks are at allocation calls and change nothing they are given.
With `VICTORY_PLACE` unset each is one relaxed load and a branch.

## 3. What is blocked, and what would unblock it

**Giving the memory.** Two ways were looked at; neither can be proven without the owner's card.

- *Hand the title the driver's mapping.* Needs the address in range (measured by the run's log from now on) and
  every system call the title makes on the range answered by the layer (query, protect, free, commit again,
  file reads through a bounce). If the log shows the driver maps outside the range, this way is closed.
- *Move the driver's mapping to the title's address* (Linux: the host's `mremap` with a fixed target, reached
  as `wine_map.rs` reaches `mmap`). The title's address stays one Wine knows, so point 6 falls away. Open
  questions a probe on the owner's machine must answer before any title memory is touched: whether the kernel
  moves the driver's mapping (a device mapping without a `mremap` handler may be moved, not grown); whether the
  driver or vkd3d-proton ever uses its own pointer again (they would find a hole: it must be filled at once,
  and the buffer either moved back before it is released or never released); whether the card sees bytes
  written through the moved mapping (a readback in the probe). `VK_EXT_map_memory_placed` is the sanctioned
  form of the same thing, but the layer speaks Direct3D to vkd3d-proton and has no handle to ask it with.

**Class 3** needs the section's pages themselves to be card memory. No such mapping exists on either system.

**In the layer, once memory can be given:** a placed area's copies are `Shadow`'s in-place form (as
`inplace.rs` and `port.rs` make them: nothing asked, copied, sent, compared or landed), found by address at the
two places copies are made (`shadow.rs` `lookup` and `loose`); a heap is placed only if its flags allow buffers
alone (point 3: the layer reads textures on the processor); a declared shader write, a texture made in the
area and a mapping into it are contradictions the layer sees itself, without the recorder.
