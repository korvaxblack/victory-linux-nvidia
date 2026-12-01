//! Host pipelines are made by workers, not by the title thread that first
//! records a draw with them. Translating a shader and the host driver's
//! compile take from milliseconds to seconds each (structurisation of the
//! biggest compute programs ~0.4 s, some driver compiles 3.4 s), and
//! the title's first world frame wants over 1,200 new pipelines: made
//! on its recording threads, that frame took more than 30 s and the
//! title's GPU watchdog ended the run (decision 0007, "Pipelines made off
//! the title's threads").
//!
//! A first use queues the pipeline and waits for it within a budget per
//! frame, so the cheap ones (menus, one-off passes such as a colour-grading
//! bake) are there at once as before; past the budget a draw or dispatch
//! whose pipeline is not ready is dropped, as an untranslated one is.
//!
//! The default budget is half a second per title frame. A pass the title
//! runs only once and whose pipeline takes longer is lost. Passes over the
//! screen (no vertex input, no depth) have workers and a longer budget of
//! their own ([`screen_budget`]): the title fills its lighting tables with
//! such draws once, at the world's first frame, and behind a world's worth of
//! pipelines they were dropped; that run had no lamps and no diffuse light to
//! its end (run textures-d2, the first after a new translation; Belobug
//! 18e57db8 found the same).

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    /// Taken by a worker from [`Queue::slow`].
    was_slow: AtomicBool,
    made: OnceLock<Option<HostPipeline>>,
    /// Signalled when it is made, or given up ([`Pending::lost`]): only its
    /// own waiters wake (Vice-Tay 59c47e63; one condition for all pipelines
    /// woke every thread waiting for any of them at each one made).
    completion: (Mutex<()>, Condvar),
    /// What identifies it across runs (shader containers and state), and
    /// whether a draw or dispatch has requested it yet.
    key: String,
    used: AtomicBool,
    /// A pass over the screen ([`GraphicsState::screen_pass`]) or a confirmed
    /// opening-scene / bake producer that must never sit behind cold RT shaders.
    screen: bool,
    /// Confirmed first-scene / bake producer prepared early even on a cold cache.
    scene_input: bool,
    /// Why this pipeline is intentionally skipped (e.g. RT resolve without BVH).
    left_out: Option<&'static str>,
    /// The last title frame a draw asked for it and found it not made
    /// ([`newest`]).
    asked_frame: AtomicU64,
    /// The worker that was making it ended in the middle ([`worker_ended`]):
    /// it will never be made, and nothing waits for it.
    lost: AtomicBool,
}

/// Whether a compute shader of the pipeline carries `name`, a pipeline from
/// pieces by the book's record of its program (`Shader::has_name`).
fn named(shaders: &[Arc<Shader>], name: &[u8]) -> bool {
    shaders.iter().any(|s| s.stage == "compute" && s.has_name(name))
}

/// Compute shader classes that only feed or walk ray-tracing structures and
/// produce unused work when the structure builder is off and every ray misses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeadRtKind {
    /// `CSComputeSkinning*`: poses animated meshes solely for BVH input.
    /// Non-RT skinning (`CS_PedStandardSkinning*`, `CS_PosOnlyLodSkinning*`,
    /// `computeclothSkinning`) uses different names and never matches.
    Skin,
    /// `CSGenerateHairVB`: generates hair geometry for BVH input.
    Hair,
    /// `CS_ScreenProbes_TraceRays*_BVH*`: traces screen probes against BVH
    /// (voxel and fallback forms do not walk BVH and must keep running).
    ProbeTraceBvh,
    /// `CS_RaytraceVBuffer*` (non-Voxels, non-Fallback): traces reflections
    /// against BVH.
    RaytraceVBuffer,
    /// `CS_Primary_GatherCopy`: primary probe gather/copy (opt-in skip via
    /// `VICTORY_RT_SKIP_GATHER_COPY=1`).
    PrimaryGatherCopy,
}

fn dead_rt_kind(container: &[u8]) -> Option<DeadRtKind> {
    let has = |needle: &[u8]| container.windows(needle.len()).any(|w| w == needle);
    if has(b"CSComputeSkinning") {
        Some(DeadRtKind::Skin)
    } else if has(b"CSGenerateHairVB") {
        Some(DeadRtKind::Hair)
    } else if has(b"CS_ScreenProbes_TraceRays")
        && has(b"_BVH")
        && !has(b"Voxels")
        && !has(b"Fallback")
    {
        Some(DeadRtKind::ProbeTraceBvh)
    } else if has(b"CS_RaytraceVBuffer") && !has(b"Voxels") && !has(b"Fallback") {
        Some(DeadRtKind::RaytraceVBuffer)
    } else if has(b"CS_Primary_GatherCopy") {
        Some(DeadRtKind::PrimaryGatherCopy)
    } else {
        None
    }
}

/// Configuration for opt-in skipping of ray-tracing compute passes while the
/// structure builder is off. Independently selectable from `VICTORY_BVH_NO_HIT`
/// so miss-only shaders and skipped producers can be A/B compared separately
/// against the same baseline; always off when `VICTORY_BVH_BUILDER=1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeadRtPolicy {
    skip_dead: bool,
    skip_gather_copy: bool,
}

impl DeadRtPolicy {
    fn from_env(
        builder_env: Option<&std::ffi::OsStr>,
        skip_dead_env: Option<&std::ffi::OsStr>,
        skip_gather_copy_env: Option<&std::ffi::OsStr>,
    ) -> Self {
        let builder_on = builder_env.is_some_and(|v| v == "1");
        let skip_dead = !builder_on && skip_dead_env.is_some_and(|v| v == "1");
        let skip_gather_copy = !builder_on && skip_gather_copy_env.is_some_and(|v| v == "1");
        Self {
            skip_dead,
            skip_gather_copy,
        }
    }

    fn current() -> Self {
        static POLICY: OnceLock<DeadRtPolicy> = OnceLock::new();
        *POLICY.get_or_init(|| {
            let policy = Self::from_env(
                std::env::var_os("VICTORY_BVH_BUILDER").as_deref(),
                std::env::var_os("VICTORY_RT_SKIP_DEAD").as_deref(),
                std::env::var_os("VICTORY_RT_SKIP_GATHER_COPY").as_deref(),
            );
            if policy.skip_dead || policy.skip_gather_copy {
                tracing::info!(
                    skip_dead = policy.skip_dead,
                    skip_gather_copy = policy.skip_gather_copy,
                    "opt-in ray-tracing compute pass skipping enabled while BVH builder is off"
                );
            }
            policy
        })
    }
}

fn dead_rt_left_out(shaders: &[Arc<Shader>], policy: DeadRtPolicy) -> Option<&'static str> {
    if !policy.skip_dead && !policy.skip_gather_copy {
        return None;
    }
    for shader in shaders {
        if shader.stage != "compute" {
            continue;
        }
        match dead_rt_kind(&shader.container) {
            Some(DeadRtKind::Skin) if policy.skip_dead => {
                return Some("ray-tracing skinning pass without BVH, left out");
            }
            Some(DeadRtKind::Hair) if policy.skip_dead => {
                return Some("ray-tracing hair geometry pass without BVH, left out");
            }
            Some(DeadRtKind::ProbeTraceBvh) if policy.skip_dead => {
                return Some("screen-probe BVH trace pass without BVH, left out");
            }
            Some(DeadRtKind::RaytraceVBuffer) if policy.skip_dead => {
                return Some("ray-tracing vbuffer pass without BVH, left out");
            }
            Some(DeadRtKind::PrimaryGatherCopy) if policy.skip_gather_copy => {
                return Some("primary probe gather-copy pass without BVH, left out");
            }
            _ => {}
        }
    }
    None
}

/// Shader hashes whose pipelines are left out in every build
/// (`VICTORY_LEAVE_OUT=<16 hex digits>[,..]`; `VICTORY_SKIP_PIPELINES` does
/// the same in diagnostics builds only). The decal heap's
/// `CS_DefragHeap_ComputeRelocations` (02384a60fda6f2d0), translatable for
/// 32-lane hosts through host waves that meet by spinning, took 11.85 ms of
/// the card a frame in the first gameplay area (timing run, 2026-11-26).
/// The hashes are those of the title's own containers, and a pipeline made
/// from pieces (`VICTORY_PIPELINE_PIECES=1`) is left out when the title's
/// container of the same program is named (`Shader::is`).
fn leave_out() -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        std::env::var("VICTORY_LEAVE_OUT")
            .unwrap_or_default()
            .split(',')
            .map(|h| h.trim().to_ascii_lowercase())
            .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
            .collect()
    })
}

/// The light in the water's volume, in tiles (`water_shading:CS_TransmissionVolumetrics_Tiled`
/// and `_Tiled_LocalLights`, the title 1.0.2.1): programs of one 64-lane wave a group, which a
/// host of 32-lane waves gets in the wave-wide form only (`victory_shader::emit`, 4 and 7
/// branches taken wave-wide). In that form they leave whole tiles of open water dark, around
/// boats, along shores and under bridges, and take about 15 ms of the card a frame (RTX 5070,
/// runs r_water1 and r_water3 of 2026-11-26: 25 fps with them, 30 without, the blocks gone;
/// fxceless/victory-fork's README of 2026-11-27 names the same two programs and form). Left
/// out there, the water has no light of its own depth (darker, bluer) and no blocks.
/// foxhound 0.2.0-pre.3 fixed the blocks (64-lane programs on 32-lane waves:
/// `VICTORY_LOOPS_WAVE`, `VICTORY_LDS_FIRST_INIT`), so they run now unless
/// `VICTORY_WATER_LIGHT=0` (an empty value, an earlier version's saved OFF, runs them too).
const WATER_LIGHT: [&str; 2] = ["5dc3b25986622949", "6f225b641c5b0708"];

fn water_light_left_out(shaders: &[Arc<Shader>]) -> bool {
    static ASKED: OnceLock<bool> = OnceLock::new();
    *ASKED.get_or_init(|| std::env::var_os("VICTORY_WATER_LIGHT").is_some_and(|v| v == "0"))
        && victory_shader::emit::host_settings()[0] == 32
        && shaders.iter().any(|s| WATER_LIGHT.iter().any(|h| s.is(h)))
}

fn left_out(shaders: &[Arc<Shader>], dead_rt: DeadRtPolicy) -> Option<&'static str> {
    if !leave_out().is_empty() && shaders.iter().any(|s| leave_out().iter().any(|h| s.is(h))) {
        return Some("named in VICTORY_LEAVE_OUT, left out");
    }
    if water_light_left_out(shaders) {
        return Some("the water's tiled light on a host of 32-lane waves, left out (VICTORY_WATER_LIGHT=0)");
    }
    static SKIP_RT_RESOLVE: OnceLock<bool> = OnceLock::new();
    let skip_rt = *SKIP_RT_RESOLVE.get_or_init(|| {
        let builder = std::env::var_os("VICTORY_BVH_BUILDER").is_some_and(|v| v == "1");
        if builder {
            return false;
        }
        // Without BVH, ~1,000 CS_RaytracingResolve shaders shade no hits while
        // clogging the cold compiler queue; skip unless VICTORY_RT_RESOLVE=1.
        std::env::var_os("VICTORY_RT_RESOLVE").is_none_or(|v| v == "0")
    });
    if skip_rt && named(shaders, b"CS_RaytracingResolve") {
        return Some("shades ray-tracing hits without BVH, left out");
    }
    // The screen probes' ray activation runs without the structure builder
    // too: left out, the probes kept stale values and surfaces lit mostly by
    // them took a magenta or violet cast (papers on a wall, irises), at no
    // frame-rate gain (bisected and measured by a tester, issue #2 of the
    // public repository, 2026-11-27). `VICTORY_ACTIVATE_RAYS=0`: left out,
    // as before.
    static SKIP_ACTIVATE_RAYS: OnceLock<bool> = OnceLock::new();
    let skip_activate =
        *SKIP_ACTIVATE_RAYS.get_or_init(|| std::env::var_os("VICTORY_ACTIVATE_RAYS").is_some_and(|v| v == "0"));
    if skip_activate && named(shaders, b"CS_ScreenProbes_ActivateRays") {
        return Some("ray activation shader without BVH, left out");
    }
    if let Some(reason) = dead_rt_left_out(shaders, dead_rt) {
        return Some(reason);
    }
    None
}

/// The programs of the first scene's producers, by the hashes of the title's
/// own containers (`Shader::is` also matches them when made from pieces); the
/// heads' blend-shape map among them ([`scene_input`]).
const SCENE_INPUT: [&str; 7] = [
    "970c4fbb3b017c0e",
    "068c90badc86f1fd",
    "e4a7e088c7780ce8",
    "ebe4e53f031f5249",
    "2cc4c197ee29e291",
    "369cbe906ea72764",
    HEAD_BLEND_SHAPE_MAP,
];

/// Confirmed first-scene producers. Prepare these at creation even on a cold
/// launch so cutscene lighting, tiling, and bakes never miss their first frame.
///
/// `61e54e90adccaf6a` is the compute program that builds the heads' blend-shape
/// map, which the title dispatches once: a dispatch dropped while its pipeline
/// was still being made left the faces without their skin, eyes and teeth
/// floating (the pipeline was made 29.8 s after its first bind on an RTX 4090,
/// TaynanGT/Vice-Tay#372; avatarmanz/VIctory-7900XTX#166). Made at creation it
/// was ready 48 s before that bind there.
fn scene_input(shaders: &[Arc<Shader>]) -> bool {
    shaders.iter().any(|s| {
        SCENE_INPUT
            .iter()
            .chain(crate::draw::BAKE_PIXEL_SHADERS.iter())
            .any(|h| s.is(h))
    })
}

/// The compute program that builds the heads' blend-shape map ([`scene_input`]).
const HEAD_BLEND_SHAPE_MAP: &str = "61e54e90adccaf6a";

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        Self::new_with(shaders, graphics, DeadRtPolicy::current())
    }

    fn new_with(
        shaders: Vec<Arc<Shader>>,
        graphics: Option<Box<GraphicsState>>,
        dead_rt: DeadRtPolicy,
    ) -> Pending {
        let mut key = blake3::Hasher::new();
        for s in &shaders {
            key.update(s.stage.as_bytes());
            key.update(s.hash.as_bytes());
        }
        key.update(graphics.as_ref().map(|g| g.describe()).unwrap_or_default().as_bytes());
        let scene_input = scene_input(&shaders);
        let screen = (graphics.as_ref().is_some_and(|g| g.screen_pass())
            && shaders.iter().all(|s| s.stage != "mesh"))
            || scene_input;
        let left_out = left_out(&shaders, dead_rt);
        Pending {
            screen,
            scene_input,
            left_out,
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            was_slow: AtomicBool::new(false),
            asked_frame: AtomicU64::new(0),
            lost: AtomicBool::new(false),
            made: OnceLock::new(),
            completion: (Mutex::new(()), Condvar::new()),
            key: key.finalize().to_hex()[..32].to_owned(),
            used: AtomicBool::new(false),
        }
    }

    pub(super) fn key(&self) -> &str {
        &self.key
    }

    fn make(&self) {
        self.make_with(|| {
            let began = Instant::now();
            let made = HostPipeline::new(&self.shaders, self.graphics.as_deref());
            super::library::note_time(&self.key, began.elapsed().as_millis() as u64);
            made
        });
    }

    fn make_with(&self, build: impl FnOnce() -> Option<HostPipeline>) {
        self.made.get_or_init(|| {
            // A failed translation must complete this queue entry and wake its waiters:
            // a panic left `made` empty for ever and the worker thread gone with it.
            match catch_unwind(AssertUnwindSafe(build)) {
                Ok(pipeline) => pipeline,
                Err(_) => {
                    tracing::warn!(shaders = ?self.shaders, "host pipeline build panicked");
                    None
                }
            }
        });
        let (lock, done) = &self.completion;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
}

/// Why a pipeline has no host pipeline (diagnostics): left out on purpose
/// ([`left_out`]), its shaders that do not translate, else "refused" or
/// "being made"; `None` if it has one. (A pipeline left out is never made:
/// it was counted as "being made" in every frame, some 630 indirect
/// ray-tracing resolves a frame in gameplay, while no pipeline was queued.)
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    if let Some(why) = p.left_out {
        return Some(format!("left out on purpose: {why}"));
    }
    match p.made.get() {
        Some(Some(_)) => None,
        None if p.lost.load(Ordering::Relaxed) => Some(format!("lost, its making ended the worker {:?}", p.shaders)),
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                // (a shader from pieces also names the title's containers of
                // its program, the hashes the title's own runs report)
                .map(|s| match s.stands_for() {
                    [] => format!("{} {}", s.stage, s.hash),
                    stock => format!("{} {} (for {})", s.stage, s.hash, stock.join(", ")),
                })
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// The hashes of the shaders `p` is made of.
pub(crate) fn hashes(p: &Pending) -> String {
    let hashes: Vec<&str> = p.shaders.iter().map(|s| s.hash.as_str()).collect();
    hashes.join("+")
}

/// Waiting allowed per title frame, over all threads.
fn wait_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_PIPELINE_WAIT_MS")
            .ok()
            .and_then(|value| value.trim().parse::<u64>().ok())
            .unwrap_or(500);
        tracing::info!(millis, "host pipeline wait budget per frame");
        Duration::from_millis(millis)
    })
}

/// As [`wait_budget`], for passes over the screen (`VICTORY_SCREEN_WAIT_MS`,
/// 10 s; 0: like the others). Below the title's 30 s watchdog.
fn screen_budget() -> Duration {
    static BUDGET: OnceLock<Duration> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let millis = std::env::var("VICTORY_SCREEN_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(10_000);
        Duration::from_millis(millis)
    })
}

/// Whether passes over the screen go before the others.
fn screens_first() -> bool {
    !screen_budget().is_zero()
}

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Draws and dispatches (direct and indirect) asked of a pipeline left out on
/// purpose ([`left_out`]), since the last [`take_left_out`].
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);

/// See [`LEFT_OUT`] (for the frame line).
pub(crate) fn take_left_out() -> u64 {
    LEFT_OUT.swap(0, Ordering::Relaxed)
}

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        LEFT_OUT.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    if p.lost.load(Ordering::Relaxed) {
        return None;
    }
    // A still-pending pipeline was requested by the title too. Prewarm it
    // on the next launch, even if this run never got to use it.
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    if p.made.get().is_none() {
        let frame = crate::frame::current();
        p.asked_frame.store(frame, Ordering::Relaxed);
        start(p, REQUESTED);
        if p.graphics.is_none() && compute_waits() && compute_room(frame) {
            // Made here, or waited for while a worker makes it.
            let began = Instant::now();
            make_or_wait(p);
            compute_spent(frame, began.elapsed());
        } else {
            wait(p, crate::frame::current());
        }
    }
    p.made.get()?.as_ref()
}

/// The host pipeline if it is made; otherwise queues it (on first use) and
/// returns `None` at once, for a draw that has another pipeline to fall back
/// on meanwhile.
pub(crate) fn made_or_start(p: &Arc<Pending>) -> Option<&HostPipeline> {
    if p.left_out.is_some() {
        return None;
    }
    if !p.used.load(Ordering::Relaxed) && !p.used.swap(true, Ordering::Relaxed) {
        super::library::note_used(&p.key);
    }
    match p.made.get() {
        Some(made) => made.as_ref(),
        None => {
            start(p, REQUESTED);
            None
        }
    }
}

/// Whether a dispatch waits for its compute pipeline until it is made,
/// whatever the frame's budget ([`wait_budget`]); a draw still waits within
/// the budget and is dropped while its pipeline is not there.
///
/// A dropped draw is drawn again in the next frame. A dropped dispatch may
/// not be: the title runs some compute passes once, when a scene changes
/// (a buffer reset or cleared), and what they leave is read for as long as
/// the scene lasts. In the prison corridor a compute program met for the
/// first time took 4.4 s to make on a 16 GB machine; its one dispatch was
/// dropped after the half second of budget, and the windows of the room
/// before stayed blended over the whole picture for minutes (run 195).
/// A wait of seconds once (the pipeline library has it on the next run)
/// against a picture wrong until the scene ends.
/// On by default; `VICTORY_PIPELINE_COMPUTE_WAIT=0`: within the budget, as
/// before.
fn compute_waits_most() -> Duration {
    static MOST: OnceLock<Duration> = OnceLock::new();
    *MOST.get_or_init(|| {
        let ms = std::env::var("VICTORY_PIPELINE_COMPUTE_WAIT_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(3000);
        Duration::from_millis(ms)
    })
}

/// The frame [`compute_spent`] counts for, and what its dispatches waited
/// for their compute pipelines so far.
static COMPUTE_SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));

/// Whether a dispatch of `frame` may still wait for its compute pipeline
/// until it is made: a frame waits at most [`compute_waits_most`] for all of
/// them together (`VICTORY_PIPELINE_COMPUTE_WAIT_MS`, 3000), then within the
/// ordinary budget. On a first run, with nothing in the pipeline library,
/// one frame of the prologue met dozens of compute programs and made them
/// one after the other for over 30 s; the title's own watchdog ends the game
/// when its frames stop that long (the access violation at
/// `+0x23cf683`, #1031, #1428).
fn compute_room(frame: u64) -> bool {
    let mut spent = COMPUTE_SPENT.lock().unwrap_or_else(|e| e.into_inner());
    if spent.0 != frame {
        *spent = (frame, Duration::ZERO);
    }
    spent.1 < compute_waits_most()
}

/// `took` was waited by a dispatch of `frame` for its compute pipeline.
fn compute_spent(frame: u64, took: Duration) {
    let mut spent = COMPUTE_SPENT.lock().unwrap_or_else(|e| e.into_inner());
    if spent.0 != frame {
        *spent = (frame, Duration::ZERO);
    }
    spent.1 += took;
    if spent.1 >= compute_waits_most() && spent.1 - took < compute_waits_most() {
        tracing::info!(frame, waited_ms = spent.1.as_millis() as u64, "compute pipelines: this frame waited its most for them; the rest are made by the workers");
    }
}

fn compute_waits() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_COMPUTE_WAIT").is_none_or(|v| v != "0"))
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker
/// that is making it); whether it has a host pipeline.
pub(crate) fn now(p: &Arc<Pending>) -> bool {
    if p.left_out.is_some() || p.lost.load(Ordering::Relaxed) {
        return false;
    }
    make_or_wait(p);
    p.made.get().is_some_and(|made| made.is_some())
}

/// Makes `p` on this thread if it is not made yet (waiting for a worker that
/// is making it), or, with the workers watched ([`watched`]), waits for a
/// worker to make it or to be lost making it.
///
/// Under Wine a making that runs the host out of stack ends the thread it is
/// on, with no word (see [`watch`]): made here, that would be the title's
/// thread or the submitting one; waited for here while a worker made it, the
/// worker's end would leave `made` neither set nor free, and this thread
/// waiting on it for good.
fn make_or_wait(p: &Arc<Pending>) {
    if !workers() || !watched() {
        p.make();
        return;
    }
    start(p, REQUESTED);
    let (lock, done) = &p.completion;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() && !p.lost.load(Ordering::Relaxed) {
        held = done.wait(held).unwrap_or_else(|e| e.into_inner());
    }
}

/// At the title's creation of a pipeline: starts it at once if an earlier
/// run drew with it (during loading, so the world's first frames find it),
/// or if it is a confirmed opening-scene / bake producer.
pub(crate) fn early(p: &Arc<Pending>) {
    if p.left_out.is_some() {
        return;
    }
    if !p.shaders.is_empty() && (p.scene_input || super::library::wanted_early(&p.key)) {
        super::library::EARLY.fetch_add(1, Ordering::Relaxed);
        start(p, if p.scene_input { REQUESTED } else { EARLY });
    }
}

/// Whether the frame's budget is one for all threads together: a thread
/// that waits takes what is left of it and gives back what it did not
/// use. Counted only when a wait had ended, the budget was one per thread:
/// each of the title's five recording threads began its first wait of a
/// frame with nothing counted yet and waited the whole half second, 2.5 s
/// of waiting in every frame in which pipelines were being made (runs
/// 34-49: "2504 ms waiting for pipelines" in each such frame).
/// On by default; `VICTORY_PIPELINE_WAIT_SHARED=0` counts as before.
fn shared_budget() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_WAIT_SHARED").is_none_or(|v| v != "0"))
}

/// What a wait for a pipeline of frame `frame` may take of the frame's
/// budget `budget`, `spent` being the frame the budget belongs to and what was
/// waited of it (taken now with `shared`). A recording thread samples its
/// frame before it takes the budget's lock: one that comes with an older
/// frame than the budget's waits for nothing. It reset the budget to its
/// own frame, and the newer frame then spent it again (mandy 233602088).
fn reserve_frame_wait(
    spent: &mut (u64, Duration),
    frame: u64,
    budget: Duration,
    shared: bool,
) -> Duration {
    if frame < spent.0 {
        return Duration::ZERO;
    }
    if frame > spent.0 {
        *spent = (frame, Duration::ZERO);
    }
    let left = budget.saturating_sub(spent.1);
    if shared {
        spent.1 += left;
    }
    left
}

/// Waits for `p` while frame `frame` has budget left.
fn wait(p: &Pending, frame: u64) {
    let screen = p.screen && screens_first();
    let budget = if screen { screen_budget() } else { wait_budget() };
    if budget.is_zero() {
        return;
    }
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now); of the passes over the screen too.
    static SPENT: [Mutex<(u64, Duration)>; 2] = [const { Mutex::new((0, Duration::ZERO)) }; 2];
    let spent_of = &SPENT[usize::from(screen)];
    let shared = shared_budget();
    let left = {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        reserve_frame_wait(&mut spent, frame, budget, shared)
    };
    if left.is_zero() {
        return;
    }
    if awaited_first() {
        promote(p);
    }
    let started = Instant::now();
    let (lock, done) = &p.completion;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() && !p.lost.load(Ordering::Relaxed) {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
    drop(held);
    let waited = started.elapsed().min(left);
    if screen && waited > Duration::from_millis(500) {
        tracing::info!(
            ms = waited.as_millis() as u64,
            made = p.made.get().is_some(),
            shaders = ?p.shaders,
            "a pass over the screen was waited for (VICTORY_SCREEN_WAIT_MS=0: dropped past half a second a frame)"
        );
    }
    {
        let mut spent = spent_of.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            if shared {
                spent.1 = spent.1.saturating_sub(left - waited);
            } else {
                spent.1 += waited;
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

/// Whether a pipeline a frame waits for goes before the others asked for
/// ([`AWAITED`]; `VICTORY_PIPELINE_AWAITED=0`: in the order asked, as
/// before). A draw's pipeline went to the back of the queue, and its frame
/// waited its budget for it with all those asked before still ahead: on a
/// first visit to the world about 1,700 were queued at once (562 of them
/// took over a second each), and every frame waited its whole budget for a
/// pipeline a thousand others stood before, then dropped its draws anyway:
/// 0.35 fps for three and a half minutes (mandy ffd3681b2, RTX 3080, 8
/// workers). Frames on a cold cache still wait up to their budget; the waits
/// now end with the pipeline made, so a frame spends it on pipelines it then
/// draws.
fn awaited_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_AWAITED").is_none_or(|v| v != "0"))
}

/// Moves `p`, asked for and not taken by a worker yet, to the front of its
/// list as a frame begins to wait for it ([`Queue::promote`]). A frame
/// waiting again for one moved already or being made takes no lock.
fn promote(p: &Pending) {
    if p.queue_state.load(Ordering::Relaxed) == REQUESTED {
        QUEUE.lock().unwrap_or_else(|e| e.into_inner()).promote(p);
    }
}

const NOT_QUEUED: u8 = 0;
const EARLY: u8 = 1;
const REQUESTED: u8 = 2;
/// Requested, and a frame waits for it: at the front of its list, after
/// those awaited before it ([`Queue::promote`]).
const AWAITED: u8 = 3;
const MAKING: u8 = 4;

/// How many workers may make pipelines at once that are known to take long
/// and that no draw has asked for: a quarter of them. On a fresh cache (a
/// change of the translator or the driver) the early list begins with
/// programs that take tens of seconds each: all 16 workers were in them
/// through the whole of the title's loading, 97 pipelines made in 20 s, and
/// the first minute and a half of the world ran at 0.5 to 1.6 s a frame,
/// dropping up to 2,900 draws a frame (run shaders-1).
/// `VICTORY_PIPELINE_SLOW=0`: in the order the title creates them, as before.
fn slow_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if std::env::var_os("VICTORY_PIPELINE_SLOW").is_some_and(|v| v == "0") {
            usize::MAX
        } else {
            (worker_count(None, std::thread::available_parallelism().map_or(2, |n| n.get())) / 4).max(1)
        }
    })
}

struct Queue {
    /// Requested passes over the screen: before all others, and the only ones
    /// [`SCREEN_WORKERS`] take.
    screen: VecDeque<Arc<Pending>>,
    early: VecDeque<Arc<Pending>>,
    /// Those of the early ones known to take long, and how many of them are
    /// being made ([`slow_limit`]).
    slow: VecDeque<Arc<Pending>>,
    slow_now: usize,
    requested: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            screen: VecDeque::new(),
            early: VecDeque::new(),
            slow: VecDeque::new(),
            slow_now: 0,
            requested: VecDeque::new(),
        }
    }

    /// Queues an unrequested pipeline or promotes one queued at creation.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        self.push_as(p, priority, slow_limit() != usize::MAX && super::library::slow(&p.key))
    }

    fn push_as(&mut self, p: &Arc<Pending>, priority: u8, slow: bool) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED && p.screen && screens_first() {
            self.screen.push_back(p.clone());
        } else if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else if slow {
            self.slow.push_back(p.clone());
        } else {
            self.early.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    /// Moves `p` from its place among those asked for to the front, after
    /// those awaited before it; whether it moved (not if a worker has it, it
    /// is not asked for, or it was moved already). Behind the earlier ones,
    /// not before them: taken in turn, none waits for ever. A make a worker
    /// has begun goes on: the next free worker takes this one.
    fn promote(&mut self, p: &Pending) -> bool {
        if p.queue_state.load(Ordering::Relaxed) != REQUESTED {
            return false;
        }
        let list = if p.screen && screens_first() {
            &mut self.screen
        } else {
            &mut self.requested
        };
        let Some(at) = list.iter().position(|q| std::ptr::eq(Arc::as_ptr(q), p)) else {
            return false;
        };
        let Some(q) = list.remove(at) else {
            return false;
        };
        q.queue_state.store(AWAITED, Ordering::Relaxed);
        let front = list
            .iter()
            .position(|q| q.queue_state.load(Ordering::Relaxed) != AWAITED)
            .unwrap_or(list.len());
        list.insert(front, q);
        true
    }

    fn pop(&mut self, screens_only: bool, slow_limit: usize) -> Option<Arc<Pending>> {
        // An early entry can have been promoted and claimed already.
        let unclaimed = |list: &mut VecDeque<Arc<Pending>>| {
            std::iter::from_fn(|| list.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == EARLY)
        };
        let mut p = self.screen.pop_front();
        if p.is_none() && !screens_only {
            p = newest(&mut self.requested).or_else(|| unclaimed(&mut self.early));
            if p.is_none() && self.slow_now < slow_limit {
                p = unclaimed(&mut self.slow);
                if let Some(p) = &p {
                    p.was_slow.store(true, Ordering::Relaxed);
                    self.slow_now += 1;
                }
            }
        }
        let p = p?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

/// `VICTORY_PIPELINE_NOW_FIRST=1`: of the requested pipelines, the first
/// one a draw of this frame or the one before asked for, else the oldest.
/// In the order asked alone, a cold library had the world's requests waiting
/// 10 to 175 s behind requests of scenes the title had already left, and the
/// frame on screen got none of its own until those were made. Off: in the
/// order asked, as before.
fn now_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PIPELINE_NOW_FIRST").is_some_and(|v| v == "1"))
}

fn newest(list: &mut VecDeque<Arc<Pending>>) -> Option<Arc<Pending>> {
    if !now_first() {
        return list.pop_front();
    }
    let since = crate::frame::current().saturating_sub(1);
    let at = list.iter().position(|p| p.asked_frame.load(Ordering::Relaxed) >= since);
    match at {
        Some(at) => list.remove(at),
        None => list.pop_front(),
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Start or promote work for a draw without waiting behind the entire early
/// list. Queue changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    if p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            p.make();
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        // (One woken could be a worker that takes passes over the screen
        // alone: it would leave the pipeline to nobody.)
        AVAILABLE.notify_all();
    }
}

/// Workers that make passes over the screen alone, besides the others.
const SCREEN_WORKERS: usize = 2;

fn next(screens_only: bool) -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop(screens_only, slow_limit()) {
            return p;
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: `asked` (`VICTORY_PIPELINE_WORKERS`, 1 to
/// 64), else two thirds of the logical processors, 2 to 16. They run below the
/// title's own threads, and a cold cache queues hundreds at once.
fn worker_count(asked: Option<usize>, processors: usize) -> usize {
    worker_count_for(asked, processors, false)
}

fn worker_count_for(asked: Option<usize>, processors: usize, limited_ram: bool) -> usize {
    match asked {
        Some(n) => n.clamp(1, 64),
        None if limited_ram => (processors * 3 / 4).clamp(2, 8),
        None => (processors * 2 / 3).clamp(2, 16),
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count_for(
            std::env::var("VICTORY_PIPELINE_WORKERS")
                .ok()
                .and_then(|v| v.trim().parse().ok()),
            std::thread::available_parallelism().map_or(2, |n| n.get()),
            crate::residency::limited_host_ram(),
        );
        tracing::info!(workers, "pipeline workers");
        let screens = if screens_first() { SCREEN_WORKERS } else { 0 };
        let stack = worker_stack();
        let mut started = Vec::new();
        for i in 0..workers + screens {
            let screens_only = i >= workers;
            match spawn_worker(i, screens_only, stack) {
                Ok(worker) => {
                    started.push((i, screens_only, worker));
                    running = true;
                }
                Err(e) => tracing::warn!(error = %e, "no pipeline worker"),
            }
        }
        if on_wine() && std::env::var_os("VICTORY_PIPELINE_WATCH").is_none_or(|v| v != "0") {
            // A wait covers at most 64 threads: a watcher for each 64 workers.
            while !started.is_empty() {
                let rest = started.split_off(started.len().min(64));
                watch(std::mem::replace(&mut started, rest), stack);
            }
        }
        running
    })
}

/// The stack of a worker, if asked for (`VICTORY_PIPELINE_STACK_MB`; unset:
/// the standard library's 2 MiB), for looking into workers whose stack runs
/// out ([`watch`]). From anoyarou/VIctory-RDNA4-linux `17061a2c`, where the
/// programs that ended their worker under Wine did so with 64 MiB and 1 GiB as
/// with 2 MiB: no other size is the default.
fn worker_stack() -> Option<usize> {
    let megabytes = std::env::var("VICTORY_PIPELINE_STACK_MB").ok().and_then(|v| v.trim().parse::<usize>().ok())?;
    tracing::info!(megabytes, "pipeline workers' stacks (VICTORY_PIPELINE_STACK_MB)");
    Some(megabytes.clamp(1, 1024) << 20)
}

/// [`worker_stack`], read once: for threads beside the workers that translate
/// as they do (`pieces::aside`).
pub(super) fn stack() -> Option<usize> {
    static STACK: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *STACK.get_or_init(worker_stack)
}

/// What each worker is making now, by its number ([`worker_ended`]).
static NOW: Mutex<Vec<Option<Arc<Pending>>>> = Mutex::new(Vec::new());

/// Whether a watcher of the workers runs ([`watch`]).
static WATCHED: AtomicBool = AtomicBool::new(false);

fn watched() -> bool {
    WATCHED.load(Ordering::Relaxed)
}

/// Worker `i` notes what it makes ([`NOW`]).
fn making(i: usize, p: Option<Arc<Pending>>) {
    let mut now = NOW.lock().unwrap_or_else(|e| e.into_inner());
    if now.len() <= i {
        now.resize(i + 1, None);
    }
    now[i] = p;
}

/// Worker `i`: takes pipelines from the queue and makes them, for as long as
/// the process runs.
fn spawn_worker(i: usize, screens_only: bool, stack: Option<usize>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let mut builder = std::thread::Builder::new().name(format!("victory-pipelines-{i}"));
    if let Some(bytes) = stack {
        builder = builder.stack_size(bytes);
    }
    builder.spawn(move || {
        // Below the title's own threads (loading, recording),
        // and the streaming one, which is below normal itself
        // (`VICTORY_PIPELINE_LOWEST=0`: level with it, as before).
        let lowest = !screens_only && std::env::var_os("VICTORY_PIPELINE_LOWEST").is_none_or(|v| v != "0");
        if !screens_only {
            crate::cores::keep_off_the_frames_cores("victory-pipelines");
        }
        // SAFETY: a plain call on our own thread.
        unsafe {
            use windows::Win32::System::Threading::*;
            let priority = if lowest { THREAD_PRIORITY_LOWEST } else { THREAD_PRIORITY_BELOW_NORMAL };
            let _ = SetThreadPriority(GetCurrentThread(), priority);
        }
        loop {
            let p = next(screens_only);
            making(i, Some(p.clone()));
            p.make();
            making(i, None);
            if p.was_slow.load(Ordering::Relaxed) {
                let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                queue.slow_now -= 1;
                AVAILABLE.notify_all();
            }
            if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
                drained();
            } else {
                super::library::save_while_busy();
            }
        }
    })
}

/// Worker `i` ended: the pipeline it was making, if any, is given up
/// ([`Pending::lost`]), the queue's counts let go of it and its waiters woken.
fn worker_ended(i: usize) -> Option<Arc<Pending>> {
    let p = NOW.lock().unwrap_or_else(|e| e.into_inner()).get_mut(i).and_then(Option::take)?;
    p.lost.store(true, Ordering::Relaxed);
    if p.was_slow.load(Ordering::Relaxed) {
        let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        queue.slow_now = queue.slow_now.saturating_sub(1);
        AVAILABLE.notify_all();
    }
    let _ = WAITING.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1));
    {
        let (lock, done) = &p.completion;
        let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
        done.notify_all();
    }
    Some(p)
}

/// Under Wine: watches `workers`, and when one ends, which only the host can
/// have done, gives up the pipeline it was making ([`worker_ended`]) and
/// starts another worker in its place (`VICTORY_PIPELINE_WATCH=0`: not
/// watched, as before). From anoyarou/VIctory-RDNA4-linux `17061a2c`.
///
/// Wine ends a thread whose stack has run out with no word (unless its `err`
/// channel is on: "virtual_setup_exception stack overflow"), where Windows
/// ends the process. The host's `CreatePipelineState` is vkd3d-proton's
/// there, which turns the shader into the host's form on the calling thread,
/// and for six compute programs of the first scene (on RDNA4's tree) that ran
/// out of any stack. The pipeline then stayed "being made" for good, every
/// frame that used it waited its whole budget ([`wait`]: 250 of 271 ms a
/// frame there, 287 -> 47.9 ms with this), and the workers were gone.
fn watch(mut workers: Vec<(usize, bool, std::thread::JoinHandle<()>)>, stack: Option<usize>) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{INFINITE, WaitForMultipleObjects};
    let watching = std::thread::Builder::new().name("victory-pipelines-watch".into()).spawn(move || {
        while !workers.is_empty() {
            let handles: Vec<HANDLE> = workers.iter().map(|w| HANDLE(w.2.as_raw_handle())).collect();
            // SAFETY: the handles of threads we hold, which stay open while we do.
            let ended = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            let k = ended.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if k >= workers.len() {
                tracing::warn!(?ended, "the pipeline workers are watched no more");
                return;
            }
            let (i, screens_only, _gone) = workers.swap_remove(k);
            match worker_ended(i) {
                Some(p) => tracing::warn!(
                    worker = i,
                    shaders = ?p.shaders,
                    "a host pipeline's making ended its worker (under Wine: the host ran out of stack?): the title goes without this pipeline"
                ),
                None => tracing::warn!(worker = i, "a pipeline worker ended with no pipeline in the making"),
            }
            match spawn_worker(i, screens_only, stack) {
                Ok(worker) => workers.push((i, screens_only, worker)),
                Err(e) => tracing::warn!(error = %e, worker = i, "no pipeline worker in its place"),
            }
        }
    });
    match watching {
        Ok(_) => WATCHED.store(true, Ordering::Relaxed),
        Err(e) => tracing::warn!(error = %e, "the pipeline workers are not watched"),
    }
}

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: logged after a batch of 10 or more, and
/// the cache saved (at most every 20 s).
fn drained() {
    use super::library::{EARLY, LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::info!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            started_early = EARLY.load(Ordering::Relaxed),
            "host pipelines all made"
        );
    }
    super::library::save(false);
}

/// Whether the host is Wine (its ntdll says which version). From
/// anoyarou/VIctory-RDNA4-linux `pipeline/make.rs`.
pub(crate) fn on_wine() -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
    static WINE: OnceLock<bool> = OnceLock::new();
    // SAFETY: plain lookups in ntdll, always loaded.
    *WINE.get_or_init(|| unsafe {
        GetModuleHandleA(windows::core::s!("ntdll.dll"))
            .is_ok_and(|ntdll| GetProcAddress(ntdll, windows::core::s!("wine_get_version")).is_some())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_follows_the_processors_and_the_switch() {
        assert_eq!(worker_count(None, 1), 2);
        assert_eq!(worker_count(None, 24), 16);
        assert_eq!(worker_count(None, 64), 16);
        assert_eq!(worker_count(Some(0), 24), 1);
        assert_eq!(worker_count(Some(20), 24), 20);
        assert_eq!(worker_count_for(None, 8, true), 6);
        assert_eq!(worker_count_for(None, 16, true), 8);
        assert_eq!(worker_count_for(None, 24, true), 8);
        assert_eq!(worker_count_for(Some(12), 8, true), 12);
    }

    /// A pipeline whose worker ended making it is not waited for: not by a
    /// draw within the frame's budget, not by a first use.
    #[test]
    fn a_lost_pipeline_is_not_waited_for() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        p.lost.store(true, Ordering::Relaxed);
        let started = Instant::now();
        wait(&p, u64::MAX - 7);
        assert!(started.elapsed() < Duration::from_millis(100), "{:?}", started.elapsed());
        assert!(ready(&p).is_none());
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED, "a lost pipeline is not queued again");
        assert!(!now(&p));
        assert!(p.made.get().is_none());
    }

    /// A pipeline made wakes the threads waiting for it; another made
    /// meanwhile does not make it (Vice-Tay 59c47e63).
    #[test]
    fn completed_pipeline_wakes_its_waiters() {
        let pending = Pending::new(Vec::new(), None);
        let other = Pending::new(Vec::new(), None);
        std::thread::scope(|scope| {
            let (ready, entered) = std::sync::mpsc::channel();
            let mut waiters = Vec::new();
            for _ in 0..4 {
                let ready = ready.clone();
                let p = &pending;
                waiters.push(scope.spawn(move || {
                    let (lock, done) = &p.completion;
                    let guard = lock.lock().unwrap();
                    ready.send(()).unwrap();
                    let (_held, _) =
                        done.wait_timeout_while(guard, Duration::from_secs(2), |_| p.made.get().is_none()).unwrap();
                    assert!(matches!(p.made.get(), Some(None)));
                }));
            }
            for _ in 0..4 {
                entered.recv().unwrap();
            }
            other.make_with(|| None);
            assert!(pending.made.get().is_none());
            pending.make_with(|| None);
            for waiter in waiters {
                waiter.join().unwrap();
            }
        });
    }

    /// A worker that ends while making a pipeline: the pipeline is given up
    /// and whoever waits for it, budget or none, is woken at once.
    #[test]
    fn an_ended_worker_gives_up_its_pipeline_and_wakes_its_waiters() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        // A worker number no real worker has.
        let i = 4096;
        making(i, Some(p.clone()));
        let (tx, rx) = std::sync::mpsc::channel();
        let waiting = p.clone();
        let waiter = std::thread::spawn(move || {
            // As `make_or_wait` waits, with no budget.
            let (lock, done) = &waiting.completion;
            let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
            while waiting.made.get().is_none() && !waiting.lost.load(Ordering::Relaxed) {
                held = done.wait(held).unwrap_or_else(|e| e.into_inner());
            }
            drop(held);
            tx.send(()).unwrap();
        });
        std::thread::sleep(Duration::from_millis(50));
        let given_up = worker_ended(i).expect("the pipeline it was making");
        assert!(Arc::ptr_eq(&given_up, &p));
        assert!(p.lost.load(Ordering::Relaxed));
        rx.recv_timeout(Duration::from_secs(5)).expect("the waiter woke");
        waiter.join().unwrap();
        // Nothing in the making any more: a second end gives nothing up.
        assert!(worker_ended(i).is_none());
    }

    /// A first use queues the pipeline and, within the budget, gets the
    /// worker's answer (here: no host pipeline for no shaders).
    #[test]
    fn first_use_is_made_by_a_worker() {
        let p = Arc::new(Pending::new(Vec::new(), None));
        assert!(ready(&p).is_none());
        assert_ne!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        let started = Instant::now();
        while p.made.get().is_none() && started.elapsed() < Duration::from_secs(10) {
            std::thread::yield_now();
        }
        assert!(matches!(p.made.get(), Some(None)));
    }

    /// A panic inside a build must not take the worker thread with it, nor
    /// leave the queue entry open for ever.
    #[test]
    fn a_panicking_pipeline_is_refused_and_the_worker_continues() {
        let bad = Arc::new(Pending::new(Vec::new(), None));
        let good = Arc::new(Pending::new(Vec::new(), None));
        let failed = bad.clone();
        let next = good.clone();
        let worker = std::thread::spawn(move || {
            failed.make_with(|| panic!("synthetic pipeline build panic"));
            next.make_with(|| None);
        });

        worker.join().expect("the pipeline worker should survive");
        assert!(matches!(bad.made.get(), Some(None)));
        assert!(matches!(good.made.get(), Some(None)));

        bad.make_with(|| panic!("the refused pipeline should stay complete"));
        assert!(matches!(bad.made.get(), Some(None)));
    }

    /// A pipeline left out on purpose (a ray-tracing resolve without the structure builder)
    /// is never queued, so never made: it is counted as left out, and named so, not as
    /// "being made" (some 630 indirect dispatches a frame were, in every gameplay frame).
    #[test]
    fn pipelines_left_out_are_counted_and_never_queued() {
        let mut p = Pending::new(Vec::new(), None);
        p.left_out = Some("shades ray-tracing hits without BVH, left out");
        let p = Arc::new(p);
        let before = LEFT_OUT.load(Ordering::Relaxed);
        assert!(ready(&p).is_none());
        assert!(ready(&p).is_none());
        assert!(!now(&p));
        assert_eq!(p.queue_state.load(Ordering::Relaxed), NOT_QUEUED);
        assert!(p.made.get().is_none());
        assert!(LEFT_OUT.load(Ordering::Relaxed) >= before + 2);
        #[cfg(feature = "diagnostics")]
        assert_eq!(
            missing(&p).as_deref(),
            Some("left out on purpose: shades ray-tracing hits without BVH, left out")
        );
    }

    /// The heads' blend-shape map is a first-scene producer: started when the
    /// title creates its pipeline, first in the workers' queue, and its dispatch
    /// waits with the passes over the screen's budget, not the ordinary one.
    #[test]
    fn the_head_blend_shape_map_is_made_at_creation() {
        let shader = |hash: &str| {
            Arc::new(Shader {
                stage: "compute",
                hash: hash.to_owned(),
                container: Vec::new(),
                #[cfg(windows)]
                ambient: None,
                #[cfg(windows)]
                program: None,
                #[cfg(windows)]
                stock: OnceLock::new(),
                #[cfg(windows)]
                translated: OnceLock::new(),
                #[cfg(windows)]
                masked: false,
                #[cfg(windows)]
                masked_twin: OnceLock::new(),
            })
        };
        let head = Pending::new(vec![shader(HEAD_BLEND_SHAPE_MAP)], None);
        assert!(head.scene_input && head.screen, "made at creation, with the screen passes' budget");
        let other = Pending::new(vec![shader("0123456789abcdef")], None);
        assert!(!other.scene_input && !other.screen);
    }

    #[test]
    fn pending_pipeline_is_recorded_for_the_next_launch() {
        let mut p = Pending::new(Vec::new(), None);
        p.key = "pending-pipeline-test".to_owned();
        // Simulate a worker that has taken the job but cannot finish it yet.
        p.queue_state.store(MAKING, Ordering::Relaxed);
        let p = Arc::new(p);

        assert!(!super::super::library::wanted_early(&p.key));
        let r = ready(&p);
        if compute_waits() {
            // A compute pipeline is made on the asking thread (#243,
            // `VICTORY_PIPELINE_COMPUTE_WAIT`, on by default): nothing waits
            // for the next launch.
            assert!(p.made.get().is_some());
            return;
        }
        assert!(r.is_none());
        assert!(p.made.get().is_none());
        assert!(super::super::library::wanted_early(&p.key));
    }

    #[test]
    fn draws_promote_early_pipelines_without_claiming_them_twice() {
        let earlier = Arc::new(Pending::new(Vec::new(), None));
        let promoted = Arc::new(Pending::new(Vec::new(), None));
        let requested = Arc::new(Pending::new(Vec::new(), None));
        let mut queue = Queue::new();

        assert_eq!(queue.push(&earlier, EARLY), Some(true));
        assert_eq!(queue.push(&promoted, EARLY), Some(true));
        assert_eq!(queue.push(&requested, REQUESTED), Some(true));
        assert_eq!(queue.push(&promoted, REQUESTED), Some(false));
        assert_eq!(queue.push(&promoted, REQUESTED), None);

        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &requested));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &promoted));
        assert_eq!(queue.push(&promoted, REQUESTED), None);
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &earlier));
        assert!(queue.pop(false, 1).is_none());
    }

    #[test]
    fn pipelines_known_to_take_long_leave_workers_for_the_others() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (long, longer, asked, quick) = (new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&long, &longer, &asked] {
            assert_eq!(queue.push_as(p, EARLY, true), Some(true));
        }
        assert_eq!(queue.push_as(&quick, EARLY, false), Some(true));
        // The quick one first, then one long one at a time; one a draw asks
        // for waits for nobody.
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &quick));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &long));
        assert!(queue.pop(false, 1).is_none());
        assert_eq!(queue.push_as(&asked, REQUESTED, true), Some(false));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &asked));
        assert!(!asked.was_slow.load(Ordering::Relaxed));
        assert!(queue.pop(false, 1).is_none());
        queue.slow_now -= 1;
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &longer));
        assert!(queue.pop(false, 1).is_none());
    }

    /// Passes over the screen go before all others, and workers of their own
    /// take nothing else.
    #[test]
    fn passes_over_the_screen_go_first() {
        let of = |screen| {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = screen;
            Arc::new(p)
        };
        let (world, screen) = (of(false), of(true));
        let mut queue = Queue::new();
        assert_eq!(queue.push(&world, REQUESTED), Some(true));
        assert_eq!(queue.push(&screen, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&queue.pop(true, 1).unwrap(), &screen));
        assert!(queue.pop(true, 1).is_none());
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &world));
    }

    fn in_order(queue: &mut Queue, screens_only: bool, expected: &[&Arc<Pending>]) {
        let made: Vec<_> = std::iter::from_fn(|| queue.pop(screens_only, 1)).collect();
        assert_eq!(made.len(), expected.len());
        for (i, (got, want)) in made.iter().zip(expected).enumerate() {
            assert!(Arc::ptr_eq(got, want), "pipeline {i} out of order");
        }
    }

    /// A pipeline a frame waits for is made next, before those asked for
    /// earlier; those awaited keep their order among themselves (mandy
    /// ffd3681b2's tests).
    #[test]
    fn an_awaited_pipeline_is_made_before_those_asked_earlier() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (a, b, c, d, e) = (new(), new(), new(), new(), new());
        let mut queue = Queue::new();
        for p in [&a, &b, &c, &d] {
            assert_eq!(queue.push_as(p, REQUESTED, false), Some(true));
        }
        // c, then a, are waited for: they go first, c before a, once each.
        assert!(queue.promote(&c));
        assert!(queue.promote(&a));
        assert!(!queue.promote(&a));
        // One a draw has not asked for, or that a worker has, stays where it is.
        assert!(!queue.promote(&e));
        assert!(Arc::ptr_eq(&queue.pop(false, 1).unwrap(), &c));
        assert!(!queue.promote(&c));
        in_order(&mut queue, false, &[&a, &b, &d]);
    }

    #[test]
    fn an_awaited_early_pipeline_is_claimed_once() {
        let new = || Arc::new(Pending::new(Vec::new(), None));
        let (early, asked) = (new(), new());
        let mut queue = Queue::new();
        assert_eq!(queue.push_as(&early, EARLY, false), Some(true));
        assert_eq!(queue.push_as(&asked, REQUESTED, false), Some(true));
        assert_eq!(queue.push_as(&early, REQUESTED, false), Some(false));
        assert!(queue.promote(&early));
        // Already past asked for: a draw asking again changes nothing.
        assert_eq!(queue.push_as(&early, REQUESTED, false), None);
        // (The early list's stale entry is passed over.)
        in_order(&mut queue, false, &[&early, &asked]);
    }

    #[test]
    fn an_awaited_pass_over_the_screen_goes_first_among_them() {
        let pass = || {
            let mut p = Pending::new(Vec::new(), None);
            p.screen = true;
            Arc::new(p)
        };
        let (first, second) = (pass(), pass());
        let mut queue = Queue::new();
        assert_eq!(queue.push(&first, REQUESTED), Some(true));
        assert_eq!(queue.push(&second, REQUESTED), Some(true));
        assert!(queue.promote(&second));
        in_order(&mut queue, true, &[&second, &first]);
    }

    /// A thread that comes with an older frame than the budget's waits for
    /// nothing, and leaves the newer frame's budget as it was (mandy
    /// 233602088's test).
    #[test]
    fn older_frames_cannot_reopen_a_pipeline_wait_budget() {
        let budget = Duration::from_millis(500);
        for shared in [true, false] {
            let mut spent = (0, Duration::ZERO);
            let reserve = |spent: &mut _, frame| reserve_frame_wait(spent, frame, budget, shared);
            assert_eq!(reserve(&mut spent, 0), budget);
            assert_eq!(reserve(&mut spent, 42), budget);
            if !shared {
                // Without a reservation, the wait is charged when it finishes.
                spent.1 += budget;
            }
            let delayed = reserve(&mut spent, 41);
            let same_frame = reserve(&mut spent, 42);
            assert_eq!((delayed, same_frame), (Duration::ZERO, Duration::ZERO));
            assert_eq!(reserve(&mut spent, 43), budget);
        }
    }

    #[test]
    fn dead_rt_container_matcher_skips_only_rt_passes_and_never_non_rt_skinning() {
        assert_eq!(
            dead_rt_kind(b"..\0CSComputeSkinningRigidVelocity_1c34db0a_Wrapped\0.."),
            Some(DeadRtKind::Skin)
        );
        assert_eq!(
            dead_rt_kind(b"..\0CSComputeSkinningTreeAnimVelocity_a1b2c3d4_Wrapped\0.."),
            Some(DeadRtKind::Skin)
        );
        assert_eq!(
            dead_rt_kind(b"..\0CSComputeSkinningPedSecMotionVelocity_deadbeef_Wrapped\0.."),
            Some(DeadRtKind::Skin)
        );
        assert_eq!(
            dead_rt_kind(b"..\0CSGenerateHairVB_c88a8f19_Wrapped\0.."),
            Some(DeadRtKind::Hair)
        );

        // Non-RT raster/cloth skinning passes must NEVER match.
        assert_eq!(
            dead_rt_kind(b"..\0CS_PedStandardSkinning_3_00aa11bb_Wrapped\0.."),
            None
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_PosOnlyLodSkinning_01234567_Wrapped\0.."),
            None
        );
        assert_eq!(dead_rt_kind(b"..\0computeclothSkinning\0.."), None);
        assert_eq!(dead_rt_kind(b"..\0PS_PedSkin_0001\0.."), None);

        // BVH trace passes match, while Voxels / Fallback / TemporalResolve NEVER match.
        assert_eq!(
            dead_rt_kind(b"..\0CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed\0.."),
            Some(DeadRtKind::ProbeTraceBvh)
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_ScreenProbes_TraceRays_Voxels\0.."),
            None
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_ScreenProbes_TraceRays_Fallback\0.."),
            None
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_ScreenProbes_TemporalResolve_a911b49c_Wrapped\0.."),
            None
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_RaytraceVBuffer_ShaderBinning_WithFar\0.."),
            Some(DeadRtKind::RaytraceVBuffer)
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_RaytraceVBuffer_Voxels_RayBinning\0.."),
            None
        );
        assert_eq!(
            dead_rt_kind(b"..\0CS_RaytraceVBuffer_Fallback\0.."),
            None
        );

        // Primary gather-copy is classified separately (opt-in only).
        assert_eq!(
            dead_rt_kind(b"..\0CS_Primary_GatherCopy_00112233_Wrapped\0.."),
            Some(DeadRtKind::PrimaryGatherCopy)
        );
    }

    #[test]
    fn dead_rt_policy_is_opt_in_independent_and_blocked_when_builder_is_on() {
        use std::ffi::OsStr;
        let s = OsStr::new;

        assert_eq!(
            DeadRtPolicy::from_env(None, None, None),
            DeadRtPolicy {
                skip_dead: false,
                skip_gather_copy: false,
            }
        );
        assert_eq!(
            DeadRtPolicy::from_env(Some(s("0")), Some(s("0")), Some(s("0"))),
            DeadRtPolicy {
                skip_dead: false,
                skip_gather_copy: false,
            }
        );
        assert_eq!(
            DeadRtPolicy::from_env(None, Some(s("1")), None),
            DeadRtPolicy {
                skip_dead: true,
                skip_gather_copy: false,
            }
        );
        assert_eq!(
            DeadRtPolicy::from_env(None, None, Some(s("1"))),
            DeadRtPolicy {
                skip_dead: false,
                skip_gather_copy: true,
            }
        );
        assert_eq!(
            DeadRtPolicy::from_env(Some(s("0")), Some(s("1")), Some(s("1"))),
            DeadRtPolicy {
                skip_dead: true,
                skip_gather_copy: true,
            }
        );
        assert_eq!(
            DeadRtPolicy::from_env(Some(s("1")), Some(s("1")), Some(s("1"))),
            DeadRtPolicy {
                skip_dead: false,
                skip_gather_copy: false,
            }
        );
    }

    /// The lists that name the title's own containers take a shader made from
    /// pieces for the program it holds (`Shader::is`, here with the book's
    /// answer given): the scene's inputs, the heads' blend-shape map among
    /// them, and the bakes. One that stands for nothing listed is in none; its
    /// own hash it still is.
    #[cfg(windows)]
    #[test]
    fn the_hash_lists_take_a_shader_from_pieces_for_its_program() {
        let from_pieces = |stands_for: &[&str]| {
            Arc::new(Shader {
                stage: "compute",
                hash: "aaaaaaaaaaaaaaaa".to_owned(),
                container: Vec::new(),
                ambient: None,
                program: Some([7; 16]),
                stock: OnceLock::from(stands_for.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>()),
                translated: OnceLock::new(),
                masked: false,
                masked_twin: OnceLock::new(),
            })
        };
        assert!(SCENE_INPUT.contains(&HEAD_BLEND_SHAPE_MAP));
        assert!(scene_input(&[from_pieces(&[HEAD_BLEND_SHAPE_MAP])]));
        assert!(scene_input(&[from_pieces(&["0000000000000000", SCENE_INPUT[0]])]));
        assert!(scene_input(&[from_pieces(&[crate::draw::BAKE_PIXEL_SHADERS[0]])]));
        assert!(!scene_input(&[from_pieces(&["0000000000000000"])]));
        assert!(!scene_input(&[from_pieces(&[])]));
        assert!(from_pieces(&[HEAD_BLEND_SHAPE_MAP]).is("aaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn dead_rt_policy_gates_pending_pipelines_by_stage_and_opt_in() {
        let shader = |stage: &'static str, name: &[u8]| {
            Arc::new(Shader {
                stage,
                hash: "1122334455667788".to_owned(),
                container: name.to_vec(),
                ambient: None,
                program: None,
                stock: OnceLock::new(),
                translated: OnceLock::from(None),
                masked: false,
                masked_twin: OnceLock::new(),
            })
        };
        let skip_dead_only = DeadRtPolicy {
            skip_dead: true,
            skip_gather_copy: false,
        };
        let gather_only = DeadRtPolicy {
            skip_dead: false,
            skip_gather_copy: true,
        };
        let default_off = DeadRtPolicy {
            skip_dead: false,
            skip_gather_copy: false,
        };

        let rt_skin = Pending::new_with(
            vec![shader("compute", b"CSComputeSkinningRigidVelocity_1")],
            None,
            skip_dead_only,
        );
        assert!(rt_skin.left_out.is_some());

        let non_compute = Pending::new_with(
            vec![shader("vertex", b"CSComputeSkinningRigidVelocity_1")],
            None,
            skip_dead_only,
        );
        assert_eq!(non_compute.left_out, None);

        let ped_skin = Pending::new_with(
            vec![shader("compute", b"CS_PedStandardSkinning_3")],
            None,
            skip_dead_only,
        );
        assert_eq!(ped_skin.left_out, None);

        let gather_without_opt_in = Pending::new_with(
            vec![shader("compute", b"CS_Primary_GatherCopy_1")],
            None,
            skip_dead_only,
        );
        assert_eq!(gather_without_opt_in.left_out, None);

        let gather_independent = Pending::new_with(
            vec![shader("compute", b"CS_Primary_GatherCopy_1")],
            None,
            gather_only,
        );
        assert!(gather_independent.left_out.is_some());

        let rt_skin_under_gather_only = Pending::new_with(
            vec![shader("compute", b"CSComputeSkinningRigidVelocity_1")],
            None,
            gather_only,
        );
        assert_eq!(rt_skin_under_gather_only.left_out, None);

        let rt_skin_default = Pending::new_with(
            vec![shader("compute", b"CSComputeSkinningRigidVelocity_1")],
            None,
            default_off,
        );
        assert_eq!(rt_skin_default.left_out, None);
    }
}
