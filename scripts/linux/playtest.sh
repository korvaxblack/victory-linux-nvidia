#!/usr/bin/env bash
# Runs the test checklist's runs one after another (confirmations 008 to 012): the
# baseline first, then one switch each against it, every run through play.sh with
# FRAMES=1. What to send back goes into one file: each run's report
# (scripts/bench/frames.py report) and its frame times against the baseline's.
#
#   scripts/linux/playtest.sh [--list] [--dry-run] [--second] [RUN ...] [-- <args for play.sh>]
#
# RUN is one of the names --list shows (default: the runs marked "default", in that
# order). The baseline runs first whatever is named. These runs are never in the
# default list:
#   before    the Linux defaults of before 2026-12-01 (fast waits, the host's mmap,
#             the kernel noting writes, windows in card memory through the
#             resizable BAR and short-lived targets in memory of their own are
#             play.sh's defaults since; since session G also the alias views read
#             in place, alias copies in one step, the two reflection programs
#             paired and mimalloc)
#   writecheck every copy sent up checked: for the picture and the report's up-copy
#             check lines, not timed
#   cardwindows, native1440: whether the card waits for the bus or is held back by
#             pixels (an eGPU's narrow link: notes/PLAYTEST-2026-11-30-5090.md)
#   4knative, 4kdlssq, 4kdlssb, 4kdlssp: the render size and the upscaler at the
#             3840x2160 output (docs/linux-proton.md, "Render size and upscaler"):
#             the scene at the output's own size with no DLSS, and DLSS quality,
#             balanced and performance (2560x1440, 2227x1252 and 1920x1080 scenes)
#             through play.sh's PLAY_RES and PLAY_DLSS. The DLSS runs need NVIDIA's
#             files (scripts/linux/get-dlss.sh, once); each report's "picture" and
#             "DLSS" lines say what the run drew
#   nobar     windows back in the PC's memory: what play.sh's default of keeping
#             them in card memory through the resizable BAR buys, and its RAM
#   base2     the baseline again, last: what two runs with nothing changed differ
#             by, which a difference has to beat
#   cardspans how long the card itself works, by its own timestamps: whether play
#             waits for the card or for the processor
#   gputiming the card's time by command and by pipeline; slow, so not timed
#   aliascopy0 no alias copies: the most making them unneeded can give; the
#             picture goes wrong on purpose (stale sky and probe light)
#   ownstamps, lazytwins, awaited0, refusedkeep, guardbatch, takeblocks,
#   widenested, hashbackoff, rangememo, library0, cardall, waterlight0, hostfloat,
#   floatshort, shadowlit, fenceglobal0, twinbias:
#             the fork batch of 2026-12-01
#             (notes/FORK-SWEEP-2026-12-01.md), one switch each
#   nanscrub0, scrubbits, scrubinf, raymisskeep: for the coloured strips in strong
#             light (the picture, at a spot that shows them; notes/PLAYTEST-2026-11-30-5090.md)
#   wide71883, wide34992: the two refused reflection programs given the wave-wide
#             form again (11-30: each breaks the picture; 7168dd78 did not, and has it now),
#             with VICTORY_PAIRED_FOR empty (play.sh pairs the two since session G)
#   unpaired  the two reflection programs in their own form again: what play.sh's
#             default of the paired form (notes/PAIRED-FORM-PLAN.md) buys; the two are
#             translated again
#   pairedest the reflection estimate in place of the sky's light, with the ray-miss
#             program run, on the paired default (notes/REFLECTIONS-INPUTS-PLAN.md A1)
#   cap30     the title's 30 fps cap again: play.sh sets no cap since session H
#   aliascast0, aliasdirect0, heapsys: play.sh's defaults of session G
#             turned off one at a time: what each buys on this PC
#   constonce0, digestaes0, twinbias0, hostfloat0: play.sh's defaults of session H
#             turned off one at a time (twinbias0 and hostfloat0 translate again:
#             hostfloat02 is hostfloat0's second start, the one to judge it by)
#   libsamplers pipelines with static samplers kept in the library: the first
#             minute, and graded light (the fork review of 2026-12-02)
#   thin3     three list threads, for a six-core processor
#   noticerev0, noticeheap0, texlook0, texretry0: the stand-in fixes of session I
#             (on by default) turned off one at a time
#   widenv0   indirect dispatches on NVIDIA capped at 65535 groups again: play.sh's
#             default of session I turned off
#   opaquegrey, planes, smallcopy, noquery, pageask: session I's switches that are
#             off by default
#   pageslots DirectStorage writes make the texture slots under them due again:
#             stand-in assets and textures that stay stale (the picture)
#   pool0     every texture an allocation of its own, none cut from a block: do
#             miscoloured or garbled textures go away without the pool (the picture)
#   alias1    short-lived targets sharing pages, the layer's default on a card of
#             20 GB or less: what memory of their own buys on a larger one
#   alias0    memory of their own on a card of 20 GB or less: the picture, against
#             the card memory it takes at world entry
#   bigdirect only in a session of its own on a release build, baseline and all:
#             VICTORY_EXE=<release victory.exe> scripts/linux/playtest.sh bigdirect
#             (the diag build's allocator keeps no big blocks: there it is the
#             baseline again)
#   heapsys   the system's heap: play.sh asks for mimalloc since session G, which
#             only a build with it linked in has (build-xwin.sh --diag, not with
#             --no-mimalloc; a release build with --mimalloc). The report's "heap:"
#             line says which heap the run was on
#
# Each run: the same save; get to the same spot, in control; then, the window
# focused and hands off, 70 s by a timer (10 s to settle, then the 60 s measured)
# and quit at once (Alt+F4). Each run is measured over its last 60 s, ending 2 s
# before its end (frames.py --last 60), however long its title screen and load
# took; a run quit late or early measures another scene, which the draws a
# frame beside the frame times show. Environment as play.sh (PROTON,
# GAME_EXE, VL_HOME, ...); VICTORY_ADVISOR_FIRST is 0 unless set, so the F2 panel
# does not draw over a measured run, and VICTORY_MEMORY_MAP is 0 unless set: the
# diag build's walk of the whole address space every sixth memory line takes
# Wine's memory lock, which guards, faults and write-watch asks wait for.
#
# --second runs the second session's runs (marked "second" in --list) after the
# baseline: switches that exist and wait for one run each (confirmation 013).
#
# Out: $VL_HOME/logs/playtest-<stamp>.txt (paste it as it is).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
PLAY_SH="${PLAY_SH:-$SCRIPT_DIR/play.sh}"
FRAMES_PY="$REPO_DIR/scripts/bench/frames.py"

# name|switches|in the default list|what it answers|compared with (default base; - not timed)
RUNS_TABLE='base||yes|the baseline (008 run 1, 009 run 1)
meshlink|VICTORY_MESH_LINK=1|yes|oversized mesh shaders linked to their pixel program (009 run 2)
pieces|VICTORY_PIPELINE_PIECES=1|yes|pipelines from pieces, graphics; fills the list of stages that fail (009 run 3 B)
refusing|VICTORY_PIPELINE_PIECES=1 VICTORY_PIPELINE_PIECES_REFUSE_UNTRANSLATED=1|yes|the same, refusing those stages (009 run 3 C; after pieces)
meshstrict|VICTORY_MESH_OUTPUT_STRICT=1|yes|which dropped draws are oversized mesh shaders (008 Q24)
gpucheck|VICTORY_GPU_ONLY=check|yes|whether title code writes the render-target pool (008 run 2)
bigdirect|VICTORY_BIG_DIRECT=1|no|big allocations outside the heap lock (008 run 6); a release build only, see --help
heapsys|VICTORY_HEAP=|no|the system heap again, as before session G (the play.sh default asks for mimalloc: 4.9 percent more fps there, within what two baselines differ by): frame times, preparing, and per frame the heap calls; on a build without mimalloc both runs are on the system heap
cap30|VICTORY_FRAME_INTERVAL_US=33333|no|the title 30 fps cap again (the play.sh default sets no cap since session H, as the Windows launcher does): fps and frame times against base, to tell what the cap held back
dswake|VICTORY_DSTORAGE_WAKE=one|yes|one DirectStorage worker woken per command (008 run 6)
batch1|VICTORY_INDIRECT_BATCH=1|yes|a dispatch ends a batch of clamped indirect arguments (the launcher sets 2, which keeps it open until the title waits): whether the sea surface still drops out for a frame, and what it costs (011)
picked|VICTORY_PICKED_WRITES=1|yes|buffers shaders write through views they pick are declared: torn or flashing triangles (011)
rtresolve|VICTORY_RT_RESOLVE=1|yes|ray-tracing resolve passes run, every ray a miss: magenta blocks and stepped bars in shade; its first run builds ~1,000 more pipelines, so its frame times are slow at first (011)
writecheck|VICTORY_UPCOPY_CHECK=1|no|every copy sent up checked against title memory, on the defaults (the kernel noting writes among them): the picture, and the up-copy check lines of the report; not timed (the check is slow)|-
base2||no|the baseline again, last: what two runs with nothing changed differ by, which a difference has to beat
cardspans|VICTORY_CARD_SPANS=1|no|how long the card itself works on our submissions, by its own timestamps (the report card stamps line): whether play waits for the card or for the processor; two timestamp lists around each submission, so a little slower
nanscrub0|VICTORY_NAN_SCRUB=0|no|the NaN scrub off (the launcher sets 1): do the coloured strips in strong light go, or turn into black or white blotches? It is part of the shader key, so every shader is translated again and the first minutes are slow
scrubbits|VICTORY_NAN_SCRUB_BITS=1|no|an image store keeps the bits of an integer (a mask with every bit set, a packed texel), only the NaN and infinities arithmetic makes are scrubbed (mandy 60507626e): the picture where the strips are; shaders translated again
scrubinf|VICTORY_NAN_SCRUB_INF=1|no|an infinity held at 65504 with its sign, not made 0 a channel at a time (mandy 9c31718bc): does an overflowing warm light keep its colour instead of turning green or blue; shaders translated again
raymisskeep|VICTORY_RAYMISS_KEEP=1|no|the reflections ray-miss program run (left out by default): coloured sparkles on glossy or backlit surfaces turning into white grain mean texels the left-out miss never writes
wide71883|VICTORY_WAVE_WIDE_FALLBACK_SKIP=068786c4b7e04851,0ffd3b911e35e7d0,1069ceb574bc92ca,34992f2b65a789a5,3c9d23fa83d63d43,4031c6c05fa7ec48,441c0b3940ddfa2d,6547aeeef562cc81,780546beec578f2c,81c535cf85fd9fd5,cdaa46da629ca631 VICTORY_PAIRED_FOR=|no|one of the two refused reflection programs, 71883e40 (the opaque temporal resolve), given the wave-wide form again (the other eleven of the translator list stay without it): what it breaks (11-30: glowing green and red eyes); shaders translated again; VICTORY_PAIRED_FOR empty, as play.sh pairs the two since session G
wide34992|VICTORY_WAVE_WIDE_FALLBACK_SKIP=068786c4b7e04851,0ffd3b911e35e7d0,1069ceb574bc92ca,3c9d23fa83d63d43,4031c6c05fa7ec48,441c0b3940ddfa2d,6547aeeef562cc81,71883e40620a567a,780546beec578f2c,81c535cf85fd9fd5,cdaa46da629ca631 VICTORY_PAIRED_FOR=|no|one of the two refused reflection programs, 34992f2b, given the wave-wide form again (the other eleven of the translator list stay without it): what it breaks (11-30: red and green strips on glass); shaders translated again; VICTORY_PAIRED_FOR empty, as play.sh pairs the two since session G
before|VICTORY_GPU_ONLY=0 VICTORY_WINE_MAP=0 VICTORY_WRITE_TRACK=off VICTORY_WINDOWS_BAR_MB=0 VICTORY_ALIAS_TARGETS=1 WINEFSYNC=0 WINEESYNC=0 WINENTSYNC=0 VICTORY_ALIAS_CAST=0 VICTORY_ALIAS_DIRECT=0 VICTORY_PAIRED_FOR= VICTORY_HEAP= VICTORY_FRAME_INTERVAL_US=33333 VICTORY_CONSTANTS_ONCE=0 VICTORY_TWIN_BIAS=0 VICTORY_HOST_FLOAT=0 VICTORY_DIGEST_AES=0 VICTORY_INDIRECT_WIDE_NV=0|no|the Linux defaults before 2026-12-01 (no fast waits, no host mmap, guards in place of the kernel noting writes, windows in the PC memory, short-lived targets sharing pages; and none of session G: alias copies through a buffer, the reflection programs in their own form, the system heap, the 30 fps cap): what the defaults buy on this PC; on one whose processor is its limit, the most; the two reflection programs are translated again
cardwindows|VICTORY_CARD_WINDOWS_MB=4096|no|up to 4 GB of the title memory its draws read (windows) copied to the card, not 1 GB, where they are not in card memory through the resizable BAR already (the play.sh default; on a PC without one, all of them): on a narrow link (an eGPU, 4 lanes) whether the card waits for the bus; the report card idle and fps
nobar|VICTORY_WINDOWS_BAR_MB=0|no|windows back in the PC memory, as before 2026-12-01 (play.sh keeps them in card memory the processor writes through a resizable BAR, where the card offers it): what that default buys on this PC, and the RAM it saves (frames.py windows on the framelog: ram_resident_mb)
alias1|VICTORY_ALIAS_TARGETS=1|no|short-lived render targets and UAV textures sharing 64 KiB pages, as the layer does by default on a card of 20 GB or less (on a larger one it gives each memory of its own): do the coloured strips and the glitter on the boat come back; the card memory it saves (frames.py windows: vram_used_mb)
alias0|VICTORY_ALIAS_TARGETS=0|no|short-lived targets each in memory of their own on a card of 20 GB or less, where the layer shares their pages by default: the strips, glitter and face mosaic gone, against a world-entry freeze when the 3 GB more puts the textures over their budget (confirmations/025): the first minutes in the world and the report texture queue lines
native1440|VICTORY_NATIVE_1440P=1|no|the output made at 2560x1440, not 3840x2160 (less than half its pixels; the scene is 2560x1440 either way, so only the passes at the output size shrink): whether the card is held back by pixels; fps and card idle
4knative|PLAY_RES=4k PLAY_DLSS=off VICTORY_SCENE_NATIVE=1|no|the 3840x2160 output from a scene of the same size, through the title own temporal pass, with no DLSS (the default draws the scene at 2560x1440: 2.25 times its pixels here): what the scene pixels alone cost the card; the report picture line, fps, the card time and the picture
4kdlssq|PLAY_RES=4k PLAY_DLSS=quality|no|DLSS quality at the 3840x2160 output: a 2560x1440 scene, as the default has, upscaled by DLSS in place of the title own temporal pass (NVIDIA files: scripts/linux/get-dlss.sh): what the upscaler alone changes; the report picture and DLSS lines, fps, the card time, and the picture (edges, hair, water, trails behind moving things)
4kdlssb|PLAY_RES=4k PLAY_DLSS=balanced|no|DLSS balanced at the 3840x2160 output: a 2227x1252 scene, three quarters of the default scene pixels: the report picture and DLSS lines, fps, the card time, and the picture
4kdlssp|PLAY_RES=4k PLAY_DLSS=performance|no|DLSS performance at the 3840x2160 output: a 1920x1080 scene, 56 percent of the default scene pixels: the report picture and DLSS lines, fps, the card time, and the picture
unpaired|VICTORY_PAIRED_FOR=|no|the two reflection programs in their own form again, as before session G (the play.sh default pairs them: 6.5 percent more fps there, no glowing eyes, no mosaic on faces, no glitter on glass): the picture at glass, glasses, faces and eyes; the two are translated again
pairedest|VICTORY_RAYMISS_KEEP=1 VICTORY_AMBIENT_SPECULAR=1 VICTORY_AMBIENT_SPECULAR_BOUND=1|no|the reflection estimate written over the miss program sky light, with the miss program run, on the paired default (notes/REFLECTIONS-INPUTS-PLAN.md A1): reflections back with no sky glare and no white grain, and no green or purple vehicles; runtime switches only
gputiming|VICTORY_GPU_TIMING=1 VICTORY_D3D12_DRED=1|no|each list of a submission run and timed on its own, every command noted: the card time by command and by pipeline in the report, the heaviest first; slow (the lists do not overlap, and every command is written out), so not timed|-
aliascopy0|VICTORY_ALIAS_COPY=0|no|no alias copies on the card (7 ms a frame in session E): the most that making them unneeded can give (notes/CARD-TIME-PLAN.md); the sky and probe light go stale, so the picture is not the point; fps and the report card lines
aliasdirect0|VICTORY_ALIAS_DIRECT=0|no|the alias copies that stay made through a buffer again, as before session G (the play.sh default makes them texture to texture: 15.5 percent more fps on its own there): fps; with aliascast0, the copies of session E
aliascast0|VICTORY_ALIAS_CAST=0|no|the R9G9B9E5 views copied out of the R32 texture again, as before session G (the play.sh default reads them in place: 16.1 percent more fps there, the sky and room light as before): the report alias cast lines and fps
ownstamps|VICTORY_OWN_STAMPS=1|no|the layer own lists timed on the card: sends, compares, preludes, present (mandy 281280d3f): the report line our own lists on the card, against the 15 ms of the card busy frame no command carries
lazytwins|VICTORY_LAZY_TWINS=1|no|depth twins made lazily again, as before (play.sh now makes them at first use, upstream 4ffb47bb): blocks of stale content coming back
awaited0|VICTORY_PIPELINE_AWAITED=0|no|pipelines made in the order asked again, as before (now one a frame waits for jumps the queue, mandy ffd3681b2): stalls on first entry to new places
refusedkeep|VICTORY_REFUSED_KEEP=1|no|write-watch askings the kernel refuses are not asked again for 64 frames, and read-only view memory is not asked (upstream b36fff9e, 897b0f92; under Proton on an RTX 4070 SUPER, kernel asks 34 to 7-17 ms, preparing -5 ms): ask and preparing in the report
guardbatch|VICTORY_GUARD_BATCH=1|no|each submission guards its refreshed view ranges in one go (foxhound 8ecf5ab5; guards 156 to 60 a frame there): protect, guards lock waits and preparing in the report
takeblocks|VICTORY_TAKE_BLOCKS=1|no|written pages go up by the 4 KiB blocks that changed (mandy d920d850d; 27 to 10 MB sent a frame there, frame -1.7 ms): copied MB and copy in the report
widenested|VICTORY_WIDE_NESTED=1|no|a refresh job does its own nested copies in place instead of queueing them behind other buffers (VIctory-RDNA 69ebdaf): copy and preparing in the report
hashbackoff|VICTORY_TEXTURE_HASH_BACKOFF=1|no|quiet guarded textures hashed one turn in 16 (mandy b8bd37111; frame -0.8 to -1.7 ms there): preparing, and textures that change late
digestaes0|VICTORY_DIGEST_AES=0|no|guarded textures hashed with folded multiplications again, as before session H (play.sh hashes them with AES rounds: the same decisions, 23.5 to 70-139 GB/s): copy and preparing ms
rangememo|VICTORY_RANGE_MEMO=1|no|ranges already compared are not read again (upstream 8ab3c034, 7ada6b27; about 60 MB a frame there): copy and preparing in the report
constonce0|VICTORY_CONSTANTS_ONCE=0|no|constant buffers of the same bytes filled again for every table that shows them, as before session H (play.sh fills them once in a list: +4.8 and +3.3 percent there): fps, and colours loading late
library0|VICTORY_LIBRARY=0|no|no host pipeline library: pipelines come from vkd3d-proton and the driver disk cache only (Vice-Tay d9d53e70: under Wine on NVIDIA the library pipelines were compiled again at every launch): the first minute fps and stalls; run it twice in a row
libsamplers|VICTORY_LIBRARY_STATIC_SAMPLERS=1|no|pipelines with static samplers loaded from and kept in the pipeline library, not made again every start (about 1,200 compiled per start, tapin): the first minute and the opening cutscene; the picture where light is graded (posterized light in steps with green and magenta fringes was what NVIDIA on Windows did before the samplers were made in one order)
thin3|VICTORY_THIN_THREADS=3|no|three list threads, not eight (for a six-core processor: VIctory-Neo had frames over 50 ms about halved on a six-core stand-in, fps about the same): frames over 50 ms and fps
noticerev0|VICTORY_NOTICE_REVISIT=0|no|placed textures not revisited once after their list of memory notices overflowed, as before session I (on since: every placed slot made due once after a drop, klbf): grey stand-ins and low-detail characters early on against base
noticeheap0|VICTORY_NOTICE_PER_HEAP=0|no|the memory notices read by the first view heap alone, as before session I (on since: each heap reads them from its own cursor, vinividivici): placed textures that stay stale where the title uses a second heap
texlook0|VICTORY_TEXTURE_LOOK_MS=0|no|a slot whose memory is away looked at again only every pass or 256 frames, as before session I (on since: about every 4 s by the frame clock, VIctory-RDNA): grey stand-ins against base, and preparing
texretry0|VICTORY_TEXTURE_RETRY=0|no|a texture refused for want of card memory refused for good, as before session I (on since: tried again after 500 ms, never at the budget, ruff-lab): missing textures, most on 16 GB cards
opaquegrey|VICTORY_STANDIN_OPAQUE=1|no|the 1x1 grey stand-in made opaque (its alpha was 0.5, which flips alpha-tested foliage in and out; SlaktarnVI): the distant trees flickering, against a solid grey card until a texture arrives
widenv0|VICTORY_INDIRECT_WIDE_NV=0|no|indirect dispatches on NVIDIA capped at 65535 groups again, as before session I (play.sh lets them run as wide as the device says since: the title tile list of 67440 lost its last 1905 tiles, the lowest of the picture, a smear over the boat in every run without it): the bottom of the picture and fps
planes|VICTORY_PLANE_LOCKLESS=1|no|single-level planes the processor writes read without the runtime mapping lock first, kept only when no mapping change overlapped the read (foxhound PLANE_PIN, made safe): preparing while scenes stream in
smallcopy|VICTORY_SMALL_COPY=1|no|copies under 1 KiB by SSE2 moves inside the fault range, not rep movsb (upstream 36c23d49: 64 B at 1.4 to 4.8 GB/s, Ryzen 7 3700X): copy and preparing in the report against base
noquery|VICTORY_FAULT_NO_QUERY=1|no|a write fault waiting while another thread opens its block asks Windows nothing, trusting a bit the opening set (foxhound: the fault handler 29-30 to 7 ms a frame summed over the title threads): faults and preparing in the report
pageask|VICTORY_PAGE_ASK=1|no|a fault asks about its one page (QueryWorkingSetEx) before the whole region (VirtualQuery; VIctory-Neo: title threads fault time 17 to 3 ms a frame): faults and preparing in the report, whether GE-Proton answers one page cheaper
abfaults|VICTORY_AB=10,VICTORY_FAULT_NO_QUERY,VICTORY_PAGE_ASK|no|inside one run, each switch on and off every 10 s in all four ways (a fault that waits trusts the opening, a fault asks about its one page): stay 5 minutes in the world; the A/B turns lines of the report, not the comparison with base
abcopy|VICTORY_AB=10,VICTORY_SMALL_COPY,VICTORY_RANGE_MEMO|no|inside one run, small copies by SSE2 and the range memo on and off every 10 s: stay 15 minutes in the world (session I stayed 5 and had 8 cycles; a switch is adopted if faster in three quarters of 20 or more); the A/B turns lines of the report
abguards|VICTORY_AB=10,VICTORY_GUARD_BATCH,VICTORY_REFUSED_KEEP|no|inside one run, guards taken in one go and refused askings kept, on and off every 10 s (both lost single runs in session H with their own counters better: judged again inside a run): stay 5 minutes in the world; the A/B turns lines of the report
abconst|VICTORY_AB=10,VICTORY_CONSTANTS_ONCE|no|inside one run, the constants filled once of session H on and off every 10 s (its play.sh default is set aside while it turns): stay 5 minutes in the world; the A/B turns lines of the report
pipewait|VICTORY_PIPELINE_WAIT_MS=10000|no|draws wait up to 10 s a frame for a pipeline being made instead of being left out after 500 ms (as XLauncher sets it): the black walls and floors of the prologue, and its hitches
notrips|VICTORY_LOOP_TRIPS=0|no|every loop cut at its stage cap again, as before the translator batch (play now runs loops whose count the program fixes to that count: 256 and 512 where pixel loops were cut at 128): specular light, reflections and the checkered window reflections against base; it translates again
cubearr0|VICTORY_CUBE_ARRAYS=0|no|cube arrays read as plain cubes again, as before the translator batch (play now decodes 8 x slice + face): reflections and the sky and light probes against base; it translates again
glassssr|VICTORY_GLASS_SSR=1|no|glass takes the screen-space reflection pre-pass of the title, as opaque surfaces and water do (one byte of the title code changed at load, its bytes checked by hash first; ReVIctory b1d65e8b): do the window reflections lose their checkered pixels, or glitter green and purple; the log line glass SSR should say patched
sweepfirst0|VICTORY_SWEEP_FIRST=0|no|the heap buffer refreshes back in the list that began the pass, as before (on since: the first list of the frame submitted that reads them carries them, ReVIctory b2a3e09a): objects that vanish for a frame, stale scene data, distant trees flickering against base; and anything that now looks a frame late
texatonce0|VICTORY_TEXTURES_AT_ONCE=0|no|slots written after the frame texture passes wait for the next frame again, as before (on since: made by the next list that picks views, a pass of at most 4 ms, ReVIctory dddc21cb): grey stand-ins, white faces and late colours in the prologue against base; the report grey stand-in line and preparing
abheap|VICTORY_AB=10,VICTORY_SWEEP_FIRST,VICTORY_TEXTURES_AT_ONCE|no|inside one run, the two heap timing fixes on and off every 10 s: what they cost the processor (most of all on a six-core one): stay 5 minutes in the world; the A/B turns lines of the report
cardall|VICTORY_CARD_ALL=1|no|every title buffer given a copy on the card, not only those of 64 KiB and up (in upstream 11-30 benchmark set; session G: 1.1 percent more fps, within the noise, left off for the card memory a 16 GB card lacks): fps, card memory
pool0|VICTORY_TEXTURE_POOL=0|no|every texture the title fills an allocation of its own again, none cut from a 64 MiB block (pool.rs; a piece used again holds what the texture before it left there until every level of the new one is uploaded, an allocation of its own starts empty): do miscoloured or garbled textures, or a face with the lettering of another texture, go away against base at the same spot; slower while the world loads (an allocation a texture), so judge the picture, not the fps; the report stand-ins by cause line
pageslots|VICTORY_PAGE_WRITES=1|no|a DirectStorage write also makes the placed textures picked by index under it due again, not only the guarded blocks (watch.rs page_writes, bits 1 and 2; by default a texture slot is checked again only 4, 12, 40, 120 and 400 frames after its upload): grey stand-in assets, missing walls, a cutscene outfit that comes and goes; the report texture queue lines, since bit 2 once flooded the queue
waterlight0|VICTORY_WATER_LIGHT=0|no|the water two tiled light programs left out (upstream default on 32-lane cards since 11-29): fps at the boat, and how much darker the water looks
hostfloat0|VICTORY_HOST_FLOAT=0|no|max, min, med3 and the legacy multiply in the console form again, as before session H (play.sh writes them as plain host operations on NVIDIA: +8.1 and +6.4 percent on its second start): its first start, translating again
hostfloat02|VICTORY_HOST_FLOAT=0|no|hostfloat0 again, right after it: its second start, on the translations its first start made: the fps to judge it by
floatshort|VICTORY_MINMAX_NONZERO=1 VICTORY_MED3_CLAMP=1|no|float min and max with a non-zero constant and med3 of constants in shorter code with the same bits (mandy 52db6f8d4): fps; shaders translated again
shadowlit|VICTORY_SHADOW_RAYS_LIT=1|no|shadow rays lit again while no ray-tracing structures are built, as before (now they count as blocked, upstream 8e53c2c5): does a regular grid of white dots in shade come back; shaders translated again
fenceglobal0|VICTORY_UAV_FENCE_GLOBAL=0|no|programs that write only through global stores without the UAV fence at group barriers, as before (now counted, VIctory-RDNA 7bc31e7): what the fences cost the card; shaders translated again
twinbias0|VICTORY_TWIN_BIAS=0|no|raw buffer-view twins that do not begin on 16 bytes made null again, as before session H (play.sh keeps them with a bias: null twins 700 to 8 a frame, +5.0 and +3.3 percent there): the raw twins line, and the picture; it translates again
filltitle|VICTORY_FILL_TITLE=1|two|small fills the title wrote itself do not wait for flights: flights_wait in the report, and constants that look a frame old (013)
placedfills|VICTORY_PLACED_FILLS=1|two|a fill behind a copy at its place is given that copy on the card, not a wait for the flights: flights_wait, and the picture (013)
placedreads|VICTORY_PLACED_READS=1|two|the same fill done on the card out of the bytes the copy reads: flights_wait, and the picture; after placedfills (013)
storebeside|VICTORY_STORE_BESIDE=1|two|a store that faults is done through a view of our own, with no protection change: protect and faults in the report (013)
relay0|VICTORY_RELAY_COPY=0|two|the relay fetches on the drawing queue (the launcher sets 1, which a collaborator tree measured slower: 240.5 against 219.8 ms) (013)
askfirst|VICTORY_ASK_FIRST=1|two|the submission write-watch asking begun beside its planning: ask and preparing in the report (013)
tabledlevels|VICTORY_TABLED_LEVELS=1|two|textures read through tables get their larger levels: sharper textures, or new faults (PR 25; 013)
samplemask0|VICTORY_SAMPLE_MASK=0|two|draws under the sample mask without the pixel program that leaves pixels out: do plants flicker, or objects come and go (013)'

field() { awk -F'|' -v n="$1" -v f="$2" '$1 == n { print $f }' <<< "$RUNS_TABLE"; }

DRY=()
PASS=()
NAMED=()
SECOND=0
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; exit 0 ;;
        --list)
            awk -F'|' '{ printf "%-12s %-8s %s\n             %s\n", $1, ($3 == "yes" ? "default" : ($3 == "two" ? "second" : "")), $4, ($2 == "" ? "(no switch)" : $2) }' <<< "$RUNS_TABLE"
            exit 0 ;;
        --dry-run) DRY=(--dry-run) ;;
        --second) SECOND=1 ;;
        --) shift; PASS=("$@"); break ;;
        -*) echo "ERROR: unknown argument '$1' (see --help)" >&2; exit 2 ;;
        *)
            [ -n "$(field "$1" 1)" ] || { echo "ERROR: no run '$1' (see --list)" >&2; exit 2; }
            NAMED+=("$1") ;;
    esac
    shift
done
if [ "$SECOND" = 1 ]; then
    mapfile -t -O "${#NAMED[@]}" NAMED < <(awk -F'|' '$3 == "two" { print $1 }' <<< "$RUNS_TABLE")
elif [ ${#NAMED[@]} -eq 0 ]; then
    mapfile -t NAMED < <(awk -F'|' '$3 == "yes" { print $1 }' <<< "$RUNS_TABLE")
fi
RUNS=(base)
for run in "${NAMED[@]}"; do
    [ "$run" = base ] || RUNS+=("$run")
done

# A switch of these runs set already would be on in every run, the baseline too.
for name in $(awk -F'|' '{ print $2 }' <<< "$RUNS_TABLE" | tr ' ' '\n' | sed -n 's/=.*//p' | sort -u); do
    if [ -n "${!name+x}" ]; then
        echo "ERROR: $name is set (to '${!name}'); unset it: it would be on in every run, the baseline too" >&2
        exit 2
    fi
done

VL_HOME="${VL_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/victory-linux}"
LOG_DIR="$VL_HOME/logs"
SESSION="$(date +%Y%m%d-%H%M%S)"
OUT="$LOG_DIR/playtest-$SESSION.txt"
mkdir -p "$LOG_DIR"
{
    echo "playtest $SESSION: ${RUNS[*]}"
    echo "build: $(git -C "$REPO_DIR" log -1 --format='%h %s' 2>/dev/null || echo 'no git')"
} > "$OUT"

i=0
for run in "${RUNS[@]}"; do
    i=$((i + 1))
    switches="$(field "$run" 2)"
    echo
    echo "== run $i of ${#RUNS[@]}: $run: $(field "$run" 4)"
    echo "   switches: ${switches:-none beyond the defaults}"
    if [ -t 0 ]; then
        read -r -p "   Enter to start (the same save and spot; quit the title to go on) " _
    fi
    stamp="playtest-$SESSION-$run"
    status=0
    # (the run's switches as words: NAME=value each)
    # shellcheck disable=SC2086
    env -u VICTORY_FRAMETIME -u VICTORY_FRAMELOG PLAY_STAMP="$stamp" FRAMES=1 VICTORY_ADVISOR_FIRST="${VICTORY_ADVISOR_FIRST:-0}" VICTORY_MEMORY_MAP="${VICTORY_MEMORY_MAP:-0}" $switches \
        "$PLAY_SH" "${DRY[@]}" ${PASS[@]+"${PASS[@]}"} || status=$?
    {
        echo
        echo "== $run (${switches:-baseline}), exit $status"
        if [ -f "$LOG_DIR/play-$stamp.report.txt" ]; then
            cat "$LOG_DIR/play-$stamp.report.txt"
        else
            echo "(no report: the run did not get far enough to write a log)"
        fi
        # Against its run (the baseline unless the table names another), over the last
        # 60 s of each: the minute each run ends with.
        against="$(field "$run" 5)"
        against="${against:-base}"
        against_csv="$LOG_DIR/play-playtest-$SESSION-$against.frametime.csv"
        this_csv="$LOG_DIR/play-$stamp.frametime.csv"
        if [ "$run" = base ]; then
            :
        elif [ "$against" = - ]; then
            echo "frame times: not compared (this run is not timed)"
        elif [ ! -f "$against_csv" ]; then
            echo "frame times: not compared (no $against run before it in this session)"
        elif [ -f "$this_csv" ]; then
            echo "frame times against $against (frames.py compare, the last 60 s of each, ending 2 s before its end):"
            python3 "$FRAMES_PY" compare --a "$against_csv" --b "$this_csv" --last 60 2>&1 || true
        fi
    } >> "$OUT"
done
echo
echo "done: send $OUT"
