# Plan: the card's time after session E (written before code, 2026-12-01, main at `e80036f8`)

Read in code only. Nothing here touches `crates/victory-shader/src` or `crates/victory-gpu/src/shader_cache.rs`, so
none of it needs a new translation or a new preload. Each code step is a new exe.

Session E, on the RTX 5090 eGPU:
- **`gputiming`:** 27.9 ms of commands a frame. Alias copies are 7.05 ms of it (79.8 a frame).
- **The frame:** 43-44 ms with `card_idle` about 0.7 ms and `sm` 90-95 %.

## 1. The alias copies
**What makes one** (`resource.rs:1557-1667` `TARGETS_AT`/`alias_of`, `texture.rs:205-409` `alias`):
- The title writes a texture the host renders to or writes as unordered access: a target or UAV, in `TARGETS_AT` by
  its address. It then places a view at the same address in another format. Its known use (`resource.rs:1567-1577`):
  - light packed as R9G9B9E5 into R32_UINT textures by compute;
  - sampled through R9G9B9E5 views: the sky, the sky and light probes, the bounced light, the screen probes' atlas
    (4 levels), the sky light cache (6 layers), cloud and sky volumes.
- On the host they are two textures. `alias` copies every level and layer texture → buffer → texture
  (`texture.rs:382-398`), with three buffer transitions and a transition of the source each way (`:341-351`,
  `:403-407`).
- Only same-size, same-levels, same-layers pairs with texels of one width qualify, not depth
  (`resource.rs:1633-1642`). Footprints must match (`texture.rs:300-307`), and at most 54 parts (`:219`).
- Switch: `VICTORY_ALIAS_COPY=0` none, `=1` one level and one layer only.

**Why 80 a frame:**
- A copy is recorded at the first read of the view in each host list (`list.first_use`, `host.rs:8500`;
  `texture.rs:338-354`), and again after any other use of the source in that list. Callers are `draw.rs:6368` (every
  SRV bind) and `external.rs:32`.
- So one view read by N lists in a frame is copied N times even when nothing wrote the source between them.
- Skipping copies across lists is not safe as the code stands. Lists are recorded when the title records them, not
  in the order they run, so a "copied since the last write" mark would need the submission order. That is why it is
  per list.

**The fix candidate: one texture, two formats (relaxed format casting):**
- Make the written texture (R32_UINT and its known partners) with a castable format list naming the view's format.
  The placed view's SRV is then made on that texture in R9G9B9E5, with no second texture and no copy.
- **D3D12:** `OPTIONS12.RelaxedFormatCastingSupported`, through `ID3D12Device10::CreateCommittedResource3`,
  `CreatePlacedResource2` and `CreateReservedResource2`, which take `pCastableFormats`. The `windows` crate 0.62.2
  in `Cargo.lock` has `ID3D12Device10`.
- **What the tree does today:** no castable list anywhere (searched `CastableFormats`, `CreateCommittedResource3`,
  `ID3D12Device10`). Typeless formats are used for depth and buffers only. The title's own `create_committed3`
  ignores its castable list (`resource.rs:4056-4079`, back buffers only).
- **The support check exists already:** `casting_support()` (`resource.rs:723-754`) logs once
  `host format casting fully_typed=… relaxed=…`, at the first view in another format (`note_cast`). Whether
  vkd3d-proton reports `relaxed=true` on the owner's PC is **not known from the tree**. A grep of session E's logs
  answers it (step 2a).
- **Places to change:**
  1. The texture creation paths for host-written textures:
     - committed (`resource.rs:3745`);
     - reserved (`resource.rs:3732`);
     - the block pool (`pool.rs:1036`, `1190`);
     - target aliasing (`alias_rt.rs:275`).

     Each needs the Device10 call and a castable list for formats in a small pair table (R32_UINT ⇄
     R9G9B9E5_SHAREDEXP first; others only as step 2 finds them).
  2. The placed view's descriptor: an SRV on the source's host resource in the view's format, where `alias_of`
     finds one.
  3. `alias()` returns early for such views. It keeps the copy as the fallback: no support, a pair not in the
     table, or a draw that writes the source while it reads the view (UAV and SRV of one resource at once is not
     legal, and the copy now separates them).
  4. State: the view's reads need the source in a shader-resource state. Today the copy's transitions give it;
     instead `list::ensure_state` on the source before the read, and back after.

**What the copy guards against, and the risks:**
- **States and hazards:** above; the fallback keeps them.
- **Layouts:** the `*3`/`*2` calls take an initial barrier layout, not a state, and the layer uses legacy states
  everywhere. Mixing is allowed only within D3D12's interop rules; **to check**, first with a GPU test on Windows
  CI (WARP supports both).
- **Compression:** a castable list may cost the texture's colour compression on NVIDIA, so its own writes may slow.
  Only the pair table's textures get one.
- **Vulkan side:** E5B9G9R9 and R32_UINT are in Vulkan's 32-bit compatibility class, so a mutable-format image may
  hold both. Whether vkd3d-proton allows the R9G9B9E5 sampled view on an image that also has storage usage is **to
  check**.
- **The saving may be under 7 ms.** A note's time runs to the next note (`host.rs:7978-7983`, close `7194-7199`).
  So the 7.05 ms includes the copy's transitions and the source's transition back. A shared texture still needs a
  UAV → SRV transition, a drain of the writer, each time.
- **Size:** about 250-400 lines with tests (pair table, creation variants, descriptor redirect, fallback, a WARP GPU
  test of write-as-R32_UINT, read-as-R9G9B9E5). victory-gpu only.

## 2. Cheaper first steps
**0) The most it can save, one run, no code: `aliascopy0`** (`VICTORY_ALIAS_COPY=0`, `resource.rs:1581-1611`). With
it, no alias copy is made. Those views are filled from title memory as before the copies existed, so the sky and probe
light go stale: the picture is not the point. Its fps against base bounds what the castable-format work (1, about
250-400 lines) can give. Little gain there means 1 waits.

**a) No run, no code: grep session E's logs on the owner's PC** (text only):
- `grep -h "host format casting" <logs>`: whether relaxed casting is offered. If the line is absent, no view in
  another format happened; then a one-line log at device creation (about 5 lines) answers it.
- `grep -h "read from that texture by a copy on the host" <logs> | grep -o 'width=[0-9]* height=[0-9]* parts=[0-9]* written_as=[0-9]* read_as=[0-9]*' | sort | uniq -c`:
  the distinct views and format pairs. The line is logged once per placed view, when its copy buffer is made
  (`texture.rs:317-326`). frames.py does not read it today.
- Together they say whether R32_UINT→R9G9B9E5 (42→67) is the whole story and whether the host can cast.

**b) Diagnostics, about 50 lines plus a report line:** count alias copies per frame by
`(written_as, read_as, width, height, parts)`:
- `crate::copystat`, a map like `COMMANDS_BY_WORK` (`copystat.rs:218-238`);
- printed with the frame line;
- `frames.py` adds "alias copies per frame by pair".
This gives copies against distinct views, and so how many are repeats in later lists. None is counted today
(`copystat.rs` has no alias counter).

## 3. The ~15 ms of card time in no command
**How `gputiming` measures** (`VICTORY_GPU_TIMING`, diagnostics builds):
- A timestamp at each `note` (`host.rs:7978-7983`) and one at `close` (`:7194-7199`). Command i is
  stamp[i+1] − stamp[i] (`slowest`, `host.rs:7152-7177`), summed by `command_key` (`copystat.rs:220-245`).
- Each group of lists is run and waited for on its own (`host.rs:6662-6700`). The late submission is off in this
  mode (`host.rs:3043-3045`). At most 4,096 stamps a list (`host.rs:1635`).

**What it times:** barriers and un-noted commands between two notes, counted to the earlier command. So transitions
inside a list are mostly in.

**What it does not time:**

| Not timed | Recorded? | Measured anywhere? |
|---|---|---|
| A list's start up to its first note (transitions recorded first) | yes | no |
| Preludes (`Prelude`, `host.rs:1497`): the lists that bring textures to the state a list starts in | yes | inside `VICTORY_CARD_SPANS` brackets |
| The sends: the "copies in the card's memory" list from `make_prelude` (`host.rs:5113-5175`), its copies and pairs pass (`send.rs:362-415`), which read the submission's memory in the PC across the link (20 MB a frame, "copied" in the report) | yes | inside card-span brackets; not in gputiming |
| The card compare (`work.check`, `host.rs:5294`; `CARD_COMPARE`, `:5018-5025`): hashes of declared ranges | yes | inside card-span brackets |
| The fetch of what shaders wrote: copy queue or drawing queue (`host.rs:5396-5411`) | yes | outside brackets ("between") |
| `VICTORY_UPLOAD_QUEUE` uploads (`upq.rs`, off by default) | yes | no |
| Present and compose copies | yes | inside brackets (`spans.rs:216-219`) |
| Gaps between lists and submissions, fence signals and waits | n/a | "between brackets" |

**Smallest measurement first, no code: the existing `cardspans` row** (`VICTORY_CARD_SPANS=1`, `host/spans.rs`).
It reports "the card's own stamps per frame: … working inside their brackets X ms, between brackets Y ms". On the
new default, X against `gputiming`'s 27.9 splits the 15 ms:
- in-bracket work gputiming leaves out: preludes, sends, compare, present;
- out-of-bracket work: fetches and uploads outside, and idle.

Session 2 had X = 51.3 ms against gputiming's 40 ms then: about 11 ms in brackets and untimed.

**Then, code, about 80-120 lines (diagnostics):** in timing mode, a timestamp before and after each list of the
group (`host.rs:6662-6700`). The layer's own lists are summed by name: prelude, sends, compare, present, fetch. A
report line "card time by list kind" follows.

**A no-code run for the sends, if they show large:** `VICTORY_UPLOAD_QUEUE=1` (`upq.rs:10-30`). The sends' bytes
cross the link on a copy queue into card memory. The drawing queue then copies them locally. Whether it overlaps the
drawing on this PC is **not known**: it waits on the copy fence (`upq.rs:1-4`).

## Confidence
- What triggers an alias copy, and the per-list repeat: **high** (read line by line).
- That castable formats remove the copy where supported: **medium**. The API is clear. vkd3d-proton's support, the
  layout and state interop, and the compression cost are to check.
- That the saving is the full 7 ms: **low to medium** (transitions stay).
- What `gputiming` does and does not time: **high** for the list structure, **medium** for which untimed part is
  large.
- That `cardspans` splits the 15 ms with no code: **high** that it gives in-bracket against between. **Medium**
  that the split is clean: brackets are per submission, and gputiming changes the run's pacing.
