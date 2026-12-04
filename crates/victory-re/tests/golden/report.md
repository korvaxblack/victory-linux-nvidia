# Reverse-engineering report: what should live on the card, and what the layer spends today

Built from 2 sessions and 3 side records. Local only: this report holds image offsets and behaviour of the title, so it stays outside the source tree.

Figures: (m) measured, read off the records named under each table's title; (d) derived from them. The harness places nothing: every step below is a candidate until check mode is clean.

## The end-state gap

The end state: the title fits the card at low VRAM and the processor does only the title's own work, every byte stored once, where it is used. This table is today against that state; the ledgers below are where each figure comes from.

**Today against the stored-once target**

*Built from: the memory ledger (Chunk, HostCopy), the processor ledger (Access, Thread), Access sums; 2 sessions; a frame: one of the 12 in-world frames (1000 draws or more; of 14 Frame records).*

| Resource | Today | Stored-once target | Gap | The ranked steps that close it |
|---|---|---|---|---|
| Card memory | 20.50 GiB (m) | 14.50 GiB (d) | 6.00 GiB (d) | 1. place area 0000000000000033 as class 5 (not read by the card); 2. place area 0000000000000011 (streamed textures) as class 1 (card-only) |
| PC memory | 23.00 GiB (d) | 1.00 GiB (d) | 22.00 GiB (d) | 1. place area 0000000000000011 (streamed textures) as class 1 (card-only); 2. place area 0000000000000022 as class 2 (CPU writes, card reads); 3. place area 0000000000000044 as class 4 (shader writes or card reads, CPU reads at few sites) |
| Processor time a frame (every thread group, over the frames each Thread row spans) | 11.000 ms (m) | 10.177 ms (d) | 0.823 ms (d) | 1. place area 0000000000000022 as class 2 (CPU writes, card reads); 2. place area 0000000000000011 (streamed textures) as class 1 (card-only) |
| Link bytes a frame, each way | 65.92 KiB to the card; back: at least 384 B (m) | 33.37 KiB to the card; back: 384 B (d) | 32.55 KiB to the card; back: 0 B (d) | 1. place area 0000000000000011 (streamed textures) as class 1 (card-only) |

(m): measured, read off the records. (d): derived from them by the rules each section states. Every figure rests on 2 sessions. A figure "a frame" is a sum over the 12 in-world frames (1000 draws or more; of 14 Frame records), divided by their number: the records of other frames (loading screens, menus, the title screen) are in no per-frame figure. The processor's target is the title's own work plus the layer's floor (translation of its list calls, sends of the writes it really makes). The link's target is the bytes the title's processor newly wrote and the card read, once.

Bytes back over the link (m): what the layer copied from the card's memory into PC memory, by chunk and frame (ReadBack records of the kind link back), over the 8 frames of the 1 of 2 sessions whose recorder counted them (the other sessions were recorded before the recorder counted them: "not recorded" for those, and they are in no link-back figure). In it: the pieces of copies in the card's memory that a landing fetched, textures and targets read back for the title, and compares read through a BAR window. Not in it: what shaders write straight into copies the layer holds in PC memory (the card writes there itself; no copy of ours moves them), and the compare's own results. Its target: the bytes of areas the title was seen to consume, of areas with no placement, and those that lie in no chunk. What a landing records is the span the submissions declared for shader writes: 512 B a frame for copies in the card's memory (m), of which 512 B is in areas the title was seen to consume (d). The card compares that span itself, and only the pieces its compare flags are fetched. So the span is shown as a span (section 9), and is in no link figure and no score.

**The first steps, and the evidence still missing before each is safe**

*Built from: section 15 (the classifier, the ledgers).*

| Step | Freed: its shares of what all candidate steps free, summed over the four resources (d) | Makes worse (d) | Still unproved |
|---|---|---|---|
| place area 0000000000000011 (streamed textures) as class 1 (card-only) | 2.45 | nothing | a read-watch on this key (no fault or sample names it); seen in 2 of the 4 sessions a trusted key asks for |
| place area 0000000000000022 as class 2 (CPU writes, card reads) | 0.83 | nothing | seen in 1 of the 4 sessions a trusted key asks for |
| place area 0000000000000033 as class 5 (not read by the card) | 0.67 | nothing | a read-watch on this key (no fault or sample names it); seen in 1 of the 4 sessions a trusted key asks for |
| place area 0000000000000044 as class 4 (shader writes or card reads, CPU reads at few sites) | 0.05 | nothing | seen in 1 of the 4 sessions a trusted key asks for |
| drop our redundant waits and transitions in pass 000000000000b2b2 | 0.00 | nothing | the replay proof (--prune-check) on a captured frame |
| drop the clamps for producer program 0000000000000d15 | 0.00 | nothing | that the producer's values are bounded in every scene |

## The memory ledger

Taken at frame 5 of re-memory.vre: the frame at whose end the session with the highest peak holds the most bytes (the bytes the title's chunks hold themselves, plus host copies). On the console one budget holds what the PC splits into PC memory and card memory: the larger console's profile, about 13.5 GB for a title (13.50 GiB).

Stored-once target, by the area's class: classes 1 to 3 once, on the card; class 5 once, in PC memory; class 4 on the card with a read-back window in PC memory (the largest span handed back to it in one frame); mixed and unknown areas, the key 0, host-only objects and areas the card uses only through other areas as today.

Own bytes: the memory a chunk holds itself, counted once. Physical pages hold their size. A virtual allocation holds its size if the title asked for it committed and maps no pages into it; one that is only reserved, or that pages are mapped into, holds none (its range is address space: the bytes it shows are the pages', in their own row). A heap or a resource holds its size if it lies in no other chunk and no pages are mapped into it; inside another chunk it adds nothing (the bytes are that chunk's row). PC memory today is the own bytes plus the host copies in PC memory. The address span is the lengths of the live instances' ranges, summed: instances overlap and nest, so it is not memory and is in no total.

Own bytes are committed or allocated memory, not memory in use: no record says which of a chunk's pages the title touched (a count of resident pages per chunk, sampled from the process's working set, would). Nor do the records say which pages a range shows at a moment (Map records are merged by frame), so a range that is partly committed memory and partly mapped pages counts as mapped, and the target leaves pages where their own row puts them: where the card uses a range, its card copies stay in the target beside the pages, which makes the target an upper bound.

Card memory today is what the HostCopy records name, and no more. No HostCopy record of these sessions names these places: BAR window; pool piece; target, shared pages. Either the layer holds nothing there or it does not record what it holds (the hooks record a refresh copy as it is first seen: its CPU side or BAR window, and its card copy). So card memory today, the card views and "fits" are a lower bound: what the layer holds on the card outside the recorded places is in none of them. The driver's own figure for the whole process (the framelog's vram_used_mb) reaches 20.50 GiB; the copies recorded here are 20.50 GiB of it.

**Copies of each byte, by area**

*Built from: Chunk, ChunkEnd, HostCopy; the class from the classifier (Access, View, Map, ReadFault, AccessSample); 2 sessions.*

| Area | Entry | Kind | Size class | Class (d) | Own bytes, committed (d) | Address span of live instances (m) | CPU side (m) | Staging (m) | Snapshots (m) | Read-back buffers (m) | Card copy (m) | BAR window (m) | Host texture (m) | Pool piece (m) | Expanded formats (d) | Targets, own memory (m) | Targets, shared pages (m) | Twins (m) | Upload and scratch (m) | Copies (d) | Stored-once target (d) | Saving, PC memory (d) | Saving, card (d) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0000000000000011 (streamed textures) | committed | 0x3 | 33 | 1 (card-only) | 8.00 GiB | 8.00 GiB | 8.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 10.00 GiB | 0 B | 2.00 GiB | 0 B | 0 B | 0 B | 0 B | 3.25 | card | 16.00 GiB | 2.00 GiB |
| 0000000000000022 | heap | 0x3 | 31 | 2 (CPU writes, card reads) | 2.00 GiB | 2.00 GiB | 0 B | 1.00 GiB | 2.00 GiB | 0 B | 2.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 3.50 | card | 5.00 GiB | 0 B |
| 0000000000000033 | virtual alloc | 0x3000 | 32 | 5 (not read by the card) | 0 B | 4.00 GiB | 0 B | 0 B | 0 B | 0 B | 4.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | n/a | nowhere of its own (it holds no bytes itself): its copies go | 0 B | 4.00 GiB |
| 0000000000000044 | committed | 0x3 | 30 | 4 (shader writes or card reads, CPU reads at few sites) | 1.00 GiB | 1.00 GiB | 0 B | 0 B | 0 B | 1.00 MiB | 1.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 2.00 | card, and a read-back window in PC memory | 1.00 GiB | 0 B |
| 0000000000000055 | committed | 0x3 | 30 | 6 (mixed) | 1.00 GiB | 1.00 GiB | 0 B | 0 B | 0 B | 0 B | 1.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 2.00 | as today (no class) | 0 B | 0 B |
| host-only objects | - | - | - | 0 (unknown) | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 1.00 GiB | 0 B | 512.00 MiB | 0 B | n/a | as today (no class) | 0 B | 0 B |
| 0000000000000066 | placed | 0x3 | 30 | 1 (card-only) | 0 B | 1.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | 1.00 GiB | 0 B | 0 B | 0 B | 0 B | 0 B | 0 B | n/a | card | 0 B | 0 B |

**Totals, against the console's budget line**

*Built from: the table above; the budget line is a public figure (a constant in victory-re, with its sources).*

| Memory | Today | Stored-once target (d) | Saving (d) | Budget line | Today against it (d) | Target against it (d) |
|---|---|---|---|---|---|---|
| PC memory: own bytes and copies | 23.00 GiB (d) | 1.00 GiB | 22.00 GiB | 13.50 GiB | 9.50 GiB over | 12.50 GiB under |
| Card memory | 20.50 GiB (m) | 14.50 GiB | 6.00 GiB | 13.50 GiB | 7.00 GiB over | 1.00 GiB over |
| Both (the console's one budget) | 43.50 GiB (d) | 15.50 GiB | 28.00 GiB | 13.50 GiB | 30.00 GiB over | 2.00 GiB over |

Of the stored-once target, 1.00 GiB of PC memory and 2.50 GiB of card memory are today's figures carried over: areas with no placement (mixed and unknown areas, the key 0, host-only objects, areas the card uses only through others). They are not stored once yet; a class for them would lower the target.

**Two cards**

*Built from: HostCopy (card places); budgets: the framelog's vram_budget_mb where a framelog was given, else the card's nominal size.*

| View | Budget | Card memory today (m) | Fits today (d) | Stored-once target (d) | Fits at the target (d) | Held without the card being seen to use it (d) |
|---|---|---|---|---|---|---|
| 32 GB card | 30.00 GiB (m) | 20.50 GiB | yes: 9.50 GiB to spare | 14.50 GiB | yes: 15.50 GiB to spare | 4.00 GiB |
| 16 GB card | 16.00 GiB (d) | 20.50 GiB | no: 4.50 GiB over | 14.50 GiB | yes: 1.50 GiB to spare | 4.00 GiB |

**What holds card memory today, 32 GB card: largest first**

*Built from: HostCopy (card places), Access and View (whether the card uses the area).*

| Area | Class (d) | Card memory (m) | The card was seen to use it (d) | Fits (d) |
|---|---|---|---|---|
| 0000000000000011 (streamed textures) | 1 (card-only) | 10.00 GiB | yes | yes |
| 0000000000000033 | 5 (not read by the card) | 4.00 GiB | no | yes |
| 0000000000000022 | 2 (CPU writes, card reads) | 2.00 GiB | yes | yes |
| host-only objects | 0 (unknown) | 1.50 GiB | yes | yes |
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | 1.00 GiB | yes | yes |
| 0000000000000055 | 6 (mixed) | 1.00 GiB | yes | yes |
| 0000000000000066 | 1 (card-only) | 1.00 GiB | yes | yes |

**What holds card memory today, 16 GB card: what holds card memory without the card using it first (class 5, and card copies with no card read)**

*Built from: HostCopy (card places), Access and View (whether the card uses the area).*

| Area | Class (d) | Card memory (m) | The card was seen to use it (d) | Fits (d) |
|---|---|---|---|---|
| 0000000000000033 | 5 (not read by the card) | 4.00 GiB | no | no |
| 0000000000000011 (streamed textures) | 1 (card-only) | 10.00 GiB | yes | yes |
| 0000000000000022 | 2 (CPU writes, card reads) | 2.00 GiB | yes | yes |
| host-only objects | 0 (unknown) | 1.50 GiB | yes | yes |
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | 1.00 GiB | yes | yes |
| 0000000000000055 | 6 (mixed) | 1.00 GiB | yes | yes |
| 0000000000000066 | 1 (card-only) | 1.00 GiB | yes | no |

Fits: room is given first to what the card uses, largest first, then to the rest; an area that does not fit is what would have to leave the card, or shrink, on that card.

## The processor ledger

**Title against layer, by thread group**

*Built from: Thread records (the sampler's side file, from /proc/<pid>/task/*/stat and schedstat).*

| Thread group | Processor time a frame (m) | Run-queue wait a frame (m) | Frames spanned (m) |
|---|---|---|---|
| title: main and workers | 8.000 ms | 0.500 ms | 10 |
| ours: submit | 3.000 ms | 0.100 ms | 10 |

**Where the sampled threads' time is**

*Built from: the sampling profiler's stacks (VICTORY_PROFILE), counted by the module of the innermost frame.*

| Innermost frame in | Samples (m) | Share (d) |
|---|---|---|
| the title's code (and modules that are neither ours nor the system's) | 600 | 0.50 |
| our code | 300 | 0.25 |
| the kernel, Wine and system libraries | 300 | 0.25 |

**Our layer by mechanism**

*Built from: Access time fields over the 12 in-world frames (1000 draws or more; of 14 Frame records); the framelog's split where a framelog was given.*

| Mechanism | Time a frame | Share of the recorded mechanisms (d) | Removed by the recommended placements, a frame (d) | From |
|---|---|---|---|---|
| asking (discovery) | 0.500 ms (m) | 0.57 | 0.500 ms | Access |
| guarding (discovery) | 0.083 ms (m) | 0.09 | 0.083 ms | Access |
| refresh copies | 0.042 ms (m) | 0.05 | 0.042 ms | Access |
| sends | 0.196 ms (m) | 0.22 | 0.188 ms | Access |
| snapshots and compares | 0.010 ms (m) | 0.01 | 0.010 ms | Access |
| fetches and landing | 0.050 ms (m) | 0.06 | 0.000 ms | Access |
| asking, as the framelog splits it | 3.000 ms a frame (m) | - | - | framelog column ask_ms (per frame in each window): its 2 in-world windows (1000 draws a frame or more; of 3 rows), each weighed by its frames |
| refresh copies, as the framelog splits it | 2.000 ms a frame (m) | - | - | framelog column refresh_ms (per frame in each window): its 2 in-world windows (1000 draws a frame or more; of 3 rows), each weighed by its frames |
| texture detile and hashing | 5.000 ms a frame (m) | - | - | framelog column texture_ms (per frame in each window): its 2 in-world windows (1000 draws a frame or more; of 3 rows), each weighed by its frames |

Not recorded by any record or framelog column: storage decompression. Descriptor mirroring, list translation and texture work appear only with a framelog. A framelog is one run's: its frames are not the sessions' frames, and its columns are the meter's, per frame over each window of about a second.

**Our layer by memory area**

*Built from: Access, summed by the chunk's key over the 12 in-world frames (1000 draws or more; of 14 Frame records).*

| Area | Class (d) | Asking a frame (m) | Guarding a frame (m) | Refresh copies a frame (m) | Sends a frame (m) | Snapshots and compares a frame (m) | Fetches and landing a frame (m) | All a frame (d) | Bytes asked a frame (m) | Bytes moved a frame (m) | Asked over moved (d) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0000000000000022 | 2 (CPU writes, card reads) | 0.333 ms | 0.000 ms | 0.000 ms | 0.167 ms | 0.000 ms | 0.000 ms | 0.500 ms | 130.21 KiB | 65.10 KiB | 2.00 |
| 0000000000000011 (streamed textures) | 1 (card-only) | 0.167 ms | 0.083 ms | 0.042 ms | 0.021 ms | 0.010 ms | 0.000 ms | 0.323 ms | 81.38 KiB | 81.38 KiB | 1.00 |
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | 0.000 ms | 0.000 ms | 0.000 ms | 0.000 ms | 0.000 ms | 0.050 ms | 0.050 ms | 0 B | 0 B | n/a |
| 0000000000000055 | 6 (mixed) | 0.000 ms | 0.000 ms | 0.000 ms | 0.008 ms | 0.000 ms | 0.000 ms | 0.008 ms | 0 B | 833 B | 0.00 |

**What each recommendation removes**

*Built from: the two tables above and the classifier: the mechanism time, per area, that stops existing under that placement.*

| Step | Asking a frame (d) | Guarding a frame (d) | Refresh copies a frame (d) | Sends a frame (d) | Snapshots and compares a frame (d) | Fetches and landing a frame (d) | All a frame (d) |
|---|---|---|---|---|---|---|---|
| place area 0000000000000011 (streamed textures) as class 1 (card-only) | 0.167 ms | 0.083 ms | 0.042 ms | 0.021 ms | 0.010 ms | 0.000 ms | 0.323 ms |
| place area 0000000000000022 as class 2 (CPU writes, card reads) | 0.333 ms | 0.000 ms | 0.000 ms | 0.167 ms | 0.000 ms | 0.000 ms | 0.500 ms |

The floor: the title's own work, the translation of its list calls, and the writes it really makes. Of the 0.881 ms a frame the recorded mechanisms take, the recommended placements remove 0.823 ms; 0.058 ms stays.

## The GPU ledger

**What the title asked for, by pass**

*Built from: Command and Barrier (origin title), Pass, CommandTime; 2 recorded frames.*

| Pass | Recorded frames it is in (m) | Draws a frame (m) | Dispatches a frame (m) | Copies a frame (m) | Clears and resolves a frame (m) | Its own barriers a frame (m) | Card time a frame |
|---|---|---|---|---|---|---|---|
| 000000000000a1a1 | 2 | 1.0 | 1.0 | 0.0 | 0.0 | 1.0 | 0.400 ms (m) |
| 000000000000b2b2 | 2 | 1.0 | 0.0 | 0.0 | 1.0 | 0.0 | 1.600 ms (m) |

**What we added**

*Built from: OwnWork (2 frames with any), Barrier and Command (origin ours; 2 recorded frames).*

| Our work | Records (m) | Pieces (m) | Pieces a frame (d) | Bytes (m) | Card time | How it can go |
|---|---|---|---|---|---|---|
| clamp passes | 2 | 2 | 1.0 | 40 B | 0.100 ms (m) | by producer evidence: producers whose values the clamp never changed: 1 of 1 producer programs (section 12) |
| send lists | 2 | 4 | 2.0 | 390.62 KiB | not timed | by a placement: areas of classes 1 to 3 are not sent: 99% of sent bytes belong to such areas |
| full waits added | 2 | 2 | 1.0 | 0 B | not timed | by the hazard verdicts: the redundant ones (section 11): 2 of ours judged redundant |
| full waits of ours (Barrier records) | 2 | 2 | 1.0 | - | not timed | by the hazard verdicts (section 11) |
| commands of ours (Command records) | 2 | 2 | 1.0 | - | see the kinds above | with the work they belong to |

Which of ours can go is the last column: by a placement (sends, compares and alias copies for areas of classes 1 to 3), by the hazard verdicts (redundant waits and transitions), by producer evidence (clamps), by assets arriving on time (stand-ins). Prelude uploads are the floor.

## 1. Sessions and coverage

**The sessions this report rests on**

*Built from: each file's header and Frame records; session.toml beside it for the spot and scene.*

| Session | Build | Console profile | Build kind | Spot | Scene | Frames (m) | Load / play / cutscene (d) | Records (m) | Dropped by a full queue (m) | Skipped (unknown to this reader) (m) | Cut-short tail (m) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| re-memory.vre | abababababababababababababababab | larger console | diagnostics | spot one | day | 10 | 2 / 8 / 0 | 62 | 0 | 0 | none |
| re-frames.vre | abababababababababababababababab | larger console | diagnostics | spot two | - | 4 | 0 / 4 / 0 | 61 | 5 | 0 | none |

11 keys were seen; 1 of them in every session. A key is trusted by default when it is seen in each of at least four sessions covering two world spots, one interior, one cutscene and one loading transition.

## 2. The memory map

**Every area**

*Built from: Chunk, ChunkEnd, Map, ResourceDesc; 2 sessions.*

| Area | Who allocates it (entry) | Kind | Size class | Instances (m) | Address span, all instances (m) | Own bytes, all instances (d) | Largest instance (m) | Median lifetime, frames (m) | Never ended (m) | Inside another chunk (m) | Ranges pages are mapped into (m) | Asked write-combined (m) | Remaps after creation (m) | Most common resource (dimension, format) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0000000000000011 (streamed textures) | committed | 0x3 | 33 | 2 | 8.06 GiB | 8.06 GiB | 8.00 GiB | - | 2 | 0 | 0 | 0 | 0 | 3, 67 |
| 0000000000000033 | virtual alloc | 0x3000 | 32 | 1 | 4.00 GiB | 0 B | 4.00 GiB | - | 1 | 0 | 1 | 1 | 3 | - |
| 0000000000000022 | heap | 0x3 | 31 | 1 | 2.00 GiB | 2.00 GiB | 2.00 GiB | - | 1 | 0 | 0 | 0 | 0 | - |
| 0000000000000077 | virtual alloc | 0x3000 | 31 | 1 | 2.00 GiB | 2.00 GiB | 2.00 GiB | 4 | 0 | 0 | 0 | 0 | 0 | - |
| 0000000000000044 | committed | 0x3 | 30 | 1 | 1.00 GiB | 1.00 GiB | 1.00 GiB | - | 1 | 0 | 0 | 0 | 0 | - |
| 0000000000000055 | committed | 0x3 | 30 | 1 | 1.00 GiB | 1.00 GiB | 1.00 GiB | - | 1 | 0 | 0 | 0 | 0 | - |
| 0000000000000066 | placed | 0x3 | 30 | 1 | 1.00 GiB | 0 B | 1.00 GiB | - | 1 | 1 | 0 | 0 | 0 | - |
| 8952144c089976d9 (asked as type 0x2000, protection 0x4) | virtual alloc | 0x2000 | 30 | 1 | 1.00 GiB | 0 B | 1.00 GiB | - | 1 | 0 | 1 | 0 | 1 | - |
| adc50c36a9a0841f (asked as type 0x3000, protection 0x404) | virtual alloc | 0x3000 | 24 | 1 | 16.00 MiB | 16.00 MiB | 16.00 MiB | - | 1 | 0 | 0 | 1 | 0 | - |
| 4031e7aff1f892cd (the layer's, for a placed view: 2D texture, format 71, flags 0x0) | placed | 0x3 | 20 | 1 | 1.00 MiB | 0 B | 1.00 MiB | - | 1 | 1 | 0 | 0 | 0 | 3, 71 |
| 92217b495eaf832a (the layer's, for a placed view: 2D texture, format 10, flags 0x4) | placed | 0x3 | 20 | 1 | 1.00 MiB | 0 B | 1.00 MiB | - | 1 | 1 | 0 | 0 | 0 | 3, 10 |

The address span is the lengths of every instance's range over every session, summed: instances of one key overlap in time and in address, lie inside other chunks and show pages that are other chunks', so it is not memory. Own bytes are what the instances hold themselves (the memory ledger says how they are counted), also summed over every instance and session: a size of the allocations made, not of what is held at one time. An instance pages are mapped into (or into a chunk inside it) is a range that shows pages: it holds none of its own.

**Areas keyed by what they are**

*Built from: Chunk, ResourceDesc (the allocation type, flags and protection of a virtual allocation; the dimension, format and flags of a resource the layer made for a placed view; the outermost chunk each lies in).*

| Area | Keyed by | The key its chunks shared before | Lies in (the outermost chunk's area) | Instances (m) | Class (d) |
|---|---|---|---|---|---|
| 4031e7aff1f892cd (the layer's, for a placed view: 2D texture, format 71, flags 0x0) | what the title's view says the resource is; made by the layer at the view's first use, on no allocation call of the title's | 0000000000000000 (no title frame) | 8952144c089976d9 (asked as type 0x2000, protection 0x4) | 1 | 1 (card-only) |
| 92217b495eaf832a (the layer's, for a placed view: 2D texture, format 10, flags 0x4) | what the title's view says the resource is; made by the layer at the view's first use, on no allocation call of the title's | 0000000000000000 (no title frame) | 8952144c089976d9 (asked as type 0x2000, protection 0x4) | 1 | 5 (not read by the card) |
| 8952144c089976d9 (asked as type 0x2000, protection 0x4) | the chain of title offsets and what the title asked for | d9f5a9ffacb2519d | - | 1 | 5 (not read by the card) |
| adc50c36a9a0841f (asked as type 0x3000, protection 0x404) | the chain of title offsets and what the title asked for | d9f5a9ffacb2519d | - | 1 | 5 (not read by the card) |

A chain of title offsets names an allocation call. Where it cannot tell uses apart, the key is made from what the area is instead, so each use is an area with a class of its own. A resource the layer makes for a view the title placed at an address has no allocation call (the layer makes it at the view's first use): it is keyed by its dimension, format and flags and by the area of the outermost chunk its address lies in. A virtual allocation is keyed by its chain and by the allocation type, flags and page protection the title asked for: one call site that reserves ranges and commits blocks is one area for each. In a recording made before the recorder ended them, a resource of the layer's is never ended: it goes on naming its address after the title has put other memory there, and the time of buffer mechanisms (asking, guarding, refresh copies) counted for it is of refreshes of buffer copies whose span covers its bytes.

**How deep a chain a key needs**

*Built from: Chunk (the chain of title offsets behind each key, at the run's VICTORY_RE_CHAIN_DEPTH).*

| Area | Chain length (m) | Keys sharing its chain cut to depth 1 (d) | Depth 2 (d) | Depth 3 (d) | Depth 4 (d) | Depth 5 (d) | Shallowest depth that still separates it (d) |
|---|---|---|---|---|---|---|---|
| 0000000000000033 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| 0000000000000077 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| 8952144c089976d9 (asked as type 0x2000, protection 0x4) | 2 | 2 | 2 | 2 | 2 | 2 | 2 |
| adc50c36a9a0841f (asked as type 0x3000, protection 0x404) | 2 | 2 | 2 | 2 | 2 | 2 | 2 |
| 0000000000000022 | 2 | 1 | 1 | 1 | 1 | 1 | 1 |
| 0000000000000011 (streamed textures) | 2 | 1 | 1 | 1 | 1 | 1 | 1 |
| 0000000000000044 | 3 | 2 | 2 | 1 | 1 | 1 | 3 |
| 0000000000000055 | 3 | 2 | 2 | 1 | 1 | 1 | 3 |
| 0000000000000066 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |

## 3. What should live on the card

**Each area's class**

*Built from: the classifier over Chunk, View, Access, Map, ReadFault, AccessSample; 2 sessions.*

| Area | Class (d) | What decided it (m) | What would have to be true for a stronger class | Sessions that hold it (m) | Sessions agree alone (d) |
|---|---|---|---|---|---|
| 0000000000000011 (streamed textures) | 1 (card-only) | the card reads it (1000000 bytes asked, 400000 sent, 2 views) | no card read and no view of it (then: not read by the card) | 2 | yes |
| 0000000000000066 | 1 (card-only) | the card reads it (0 bytes asked, 0 sent, 1 views) | no card read and no view of it (then: not read by the card) | 1 | yes |
| 4031e7aff1f892cd (the layer's, for a placed view: 2D texture, format 71, flags 0x0) | 1 (card-only) | the card reads it (0 bytes asked, 0 sent, 1 views) | no card read and no view of it (then: not read by the card) | 1 | yes |
| 0000000000000022 | 2 (CPU writes, card reads) | the card reads it (1600000 bytes asked, 400000 sent, 0 views); the processor wrote it after creation (400000 bytes, 0 write faults, 40 store samples) | no processor write after the frame of creation (then: card-only) | 1 | yes |
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | the card reads it (0 bytes asked, 0 sent, 1 views); shaders declared 8192 bytes of writes; the processor read it (1 read faults, 0 load samples, 1 sites) | no shader write and no processor read (then: card-only) | 1 | yes |
| 0000000000000033 | 5 (not read by the card) | pages were mapped into it after creation (3 calls) | nothing stronger: it need not be on the card | 1 | yes |
| 0000000000000077 | 5 (not read by the card) | nothing rules it out: the card was not seen to read it | nothing stronger: it need not be on the card | 1 | yes |
| 8952144c089976d9 (asked as type 0x2000, protection 0x4) | 5 (not read by the card) | pages were mapped into it after creation (1 calls); but the card uses it through other areas (areas inside its chunks, or ranges that show its pages), which is where the layer records the access: no placement follows from this class | nothing stronger: it need not be on the card | 1 | yes |
| adc50c36a9a0841f (asked as type 0x3000, protection 0x404) | 5 (not read by the card) | nothing rules it out: the card was not seen to read it | nothing stronger: it need not be on the card | 1 | yes |
| 92217b495eaf832a (the layer's, for a placed view: 2D texture, format 10, flags 0x4) | 5 (not read by the card) | nothing rules it out: the card was not seen to read it | nothing stronger: it need not be on the card | 1 | yes |
| 0000000000000055 | 6 (mixed) | the card reads it (0 bytes asked, 10000 sent, 0 views); the processor wrote it after creation (10000 bytes, 0 write faults, 0 store samples); the processor read it (1 read faults, 0 load samples, 1 sites) | no processor read (then: CPU writes, card reads), or no processor write (then: class 4) | 1 | yes |

**Keys the read watch could not confirm**

*Built from: ReadUnconfirmed (a read-watch session, VICTORY_RE_READ): code outside the title's image touched the key's memory, so its chunk was given back unwatched.*

| Area | Class (d) | Chunks given back (m) | Sessions (m) | First frame (m) | What that leaves open |
|---|---|---|---|---|---|
| 0000000000000011 (streamed textures) | 1 (card-only) | 1 | 1 | 3 | its class rests on no processor read being seen, and the watch did not look: a session with VICTORY_RE_READ_FORCE=1 on this key, or a perf mem join, confirms it |

## 4. What the card could do that the processor does now

Copied from the card's memory into PC memory over the link: 384 B a frame (m), over the 8 frames of the sessions whose recorder counted it (1 of them; ReadBack records of the kind link back). The card-side alternative: a deferred read-back (class 4), only when the title reads.

**Bytes the processor handles a frame, by mechanism**

*Built from: Access, Texture (detiled), OwnWork (compares, clamps) over the 12 in-world frames (1000 draws or more; of 14 Frame records).*

| Mechanism | Bytes a frame (m) | The card-side alternative in the tree |
|---|---|---|
| copied from title memory into our CPU-side copies (refresh) | 81.38 KiB | none yet: a placement (classes 1 to 3) removes the copy |
| sent to card copies | 65.92 KiB | none yet: a placement writes them into card memory once |
| handed back from copies in the card's memory: the declared span the card compares (not link bytes: only the pieces it flags are fetched, and no record counts them) | 512 B | a deferred read-back (class 4): only when the title reads |
| landed from copies in PC memory: the declared span looked through (a relay landing), or the bytes that differed (a landing in step) | 512 B | a deferred read-back (class 4): only when the title reads |
| detiled on the processor | 5.33 KiB | VICTORY_GPU_DETILE: the detile runs as dispatches on the card |
| indirect arguments clamped (passes, not bytes) | 0.2 passes | the clamp is already a card pass; producer evidence removes it (section 12) |

The framelog's texture_ms (detile and hashing) is 5.000 ms a frame: its 2 in-world windows (1000 draws a frame or more; of 3 rows), each weighed by its frames.

## 5. Processor load by area

**Discovery against bytes moved, by area**

*Built from: Access over the 12 in-world frames (1000 draws or more; of 14 Frame records); ranked by discovery time per byte actually moved.*

| Area | Class (d) | Askings a frame (m) | Bytes asked a frame (m) | Bytes copied a frame (m) | Copied over asked (the filter's ratio) (d) | Guard blocks a frame (m) | Bytes sent a frame (m) | Span handed back from card copies a frame (m) | Discovery time a frame (m) | All mechanisms a frame (d) | Discovery nanoseconds per byte moved (d) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 0000000000000022 | 2 (CPU writes, card reads) | 0.33 | 130.21 KiB | 32.55 KiB | 0.25 | 0.00 | 32.55 KiB | 0 B | 0.333 ms | 0.500 ms | 5.00 |
| 0000000000000011 (streamed textures) | 1 (card-only) | 0.17 | 81.38 KiB | 48.83 KiB | 0.60 | 0.08 | 32.55 KiB | 0 B | 0.250 ms | 0.323 ms | 3.00 |
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | 0.00 | 0 B | 0 B | n/a | 0.00 | 0 B | 512 B | 0.000 ms | 0.050 ms | nothing moved |
| 0000000000000055 | 6 (mixed) | 0.00 | 0 B | 0 B | n/a | 0.00 | 833 B | 0 B | 0.000 ms | 0.008 ms | 0.00 |

## 6. The title's own frame thread

Thread 7: the sampled thread with the most samples whose innermost frame is in the title's code. Processor time in the profile's window: 900 ms (m). Samples: 1000 (m). In a system call under our code (a fence wait, a fault of ours): 300 samples, 30.0% (d). Read-watch faults recorded in these sessions: 2 (m).

**Its top frames**

*Built from: the sampling profiler's stacks (VICTORY_PROFILE), innermost frame, as module+offset.*

| Frame | Samples (m) | Share of the thread (d) |
|---|---|---|
| title+0x1234 | 600 | 0.60 |
| ntdll+0x50 | 300 | 0.30 |
| victory+0x3000 | 100 | 0.10 |

## 7. Card memory: the bill for each placement

**Bytes on the card by class: today's placement and the recommended one**

*Built from: the memory ledger (HostCopy, Chunk) and the classifier.*

| Class (d) | Areas (m) | On the card today (m) | On the card as recommended (d) | Difference (d) |
|---|---|---|---|---|
| 0 (unknown) | 1 | 1.50 GiB | 1.50 GiB | 0 B |
| 1 (card-only) | 2 | 11.00 GiB | 9.00 GiB | -2.00 GiB |
| 2 (CPU writes, card reads) | 1 | 2.00 GiB | 2.00 GiB | 0 B |
| 4 (shader writes or card reads, CPU reads at few sites) | 1 | 1.00 GiB | 1.00 GiB | 0 B |
| 5 (not read by the card) | 1 | 4.00 GiB | 0 B | -4.00 GiB |
| 6 (mixed) | 1 | 1.00 GiB | 1.00 GiB | 0 B |

**Against each card**

*Built from: the memory ledger; budgets as section "The memory ledger" states them (the framelog's VRAM columns where given).*

| View | Budget | Today (m) | Over or under today (d) | As recommended (d) | Over or under as recommended (d) | Areas that do not fit today (d) |
|---|---|---|---|---|---|---|
| 32 GB card | 30.00 GiB (m) | 20.50 GiB | 9.50 GiB under | 14.50 GiB | 15.50 GiB under | 0 |
| 16 GB card | 16.00 GiB (d) | 20.50 GiB | 4.50 GiB over | 14.50 GiB | 1.50 GiB under | 2 |

The framelog's own columns: vram_used_mb at most 20992, vram_budget_mb 30720 (the driver's figures, 3 rows).

**Areas that hold card memory but were never read by the card**

*Built from: HostCopy (card places), and the absence of any Access card read or View for the key.*

| Area | Class (d) | Card memory (m) |
|---|---|---|
| 0000000000000033 | 5 (not read by the card) | 4.00 GiB |

## 8. Assets: storage to screen

**Delays from storage to screen**

*Built from: Storage (per request) and Texture (per chunk, the first of each event); 1 textures.*

| Hop | Seen (m) | Median (m) | 95th percentile (m) | Longest (m) |
|---|---|---|---|---|
| storage request submitted to finished | 1 | 8.000 ms | 8.000 ms | 8.000 ms |
| storage finished to slot due | 1 | 1.000 ms | 1.000 ms | 1.000 ms |
| slot due to detiled | 1 | 12.000 ms | 12.000 ms | 12.000 ms |
| detiled to uploaded | 1 | 3.000 ms | 3.000 ms | 3.000 ms |
| uploaded to shown | 1 | 15.000 ms | 15.000 ms | 15.000 ms |
| slot due to shown (the whole way on our side) | 1 | 30.000 ms | 30.000 ms | 30.000 ms |

The worst hop by its 95th percentile: uploaded to shown (15.000 ms).

**Stand-ins by cause**

*Built from: StandIn (one for each slot that stopped showing the grey stand-in: the cause it had at its end and for how long it had shown it); 5 stand-ins.*

| Cause | What it says of the slot | Ended (m) | Median shown (m) | 95th percentile (m) | Longest (m) |
|---|---|---|---|---|---|
| queued | a placed texture's view, written and not looked at by the texture pass since | 3 | 120.000 ms | 2000.000 ms | 2000.000 ms |
| unmapped | none of its memory was mapped (not streamed in yet) | 1 | 6500.000 ms | 6500.000 ms | 6500.000 ms |
| cause 40 | a cause of a later recorder | 1 | 16.000 ms | 16.000 ms | 16.000 ms |

## 9. Read-backs

**Areas shaders write and the processor reads**

*Built from: ReadBack, Access (shader writes, the span handed back, the fetch and landing time), ReadFault and AccessSample (who reads); over the 12 in-world frames (1000 draws or more; of 14 Frame records).*

| Area | Class (d) | Read-backs (m) | Span handed back a frame, relay (m) | Bytes merged a frame, in step (m) | Bytes over the link a frame (m) | Ranges landed (m) | Relay / texture back / sync (m) | Shader writes declared a frame (m) | Fetch and landing time a frame (m) | Reading sites (m) | Median time from landing to the first read (m) | Seen consumed (m) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0000000000000044 | 4 (shader writes or card reads, CPU reads at few sites) | 2 | 512 B | 0 B | 384 B | 3 | 2 / 0 / 0 | 682 B | 0.050 ms | 1 | 2.000 ms | yes |

A relay landing hands back the span the submissions declared for shader writes: a copy in the card's memory is compared there, and only the pieces the compare flags cross the link; a copy in PC memory is looked through where it is. The span is what was compared, an upper bound on what a landing can change, and not link traffic. The bytes over the link are what the layer copied from the card's memory into PC memory for the area (ReadBack records of the kind link back), over the frames of the sessions whose recorder counted them; "not recorded" where none did. A landing in step with its submission records the bytes that differed and were put into title memory.

## 10. The frame's structure

2 recorded frames in 1 sessions. 2 of them have the first recorded frame's passes in the same order (d): the structure is stable across what was recorded.

**Passes of the first recorded frame, in order**

*Built from: Pass, Command.*

| Order | Pass name | Queue | Commands (m) | Programs it runs, all frames (m) | Recorded frames it is in (m) |
|---|---|---|---|---|---|
| 0 | 000000000000a1a1 | 0 | 3 | 2 | 2 |
| 1 | 000000000000b2b2 | 0 | 2 | 1 | 2 |

## 11. Barriers and waits

**Barriers by pass**

*Built from: Barrier (2 recorded frames); needed and redundant from the hazard interpreter where it ran.*

| Pass | Title barriers (m) | Ours (m) | Title: needed / redundant (d) | Ours: needed / redundant (d) | A hazard that makes one needed |
|---|---|---|---|---|---|
| 000000000000a1a1 | 2 | 0 | not judged | not judged | - |
| 000000000000b2b2 | 0 | 2 | 0 / 0 | 0 / 2 | none: nothing before it writes what the draw reads |

## 12. Indirect arguments

**Per producer program**

*Built from: IndirectArgs.*

| Producer program | Executions (m) | Ran with a host pipeline (m) | Always ran so (d) | Producer not found (m) | Clamp result known (m) | Clamp changed a value (m) | The clamp can go (d) |
|---|---|---|---|---|---|---|---|
| 0000000000000d15 | 2 | 2 | yes | 0 | 2 | 0 | yes on this evidence: never changed |

## 13. Overlap and dead work

**Dispatch runs that could run beside the draws around them**

*Built from: the hazard interpreter over Command and Touch (2 recorded frames).*

**Absent.** the interpreter found no run of dispatches that shares no resource with the draws around it

**Work nothing reads**

*Built from: the hazard interpreter over Command and Touch.*

**Absent.** the interpreter found no command whose every written range is never read

## 14. Contradictions

**Accesses the table did not predict**

*Built from: Contradiction (check mode, VICTORY_RE_TABLE); the table lists 7 keys of build abababababababababababababababab.*

| Area | The table's class | Rule broken | Times (m) | First frame (m) | Detail of the first |
|---|---|---|---|---|---|
| 0000000000000011 (streamed textures) | 1 (card-only) | 2: the processor read it | 1 | 2 | 4096 |

## 15. Totals and ranked recommendations

**Each candidate change and what it moves**

*Built from: the memory ledger, the processor ledger, the GPU ledger, Access sums (over the 12 in-world frames (1000 draws or more; of 14 Frame records)), the classifier; steps that make no resource worse first, then those that grow one; each group by what it frees.*

| Rank | Change | Card memory freed (d) | PC memory freed (d) | Processor time removed a frame (d) | Card work of ours removed | Link bytes a frame, to the card (d) | Link bytes a frame, back (d) | Span no longer handed back a frame (d) | Evidence (m) | Still unproved | Makes worse (d) | Freed: its shares of what all candidate steps free, summed over the four resources (d) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | place area 0000000000000011 (streamed textures) as class 1 (card-only) | 2.00 GiB | 16.00 GiB | 0.323 ms | its sends, compares and alias copies | 32.55 KiB | 0 B | 0 B | 2 instances, 2 chunk-frames, 2 of 2 sessions | a read-watch on this key (no fault or sample names it); seen in 2 of the 4 sessions a trusted key asks for | nothing | 2.45 |
| 2 | place area 0000000000000022 as class 2 (CPU writes, card reads) | 0 B | 5.00 GiB | 0.500 ms | its sends, compares and alias copies | 0 B | 0 B | 0 B | 1 instances, 4 chunk-frames, 1 of 2 sessions | seen in 1 of the 4 sessions a trusted key asks for | nothing | 0.83 |
| 3 | place area 0000000000000033 as class 5 (not read by the card) | 4.00 GiB | 0 B | 0.000 ms | its card copy and the sends that fill it | 0 B | 0 B | 0 B | 1 instances, 0 chunk-frames, 1 of 2 sessions | a read-watch on this key (no fault or sample names it); seen in 1 of the 4 sessions a trusted key asks for | nothing | 0.67 |
| 4 | place area 0000000000000044 as class 4 (shader writes or card reads, CPU reads at few sites) | 0 B | 1.00 GiB | 0.000 ms | its sends and compares | 0 B | 0 B | 0 B | 1 instances, 2 chunk-frames, 1 of 2 sessions | seen in 1 of the 4 sessions a trusted key asks for | nothing | 0.05 |
| 5 | drop our redundant waits and transitions in pass 000000000000b2b2 | 0 B | 0 B | 0.000 ms | 2 waits and transitions of ours | 0 B | 0 B | 0 B | the hazard interpreter over 2 recorded frames | the replay proof (--prune-check) on a captured frame | nothing | 0.00 |
| 6 | drop the clamps for producer program 0000000000000d15 | 0 B | 0 B | 0.000 ms | 2 clamp passes | 0 B | 0 B | 0 B | 2 executions, the clamp changed no value in 2 | that the producer's values are bounded in every scene | nothing | 0.00 |

A negative figure is a resource the step grows (a placement moves an area's own bytes from PC memory onto the card). It is named under "Makes worse", it adds nothing to the step's score, and a step that grows any resource is ranked after every step that grows none: a gain in one resource never offsets a loss in another.

**Not candidates: placements the card cannot hold**

*Built from: the memory ledger's targets against the card's size (--card-gb, else the framelog's vram_budget_mb, else the larger nominal card).*

**Absent.** none: no placement alone grows card memory past the card's size

Totals over every step: card memory 6.00 GiB, PC memory 22.00 GiB, processor time 0.823 ms a frame, link bytes 32.55 KiB to the card a frame (of 65.92 KiB today), and 0 B a frame of span no longer handed back for comparing (of 512 B today; a span, not link bytes: section 9). Link bytes back: 0 B a frame (of 384 B today). These are quantities the records support: bytes, counts, card memory. Nothing here predicts a frame rate.

## 16. Open questions for the static pass

**Offsets to look at next**

*Built from: ReadFault and AccessSample (sites), Chunk (chains), the classifier's reasons.*

| Image offset | About area | Seen (m) | The question the trace could not answer |
|---|---|---|---|
| +0x5200 | 0000000000000022 | 40 | does this write go through a pointer that could be card memory (write-only, no read-modify-write)? |
| +0x5000 | 0000000000000044 | 1 | does this read need the bytes this frame, or can it wait for a deferred read-back? |
| +0x5100 | 0000000000000055 | 1 | is this read on a path the title really takes each frame, and does it need the bytes the card also reads? |
| +0x4000 | 0000000000000055 | 1 | the allocation's caller: the area is mixed (the card reads it (0 bytes asked, 10000 sent, 0 views); the processor wrote it after creation (10000 bytes, 0 write faults, 0 store samples); the processor read it (1 read faults, 0 load samples, 1 sites)); is it one structure, or several that could be split? |
