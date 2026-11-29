# Pipelines from pieces (port from VIctory-RTX3090)

The title makes most of its pipelines through two device methods this tree did not implement: `0x1c8` (graphics) and
`0x218` (compute). Each method gets about 8,000 calls during loading. Each call names loose precompiled pieces (a
packet, a state piece, code and metadata per stage), not a container. This tree answered `E_NOTIMPL`, and the title
went without those pipelines: that is a share of the missing geometry and effects. Kemerd's port in VIctory-RTX3090
builds a container of ours from the pieces (VPCS) and translates it like any other.

The port plan with its evidence is the scratch `PIECES-PORT-PLAN.md`; this page is what landed.

## Switches (all off by default)
| Switch | What | Notes |
|---|---|---|
| `VICTORY_PIPELINE_PIECES=1` | make pipelines from pieces | **graphics only** unless the next switch says otherwise |
| `VICTORY_PIPELINE_PIECES_ONLY=graphics\|compute\|all` | which kinds | unset or anything else: graphics. RTX3090 makes both by default; compute pieces gave a grey world there |
| `VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1` | refuse a pipeline whose stage does not translate, so the title falls back | stages in `pieces-untranslated.bin` (hashes only, beside the library) are refused at once; a stage new to the run is translated at creation, on a side thread, 10 s at most |
| `VICTORY_HEAP_VIEW=1` | views a program from pieces takes from the resource heap | `1` only (RTX3090 took `=0` as on); in the shader cache's key |

`pieces-untranslated.bin` is filled whenever `VICTORY_PIPELINE_PIECES=1` (RTX3090: only while refusing). The shader
cache keeps no failures, so a first refusing run would otherwise translate every new stage while the title waits, and
about half of them fail. Run once without refusing first: the workers translate side by side and fill the list.

With `VICTORY_PIPELINE_PIECES` unset, both methods answer as before (a test says so), `Shader::is` is plain hash
equality, the book index is not started, and nothing is written beside the library. The translator's own identity
changes with these commits, so the first run after them translates its shaders once, cold.

## What landed (one commit each, RTX3090 hash in the message)
- #28, steps 1-6:
  - `807966e7` base;
  - `57303f01` gates;
  - `1a8500b7` compute marker (its `selects_by_number` duplicates this tree's `selects_on_mask_data`);
  - `d06b7abb` pieces paths only (the untranslated list, `note_unbuilt` at the four drop sites);
  - `ed6c08f4` translate at creation, **on a side thread here**. On the title's thread, a panic would end the
    process, and a stack overflow under Wine would hang the loader;
  - `23a7cc9b` `_ONLY`, with graphics as the default.
- #29, steps 7-10:
  - `84f0ab41` program hashes, so this tree's hash lists match a pipeline from pieces. The lists covered: leave-out,
    water light, scene inputs with the head blend-shape map, bakes, 1440p frontend viewport, hudless composite,
    CULL, defrag, skip list;
  - `c5a40cbd` heap views, without `s_bfm_b64`;
  - `0549d44c` pixel inputs and VCC on entry, keeping `POPS_SEED`;
  - eleboucher's `291f4593`, `341c9ff8`, `35dee2a3`, `053f3837`, `30f20892`, `da1c64a7` and `9612135a`.
- Step 11: a counter line (below) and a warning when compute is asked for.

## Not taken, and why
- **Three RTX3090 translator changes that also change the title's own shaders.** These go on a separate track, each
  measured on a stock corpus before it lands:
  - `6d9c88a6` (partial-channel stores; its `s_pack_ll` duplicates `bf6097a4`);
  - `e0a55533` (P0 beside interpolation);
  - the `s_bfm_b64` hunk of `c5a40cbd`.
- `2f8e8b9b`, the 32:9 composite by shape. It needs RTX3090's wide output, which this tree does not have. Without it,
  the hudless composite matches a pipeline from pieces only once the book knows its program.
- `1fd689a3` (a .ps1 launcher), and the parallel-submit half of `d06b7abb`. The submit package has its own plan.

## Before compute pieces are worth trying
The following still go by the title's own containers, and miss compute pipelines from pieces. `_ONLY=compute|all`
warns at start until each is done.
- the ray-tracing builder's all-or-none group: `of_builder` reads DXIL parts only;
- the dead ray-tracing passes left out by name: `dead_rt_kind` reads container text. They need `known::NAMES`;
- two translator lists keyed by the container's hash (`emit::with_program`): `FACE_PROGRAMS`, the shared-memory
  exemption cutscene faces need, and `WIDE_SKIP_DEFAULT`, the reflections' wave form. The stock name must also go
  into the shader cache's key, or a run whose book has learnt the program would be served the other translation.

## Tester recipe (one switch per measurement, `FRAMES=1 scripts/linux/play.sh`)
1. **A, off.** Keep the default `VICTORY_PIPELINE_BOOK=1`, so the book fills; the hash lists need it. Note:
   - the frame line's `dropped N without a host pipeline (M being made)`;
   - fps p50/p95;
   - the count of `a pipeline creation method that is not implemented` (logged at calls 1-4 and at powers of two).
2. **B, on:** `VICTORY_PIPELINE_PIECES=1`. The workers translate the stages and fill the list; a stage that fails
   drops its draws in this run. Send:
   - the `pipelines from pieces:` lines (made, refused by reason, totals);
   - each `a pipeline is not made from its pieces: <reason>`;
   - the `a pipeline from pieces has no host pipeline` lines;
   - the size of `pieces-untranslated.bin`, 32 bytes a stage. It is in the `pipelines` folder beside the shader
     cache, in the Proton prefix: `find <prefix> -name pieces-untranslated.bin -exec stat -c %s {} +`;
   - the frame line's dropped count, fps, and the loading time.
3. **C, refusing:** `VICTORY_PIPELINE_PIECES=1 VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1`. The stages that
   failed in B are refused at once, and the title falls back to its own pipelines. Send the same as for B. In
   particular: fewer `has no host pipeline` lines, and a loading time near B's.
4. **Picture:** the same scenes in A and C. Expect more geometry or effects, and no grey world. With frame generation,
   check that the interface is still kept apart.
5. Expect fps to fall, not rise: more is drawn. Pieces are about what is missing from the picture, not speed.

## Open (from the plan)
- Is it true on GFX10 that "the console writes zero to unmasked channels"? That decides whether `6d9c88a6` is a
  general fix.
- Does the hudless composite reach DLSS when the book lacks its program? Unmeasured.
- What share of the calls each reason refuses on this translator? The counter line answers that.
- The fps cost on NVIDIA + Proton with graphics pieces on. Unmeasured anywhere.
