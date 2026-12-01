# Plan: the reflection programs' inputs (written before code, 2026-11-30, main at `4192d734`)

Read in code only. Nothing here touches `crates/victory-shader/src` or `shader_cache.rs` unless it says so.

**Session E (2026-12-01):**
- `pairedmiss` kept the red and green glitter on glass and glasses: outcome B.
- `pairedalias0` (B1) cleared the strips and the boat's glitter for the first time.
- `play.sh` gives short-lived targets memory of their own by default since (`VICTORY_ALIAS_TARGETS=0`).
- Faces were not seen in either run, so the skin mosaic waits for session F's `ssrpaired` on the new default.

## What the code says happens now
- **The reflections' order of work** (`ambient.rs:43-52`): rays the screen-space march resolves take the light seen on
  screen. The others go to the ray-tracing structures, find nothing, and `CS_RayMiss` gives each the sky's light.
  `CS_ResolveScreenSpace` then writes what it found over that. The miss writes **the rays' image: R11G11B10, half the
  picture's size, at table place (1, 104)** (`ambient.rs:110-117`, `MISS_LIGHT`). The only UAV the code names for it;
  others are not known.
- **The miss is left out for opaque and transparent surfaces** (`draw.rs:4254-4259` `sky_miss_left_out`; called at
  `draw.rs:4182` before `bind`, and `draw.rs:5731` for indirect dispatches, which return before anything is
  recorded). Water's still runs. Left out, every texel the screen-space pass does not resolve keeps whatever the
  image held: earlier frames' bytes, or bytes never written (`e2d7854e`: "water's reflections kept earlier frames'
  bytes" when it was out too).
- **Also left out while the structure builder is off:**
  - the builder's stages (`draw.rs:4154-4161`);
  - `CS_RaytracingResolve` (hit shading) unless `VICTORY_RT_RESOLVE=1` (`pipeline/make.rs:236-243`);
  - `VICTORY_BVH_MISS=1`, a translator switch: every ray misses every node (`play.rs:115`, `shader_cache.rs:71`).
- **The two programs** are among `sr_tracing:CS_RayPrePass_Opaque_SSR` and `sr_denoising:CS_TemporalResolve*`
  (`lower.rs:938-943`). `71883e40` is the opaque temporal resolve (`PAIRED-FORM-PLAN.md`). Which one `34992f2b` is
  is not recorded.
- **Transient targets and UAV textures share physical pages by default** (`alias_rt.rs:1-15, 45-50`,
  `VICTORY_ALIAS_TARGETS=0` turns it off; `resource.rs:3718`). They are backed by 64 KiB tiles of shared heaps, as
  on the console. A transient image read before anything writes it this frame returns other targets' tiles: rectangles
  of other textures. That matches the skin mosaic.

**How to read `pairedmiss`.** With the miss run and no estimate after it, unresolved rays get the sky's light: 10 to
30 against 0.01 to 0.1 indoors, and blue (`ambient.rs:48-50`). In the prologue's dark rooms, "skin, glasses and eyes
mirrored the sky" (`ambient.rs:777-790`). So eyes may still glow, but white or blue, not green or red.
- **Outcome A:** the mosaic and the red and green glitter are gone, whatever the glow's colour.
- **Outcome B:** they remain as in `ssrpaired`.

## A. pairedmiss clears them: give those texels a value
**What "no reflection" is:** the image holds reflected light (R11G11B10, no alpha), so 0 means no light reflected
and the surface shows its own shading only. That reading is of the format alone. Whether the title's denoiser also
reads a hit distance or a confidence written beside it is not known.

**A1, no code, one run: the existing estimate in place of the sky.**
- Row `pairedest`: `VICTORY_PAIRED_FOR=71883e40620a567a,34992f2b65a789a5 VICTORY_RAYMISS_KEEP=1
  VICTORY_AMBIENT_SPECULAR=1 VICTORY_AMBIENT_SPECULAR_BOUND=1`.
- After each kept miss, `reflect_light` (`ambient.rs:364-408`, called from `after`, `ambient.rs:965`, through
  `draw.rs:4262`/`6005-6017`) writes the light the points around send along the reflected direction over the whole
  image. With the sky share 0 (`Specular.sky`, `ambient.rs:147-168`), the miss's output is not used: `lerp(found,
  was, 0)`. That removes the white grain and the sky glare, which `e2d7854e` fixed by leaving the miss out.
- `_BOUND=1` covers the opening's dispatches whose tables hold no depth (`ambient.rs:777-790`).
- Gaps that keep the sky:
  - before the first frame's light is kept (`after` returns, `MissNote::NotReady`);
  - texels whose surface is the sky (`reflect_light` returns early; harmless).
- The log's ten-second line "a stand-in for reflections ..." (`ambient.rs:843-897`) counts each case. Ask for it.
- **One open question:** the estimate is off by default because on 2026-11-28 "whole vehicles came out green or
  purple" with it (`0338ec6c`, 17:29). That evening the two programs still had the wave-wide form, until `d1486134`
  17 minutes later. So it is not known whether the estimate or the wave-wide form caused that. A1 tells.
- Needs no new build and no new preload: `ssrpaired`'s translations are cached, and the other switches are runtime
  (victory-gpu).

**A2, code, only if A1 shows sky glare in its gaps:** where no estimate can be made, write 0.
- In `ambient.rs`, a `ZERO` entry in `SOURCE` (runtime HLSL through d3dcompiler, not the translator) writes 0 to every
  texel of the image.
- `after` (Role::Miss, not ready) and `draw.rs:4522-4560` (no depth, `_BOUND` off) record it instead of returning
  false.
- About 60-90 lines and a test of the choice. victory-gpu only: a new exe, no new preload.
- Not chosen: filling the image while the miss stays left out. Its indirect path (`draw.rs:5731`) returns before
  binding, so the tables a fill needs are not set; that is a larger change.

**Then, as defaults** (the owner's rule, after one good run): `VICTORY_RAYMISS_KEEP=1`, `VICTORY_AMBIENT_SPECULAR=1`
(and `_BOUND=1`) in `play.rs` `SETTINGS`. `VICTORY_PAIRED_FOR` for the two hashes, in `SETTINGS` or as a translator
default, is in `KEYED` (`shader_cache.rs:61`): every program's cache key changes, so **a new preload**. Most translations
should come out byte-identical, so the driver's cache may keep their pipelines. That is not checked. Tell the owner
before.

## B. pairedmiss does not clear them
**B1, no code, one run first: `pairedalias0`.** `VICTORY_PAIRED_FOR=... VICTORY_ALIAS_TARGETS=0`.
- Each transient target becomes its own allocation, so an image nothing writes no longer shows other targets' tiles.
- The mosaic turning flat (black or one colour) means the two read a transient image nothing writes this frame,
  from some pass other than the miss.
- Costs card memory (`alias_rt.rs:9-11`: 710 MiB grows to 1.5-3.1 GiB). Runtime switch: no new build, no preload.

**B2, code: a text log of what a named program reads** (`VICTORY_VIEWS_OF=<16-hex prefixes>[,..]`, diagnostics
builds, off by default).
- **The writers' book** (only while the switch is set): title resource → (program hash, frame, how).
  - Hashes are those already in the tree's lists. How is one of: ran, left out, dropped, target, clear, copy.
  - Hooks:
    - `draw.rs` `dispatch` after `Dispatch` (UAVs of `t.used`, as `reads()` finds them, `draw.rs:5326-5348`);
    - the two left-out returns (`draw.rs:4182`, `5731`; the pipeline is known there, so its UAVs are);
    - `drew()` (`self.targets`, `self.depth`);
    - the title's clears and copies into textures in `list.rs`.
- **At a named program's dispatch** (after `bind`, the first three times per program, then once a minute), one line
  per bound view:
  - kind and place;
  - `describe()` (`draw.rs:6543`: size, format, flags, or the placed record and its title address);
  - pooled (`pool::is_pooled`, `pool.rs:940`), made in the last second (`pool::fresh`, `pool.rs:865`), aliased (a
    new `alias_rt::is_aliased`, about 15 lines);
  - the last writer in the book, or "none seen".
  - Root views get their buffer (`shadow::extent`, as `list_dropped_roots` does, `draw.rs:4115-4141`). The once-per-program
    listing at `draw.rs:4527-4560` is the template.
- **Nothing like a last-writer record exists today** (searched: no last-writer map; `buffers_written`,
  `draw.rs:5626`, only closes indirect batches).
- **Size:** a new `views_of.rs` of about 180 lines, about 40 lines of hooks, about 80 lines of tests (switch parsing,
  the book's order and frames-ago). About 300 in all.
- victory-gpu only: a new exe, **no new preload** (the translator hash covers `victory-shader/src`,
  `shader_cache.rs`, `Cargo.lock` and the toolchain: `victory-gpu/build.rs:21-31`).
- Text only: hashes, sizes, formats, addresses.

## Confidence
- The miss's left-out path and the estimate machinery as described: **high** (read line by line).
- That 0 means "no reflection" for this image: **medium** (from the format; a separate hit-distance image is not
  ruled out).
- That aliasing explains the mosaic: **medium** (the mechanism fits the tile-sized rectangles; not shown).
- That the 11-28 estimate garbage was the wave-wide form's: **low to medium** (timing only).
