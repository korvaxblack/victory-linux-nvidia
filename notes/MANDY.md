# mandy (ProjectLeonida/mandy): what to take (read 2026-11-29)

A Windows fork of the runtime, about 252k lines under `d3d12/`, GPL-3.0, switches named `LEONIDA_*`.
- **Base:** trustno1's other line (`b190242`, which is on our main), not foxhound. Its code is ported by hand,
  not merged. Fixes trustno1 also made on foxhound come from our upstream sync instead.
- **Its numbers:** 16-18 fps on an RTX 4060 Ti and a Ryzen 7600X under Windows, about 10.5k draws a frame.
- **Linux:** its launcher for this runtime "has not run on a Linux machine yet" (plain wine, bundled vkd3d-proton,
  no DXVK dxgi or nvapi). It has no Wine-specific performance work, so nothing there is ahead of ours.
- **Its `docs/`** mostly describe its older C++/Vulkan runtime: knowledge, not code to take.

Every claim below was checked in mandy's git or source, or in ours.

## Taken (PR "BC7 dictionary fix; three playtest runs from mandy")
| What | Why | Where |
|---|---|---|
| BC7 dictionary indices read as Microsoft's decoder reads them | mandy checked against the GDK's `BCPack.dll`: 2,101,646 of 2,866,176 blocks of 381 streams came out unlike it before, none after. BC1/3/5/6 were alike already | trustno1 `f9de61c5`, cherry-picked (`crates/victory-formats/src/bcpack.rs`) |
| playtest run `batch1` (`VICTORY_INDIRECT_BATCH=1`) | mandy `db723a4c4`: with 2 (our launcher's value), a batch opened before the culling and tessellation dispatches clamped their arguments before they were written; the sea surface and its tiled resolve went missing for a frame 6 times in 271 frames, none in 441 with 1. Our mode 2 is the same code (its doc names the open question: ways to wait outside the lists' methods). 2 was chosen for speed, so the run gives both the picture and the cost | `scripts/linux/playtest.sh` |
| playtest run `picked` (`VICTORY_PICKED_WRITES=1`) | torn or flashing triangles where a refresh sends older title bytes over what shaders wrote through views they pick (skinning). mandy has it on by default (stage 1); measured "the frame's median -0.02 +-0.75 ms" | same |
| playtest run `rtresolve` (`VICTORY_RT_RESOLVE=1`) | mandy `439766b7a` (after klbf-lab `64ff6a0`): with the ~1,000 resolve passes skipped, foliage in shade, blinds and decks showed magenta blocks and stepped bars; with them run (every ray a miss), "magenta 0.00 per mille in all 316 frames", frames 60-91 ms. Our launcher already sets `VICTORY_BVH_MISS=1` and runs the ray activation, so this is mandy's setup. The first run builds the extra pipelines (seconds a frame for a while) | same |

## Next, in order (each behind a switch, off until a run says otherwise)
1. **Copies at their place left waiting** (`PLACED_TITLE` + `PLACED_UNDECLARED` + `LAND_SAME`; mandy `b7a58349f`,
   `37426fd9f`, `77e4e85ff`).
   - Before it, 45-60 ms of a 105 ms frame waited on three copies of 0xd0-0x230 bytes into the title's constants.
   - Median 88.5 → 73.9 ms, p90 106.7 → 90.6; the submit thread's wait went from 6-21 to 2-4 ms a frame.
   - About 150 lines (`host.rs` `placed_is_titles`, `host/place.rs`, `land.rs`). Not on our main or the sync.
2. **mimalloc as a build feature** (mandy `130ada08b` from Vice-Tay `dfdb8b4`).
   - A quarter of the submit thread's time was in the system heap; one view went from 93-98 to 78 ms.
   - Under Wine the heap is Wine's, so the gain may be larger. Unmeasured.
3. **`UNGUARD_RUNS`**: one VirtualProtect per run of guarded blocks, not one per 64 KiB block (mandy `1d219395c`,
   from XaviFortes/VIctory-RDNA `8abd367`).
   - Unmeasured anywhere. Our `VICTORY_WINE_COUNT` counters show whether it cuts calls.
4. **Switches we already have, worth a run each:**
   - `VICTORY_FILL_TITLE=1` (mandy `ce36fbfd5`: small fills the title wrote itself do not wait for flights; mean
     116.8 → 104.9 ms, p90 158 → 130);
   - `VICTORY_STORE_BESIDE=1` (about -1.7 ms);
   - `VICTORY_CARD_BUFFERS_MIN_KB` unset against the launcher's 64. mandy `935814e75`: 64 took a GPU-bound frame from
     120.7 to 94.7 ms median, but the CPU's preparing went 34.3 → 48.1 ms. Ours is CPU-bound, so it may cost here.
5. **Small picture ports.** Both act after the title's own passes and do not touch shader translation:
   - `AMBIENT_ALPHA` (4): bounds the light of glass, particles and the air's dust; white specks in rooms otherwise.
   - `REFLECT_MOST` (0.5): caps the reflections pass; white glitter on floors, glowing windows and eyes otherwise.
     It ran only once hooked on indirect dispatches too.
6. **The sample-mask twin's `SV_Position` row.**
   - mandy `0807f9cba`: placed after the other rows (as ours does, from trustno1 `0938dd9`), the pipeline with a
     vertex program that writes the position first was refused, E_INVALIDARG, on an RTX 4060 Ti under Windows.
   - vkd3d-proton may not care. One run with `VICTORY_SAMPLE_MASK=0` shows whether our refusals drop.
7. **Reflections refused on 32-lane hosts.**
   - mandy translates `71883e40620a567a` and names it in its paired-lanes list, as Vice-Tay's default list does. The
     other two hashes appear nowhere in mandy.
   - First `VICTORY_HOST_WAVE=32 VICTORY_WAVE_WHY=1 victory translate` on the three: why ours refuses it.
   - Only then the paired form (about 2,200 lines), for named programs only.
8. **Textures.** One switch per run, after the BC7 fix is seen:
   - mandy waits for textures (`TEXTURE_NO_WAIT=0`) where our launcher sets 1;
   - it retries a texture that failed for lack of memory, where ours refuses it for the run (`resource.rs`).

## Not to take
- **mandy's shared-memory bounds** (on by default there): they have no exemption for the face programs. Ours need
  it, or cutscene faces are not drawn.
- **`PAGE_ASK`, `REMAP_BOOST`, `HURRY`:** Windows-side waits and priorities, unlikely to be faster under Wine.
- **mandy's Linux launcher:** behind `scripts/linux/play.sh` in every respect.
- **The NVIDIA driver's shader disk cache settings** (`__GL_SHADER_DISK_CACHE_SIZE`,
  `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP=1`) from its older runtime's docs: nothing measures them. A note, not a change.
