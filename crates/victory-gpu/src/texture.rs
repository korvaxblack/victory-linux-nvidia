//! Texture contents the title writes itself (decision 0007, "Texture
//! memory"): streamed pages, layout-library copies, movie frames, glyph
//! atlases. Such a texture lives in console memory in its tiled layout;
//! before a submission samples its host copy, the memory is detiled into a
//! staging buffer when its content changed, and the staging buffer is
//! copied into the host texture.
//!
//! "Changed" means a page of the memory was written since the last detiling
//! ([`crate::watch`]), in write-watched memory; in physical-page views,
//! which cannot be watched, a content hash of the whole memory at every
//! submission that samples it.
//!
//! shortcut: a change detiles the whole texture, not the pages written.
//! Only textures read through descriptor tables are brought up to date
//! (directly indexed views are not known per draw); plane 0 is uploaded
//! (every mip and array slice), depth and stencil planes are not.

pub(crate) mod ahead;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;

use crate::host::{HostList, host};
use crate::object::This;

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

/// A texture's upload state: the staging buffer laid out as the host
/// texture's subresources, and what was last detiled.
pub(crate) struct Staging {
    /// A buffer of its own, or the block [`Staging::piece`] is part of.
    buffer: ID3D12Resource,
    /// Where in `buffer` it begins (the footprints count from there).
    base: u64,
    /// Back in the pool with the last list that names it.
    _piece: Option<crate::pool::StagingPiece>,
    /// Its bytes.
    #[cfg(feature = "diagnostics")]
    size: u64,
    data: *mut u8,
    footprints: Vec<D3D12_PLACED_SUBRESOURCE_FOOTPRINT>,
    rows: Vec<u32>,
    layout: victory_formats::texture::Layout,
    /// Mips per array slice, of the title's texture.
    mips: u32,
    /// The first of them that is read and uploaded
    /// (`crate::resource::held_only`), the one the host copy begins at, and
    /// the bytes of title memory read.
    first: u32,
    level0: u32,
    read: usize,
    /// Which host copy it uploads into, and what that is told to hold.
    serial: u64,
    holds: Arc<crate::resource::Holds>,
    /// Made by the pass over textures picked by index, for one upload
    /// ([`once`]): read when the list is submitted, and never looked at again.
    once: std::sync::atomic::AtomicBool,
    /// The staging buffer's bytes (counted in `STAGED` while it lives).
    bytes: u64,
    memory: *const u8,
    last: Mutex<Last>,
    /// Whether the staging buffer was detiled since a submitted list last
    /// uploaded it, and whether one has uploaded it at all: a list records
    /// the upload only then. (Every list that sampled a title texture
    /// uploaded all of it again, changed or not: 5,411 subresource copies
    /// of 1,120 textures in one frame of run 18.)
    dirty: std::sync::atomic::AtomicBool,
    uploaded: std::sync::atomic::AtomicBool,
    /// When a list last recorded a use of it (`crate::host::moment`).
    used: std::sync::atomic::AtomicU64,
    /// How many bytes of the texture's memory were mapped when a list last
    /// recorded an upload of it ([`fill_unlocked`]; 0: not asked).
    expected: std::sync::atomic::AtomicU64,
    /// Levels on demand (`crate::tiles`): the texture's host copy was made
    /// without memory of its own when the staging buffer was made.
    on_demand: bool,
    /// For such a texture: the levels that were the title's at the last
    /// detiling (a bit a level; the staging buffer holds zeros for the
    /// others), and what that was judged by ([`Staging::judgement`]).
    detiled: std::sync::atomic::AtomicU32,
    judged: [std::sync::atomic::AtomicU64; 2],
    /// For such a texture: when an upload last left a held level without
    /// tiles (`crate::host::moment`, never 0; 0: none did). The upload is
    /// recorded again about a second later if the card has room by then
    /// ([`upload`]).
    waiting: std::sync::atomic::AtomicU64,
    /// Recorded for a one-shot decoration bake (`BAKING`): submission-time
    /// refresh must wait for title memory to stop remapping
    /// (`title_memory_reading`) instead of taking `no_wait()` /
    /// `refresh_unlocked()` or the 30-frame partial-read throttle.
    exact: std::sync::atomic::AtomicBool,
    /// Detiled on the card (`crate::gpudetile`, `VICTORY_GPU_DETILE`):
    /// `buffer` then holds the title's bytes as they lie in its memory
    /// (and the levels' mask and the pattern tables after them), and this
    /// what the card detiles them into and the list copies from.
    gpu: Option<Gpu>,
}

/// A texture's detiling on the card ([`Staging::gpu`]).
struct Gpu {
    /// Device-local, laid out as `footprints`; in the common state between
    /// submissions.
    linear: ID3D12Resource,
    /// Its pool size ([`linear_buffer`]; 0: not pooled).
    pooled: u64,
    raw: crate::gpudetile::Raw,
    jobs: Vec<crate::gpudetile::Job>,
    /// The submission whose prelude last recorded the detiling (one
    /// detiling serves every list of a submission: they all copy what the
    /// staging buffer holds when the submission runs).
    recorded: std::sync::atomic::AtomicU64,
}

/// Device-local buffers of [`Gpu::linear`] nothing holds, by size.
static SPARE_LINEAR: Mutex<(std::collections::BTreeMap<u64, Vec<SpareLinear>>, u64)> =
    Mutex::new((std::collections::BTreeMap::new(), 0));

const LINEAR_ITEM_MOST: u64 = 64 << 20;
const LINEAR_POOL_MOST: u64 = 256 << 20;

struct SpareLinear(ID3D12Resource);
// SAFETY: a device-local buffer only lists name.
unsafe impl Send for SpareLinear {}

/// A device-local buffer of `total` bytes shaders may write, in the common
/// state, and its pool size (0: not pooled). Its contents are whatever the
/// last texture left: the card writes every row's own bytes anew.
fn linear_buffer(host: &crate::host::Host, total: u64) -> Option<(ID3D12Resource, u64)> {
    let size = total.max(64 << 10).next_power_of_two();
    if size > LINEAR_ITEM_MOST {
        return host.uav_buffer(total).map(|b| (b, 0));
    }
    let spare = {
        let mut all = SPARE_LINEAR.lock().unwrap_or_else(|e| e.into_inner());
        let taken = all.0.get_mut(&size).and_then(Vec::pop);
        if taken.is_some() {
            all.1 -= size;
        }
        taken
    };
    match spare {
        Some(SpareLinear(buffer)) => Some((buffer, size)),
        None => host.uav_buffer(size).map(|b| (b, size)),
    }
}

/// Since the last frame-rate line, of detiling on the PC: the time it took
/// (microseconds, all threads), the bytes of title memory detiled, the
/// textures.
pub(crate) static DETILED: [std::sync::atomic::AtomicU64; 3] = [const { std::sync::atomic::AtomicU64::new(0) }; 3];
/// Since the last frame-rate line: the bytes detiled either way, by
/// swizzle mode (`victory_formats::texture::Swizzle` numbers 0 to 27).
pub(crate) static BY_MODE: [std::sync::atomic::AtomicU64; 28] = [const { std::sync::atomic::AtomicU64::new(0) }; 28];

/// What a texture's staging buffer holds: the hash of the memory detiled
/// (memory not watched), or the write-watch asking it was detiled after.
#[derive(Default)]
struct Last {
    hash: Option<Digest>,
    asked: u64,
    /// The frame a partly mapped texture was last read in.
    partial: Option<u64>,
    /// Until this frame a guarded texture is hashed at every check: its
    /// first checks, and after the hash found a change the guard had not
    /// seen ([`hot_textures`]). 0: not checked under the guard yet.
    hot_until: u64,
    /// Looks behind the guard in a row (no write seen) that found the
    /// texture as it was ([`hash_backoff`]).
    quiet: u32,
}

/// Frames a guarded texture is hashed at every check from its first check,
/// and after the hash found a change the guard did not see.
const HOT_FRAMES: u64 = 64;

/// Whether a guarded texture whose memory the hash found changed although
/// the guard saw no write is hashed at every check for a while
/// ([`HOT_FRAMES`]), not every eighth frame. A title that writes such a
/// texture through another view of its pages (the guard sees none of it)
/// every frame, a video's frames in a ring of three, showed each one up
/// to eight frames late and in turns: the boot logo video and the loading
/// animation flickered between old and new pictures (fx-flicker run 1441:
/// the presented picture cycled through three, a new one every eight
/// frames). A texture also starts hot, for the ones written that way from
/// the start (the six-star screen of the first seconds, which the hash
/// never caught changing). `VICTORY_TEXTURE_HOT=0`: every eighth frame
/// only, as before.
fn hot_textures() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_HOT").is_none_or(|v| v != "0"))
}

/// Whether a guarded texture the guard saw no write to, whose last
/// [`backoff_after`] looks behind the guard found it as it was, takes only one
/// of every [`backoff_every`] of its turns (`VICTORY_TEXTURE_HASH_BACKOFF=1`;
/// off by default: every turn, as before).
///
/// Why (mandy b8bd37111, after kylepelham/El1xr d9fc89a4): standing, a frame
/// hashed 38 to 40 MB of guarded textures and found 0.0 changes the guard had
/// not seen; the frame -1.67 / -0.76 ms there. A write the guard sees, a
/// change the hash finds and a partly mapped read start it over, and a hot
/// texture takes every turn; so a write the guard misses to a quiet texture
/// shows at most `N` turns later than without it (128 frames with 16 and
/// turns of 8), and everything the guard sees is read at once, as before.
fn hash_backoff() -> bool {
    crate::asked_for!("VICTORY_TEXTURE_HASH_BACKOFF")
}

/// One turn in this many for a quiet texture ([`hash_backoff`];
/// `VICTORY_TEXTURE_HASH_BACKOFF_N`, 16).
fn backoff_every() -> u64 {
    static N: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_HASH_BACKOFF_N").ok().and_then(|v| v.trim().parse().ok()).filter(|&n: &u64| n > 1).unwrap_or(16)
    })
}

/// Looks in a row that found a texture as it was before it backs off
/// ([`hash_backoff`]; `VICTORY_TEXTURE_HASH_BACKOFF_AFTER`, 4).
fn backoff_after() -> u32 {
    static N: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("VICTORY_TEXTURE_HASH_BACKOFF_AFTER").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(4u32).max(1)
    })
}

/// Whether the turn of the texture at `start` in `frame` is one a quiet
/// texture leaves out ([`hash_backoff`]): its turns, counted by the frame and
/// the address as the turns themselves are (`hash_every` frames apart), are
/// taken one in `every` once `quiet` reached `after`.
fn turn_skipped(frame: u64, start: usize, quiet: u32, after: u32, every: u64, hash_every: u64) -> bool {
    quiet >= after && !(frame.wrapping_add((start >> 16) as u64) / hash_every).is_multiple_of(every)
}

// SAFETY: the staging mapping is written only at submission, under
// `last`'s lock; the title memory is only read.
unsafe impl Send for Staging {}
// SAFETY: as above.
unsafe impl Sync for Staging {}

/// Title textures' staging buffers, by resource address. It keeps std's
/// hash (per-frame review 2026-12-01): the sweep ([`let_go_staging`]) frees
/// buffers in the table's order, and when the pool of spare linear buffers
/// ([`SPARE_LINEAR`]) fills during a sweep, that order decides which of them
/// it keeps.
static STAGING: Mutex<Option<HashMap<usize, Arc<Staging>>>> = Mutex::new(None);

/// The buffer a texture the host writes is copied through into the texture
/// of a view the title placed in its memory in another format
/// ([`alias`]): every level of every layer as each of the two formats lays
/// it out for a copy (the same bytes: the texels are as wide), the written
/// texture's layout first. No buffer when the two formats copy straight
/// into each other ([`direct`]).
struct Through {
    buffer: Option<ID3D12Resource>,
    parts: Vec<AliasPart>,
}

impl Through {
    /// Whether it was made for the two textures as they are now
    /// ([`through_fits`]).
    fn fits(&self, written: &D3D12_RESOURCE_DESC, read: &D3D12_RESOURCE_DESC) -> bool {
        through_fits(&self.parts, self.buffer.is_some(), written, read)
    }
}

/// Whether [`alias`] copies texture to texture, without the buffer, when
/// the host may copy the written format into the read one as it is
/// (`VICTORY_ALIAS_DIRECT=1`; off by default).
///
/// D3D12 copies the bits of R32_UINT and R32_SINT into R9G9B9E5_SHAREDEXP
/// and back, so those need no buffer. They are every alias copy of a play
/// run (upstream 1ef976c3: 81 a frame for 8.4 ms of card time; ours, session
/// E: 79.8 a frame for 7.05 ms): two copies and three buffer barriers each,
/// where one copy does. The bits land the same, so the picture should not
/// change.
fn direct(
    written: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    read: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = *ON.get_or_init(|| std::env::var_os("VICTORY_ALIAS_DIRECT").is_some_and(|v| v == "1"));
    on && direct_pair(written, read)
}

/// Whether the host copies texels of `written` into `read` as they are with
/// one texture-to-texture copy: R32_UINT or R32_SINT and
/// R9G9B9E5_SHAREDEXP, either way ([`direct`]).
fn direct_pair(
    written: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    read: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::*;
    let word = |f| f == DXGI_FORMAT_R32_UINT || f == DXGI_FORMAT_R32_SINT;
    let shared = |f| f == DXGI_FORMAT_R9G9B9E5_SHAREDEXP;
    word(written) && shared(read) || shared(written) && word(read)
}

/// Levels times layers of a texture of `d` (a volume's slices are one part).
fn alias_parts(d: &D3D12_RESOURCE_DESC) -> u32 {
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        1
    } else {
        u32::from(d.DepthOrArraySize)
    };
    u32::from(d.MipLevels) * layers
}

/// One part of a [`Through`]: its layout in the written texture's format,
/// then in the read one's.
type AliasPart = (
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
);

/// Whether the layouts `parts` (and a buffer, `buffered`) that [`alias`] made
/// once for a view still hold for copies from a written texture of `written`
/// into the view's texture of `read`: as many parts on both sides, each
/// side's format the one its layouts name, and a buffer exactly when the two
/// formats do not copy straight across ([`direct`]).
///
/// They are kept by the view alone ([`THROUGH`]). The texture the view is
/// read from is the newest the host writes at its memory
/// (`crate::resource::alias_of`): one the title made there later, of the
/// same size, may be of another format of the same width, and its copy into
/// layouts of the first one's format is one the host refuses (the list then
/// does not close, E_INVALIDARG). A view's host copy that has fewer levels
/// than when they were made (kept as the host wrote it,
/// `crate::resource::want_level`) was copied into by parts it does not have,
/// the same way (upstream 2a637617, found tracing a late "did not close"
/// under texture pressure).
fn through_fits(
    parts: &[AliasPart],
    buffered: bool,
    written: &D3D12_RESOURCE_DESC,
    read: &D3D12_RESOURCE_DESC,
) -> bool {
    let Some((w, r)) = parts.first() else {
        return false;
    };
    parts.len() == alias_parts(written) as usize
        && parts.len() == alias_parts(read) as usize
        && w.Footprint.Format == written.Format
        && r.Footprint.Format == read.Format
        && buffered != direct(written.Format, read.Format)
}

/// Since the start: alias layouts made again because the textures they
/// were made for changed ([`through_fits`]).
static THROUGH_STALE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
mod alias_layout_tests {
    use super::{AliasPart, direct_pair, through_fits};
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(format: DXGI_FORMAT, levels: u16) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 256,
            Height: 256,
            DepthOrArraySize: 1,
            MipLevels: levels,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        }
    }

    /// The layouts `alias` makes for `written` into `read`: one pair a level.
    fn layouts(written: &D3D12_RESOURCE_DESC, read: &D3D12_RESOURCE_DESC) -> Vec<AliasPart> {
        let part = |d: &D3D12_RESOURCE_DESC, level: u32| D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: d.Format,
                Width: (d.Width >> level) as u32,
                Height: d.Height >> level,
                Depth: 1,
                RowPitch: 1024,
            },
        };
        (0..u32::from(written.MipLevels))
            .map(|level| (part(written, level), part(read, level)))
            .collect()
    }

    /// The layouts of a view's copy hold while its two textures are as
    /// they were made for, and not once the written one is another texture
    /// of another format of the same width (the copy into the old layouts
    /// is one the host refuses at the list's close) or the view's host copy
    /// has fewer levels (upstream 2a637617's test).
    #[test]
    fn alias_layouts_are_made_again_for_other_textures() {
        let written = texture(DXGI_FORMAT_R32_UINT, 3);
        let read = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 3);
        let parts = layouts(&written, &read);
        assert!(through_fits(&parts, true, &written, &read));
        // Another target at the view's memory, of the same size and width.
        let other = texture(DXGI_FORMAT_R16G16_FLOAT, 3);
        assert!(!through_fits(&parts, true, &other, &read));
        // The same format with another level count, either side.
        let fewer = texture(DXGI_FORMAT_R32_UINT, 2);
        assert!(!through_fits(&parts, true, &fewer, &read));
        let held = texture(DXGI_FORMAT_R9G9B9E5_SHAREDEXP, 1);
        assert!(!through_fits(&parts, true, &written, &held));
        // Without the buffer they were made with (`VICTORY_ALIAS_DIRECT` is off here).
        assert!(!through_fits(&parts, false, &written, &read));
        assert!(!through_fits(&[], true, &written, &read));
    }

    /// Only R32_UINT or R32_SINT and R9G9B9E5_SHAREDEXP copy straight
    /// across, either way (upstream 1ef976c3).
    #[test]
    fn only_the_word_and_shared_exponent_pair_copies_straight_across() {
        let shared = DXGI_FORMAT_R9G9B9E5_SHAREDEXP;
        assert!(direct_pair(DXGI_FORMAT_R32_UINT, shared));
        assert!(direct_pair(DXGI_FORMAT_R32_SINT, shared));
        assert!(direct_pair(shared, DXGI_FORMAT_R32_UINT));
        assert!(!direct_pair(DXGI_FORMAT_R32_FLOAT, shared));
        assert!(!direct_pair(DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R32_UINT));
        assert!(!direct_pair(DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32_UINT));
    }
}

/// The most levels times layers [`alias`] copies (a cube of nine levels).
const ALIAS_PARTS: u32 = 54;

// SAFETY: a device-local buffer only lists record copies with.
unsafe impl Send for Through {}
// SAFETY: as above.
unsafe impl Sync for Through {}

/// The copy buffers of [`alias`], by the placed view's texture.
static THROUGH: Mutex<Option<HashMap<usize, Arc<Through>>>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    /// A test's choice for [`alias_cast`], for its thread only.
    pub(crate) static TEST_ALIAS_CAST: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// Alias copies [`alias`] recorded on this thread.
    pub(crate) static TEST_ALIAS_COPIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The castable formats an R32_UINT or R32_SINT texture the host writes is
/// made with ([`create_committed_r9g9b9e5_or_legacy`]): the format of the
/// views the title places in its memory.
const R9G9B9E5_CASTABLE: [windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT; 1] =
    [windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R9G9B9E5_SHAREDEXP];

/// Whether an R9G9B9E5_SHAREDEXP view the title placed in the memory of an
/// R32_UINT or R32_SINT texture the host writes reads that host texture in
/// place, through a view in the castable format it was made with, instead
/// of [`alias`]'s copy into a host texture of its own at each list's read
/// (`VICTORY_ALIAS_CAST=1`; off by default).
///
/// Ported from mandy d9a75eb8f (PR #2660, LEONIDA_ALIAS_CAST; fix fdfe5ccbf,
/// tests 8aaf91fd9), where the copies were 1.8 ms of a timing run's card
/// time a frame (86 commands); ours were 7.05 ms in 79.8 a frame (session
/// E). The copy stays where a draw or dispatch writes the source while it
/// reads the view (`crate::draw::draw_writes_texture`), where the device
/// lacks enhanced barriers or relaxed format casting
/// ([`relaxed_format_casting`]), and where the host refuses the castable
/// texture. Unset, no texture is made castable and no view is made on
/// another texture than before.
pub(crate) fn alias_cast() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ALIAS_CAST.get() {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_ALIAS_CAST").is_some_and(|v| v == "1"))
}

/// Whether the host device makes textures with castable formats that legacy
/// barriers may move: `ID3D12Device10`, and `EnhancedBarriersSupported` and
/// `RelaxedFormatCastingSupported` (OPTIONS12). Asked once and said once,
/// with whether [`alias_cast`] is asked for.
pub(crate) fn relaxed_format_casting(device: &ID3D12Device) -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        use windows::core::Interface;
        let device10 = device.cast::<ID3D12Device10>().is_ok();
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS12::default();
        // SAFETY: a feature structure of its size.
        let asked = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS12,
                (&raw mut options).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS12>() as u32,
            )
        }
        .is_ok();
        let barriers = asked && options.EnhancedBarriersSupported.as_bool();
        let relaxed = asked && options.RelaxedFormatCastingSupported.as_bool();
        let supported = device10 && barriers && relaxed;
        tracing::info!(
            supported,
            device10,
            enhanced_barriers = barriers,
            relaxed_format_casting = relaxed,
            asked_for = alias_cast(),
            "aliased R9G9B9E5 views read in place (VICTORY_ALIAS_CAST=1): what the host device offers"
        );
        supported
    })
}

/// Whether a host texture of `desc` is one an R9G9B9E5 view placed in its
/// memory may read in place: single-sample R32_UINT or R32_SINT of one,
/// two or three dimensions, not depth, readable by shaders, in a layout
/// the host chooses.
pub(crate) fn want_r9g9b9e5_cast(desc: &D3D12_RESOURCE_DESC) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R32_SINT, DXGI_FORMAT_R32_UINT};
    matches!(
        desc.Dimension,
        D3D12_RESOURCE_DIMENSION_TEXTURE1D
            | D3D12_RESOURCE_DIMENSION_TEXTURE2D
            | D3D12_RESOURCE_DIMENSION_TEXTURE3D
    ) && desc.SampleDesc.Count <= 1
        && !desc.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL)
        && !desc
            .Flags
            .contains(D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE)
        && desc.Layout != D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE
        && matches!(desc.Format, DXGI_FORMAT_R32_UINT | DXGI_FORMAT_R32_SINT)
}

/// Makes the committed texture `desc` with R9G9B9E5_SHAREDEXP among its
/// castable formats (`CreateCommittedResource3`) when [`want_r9g9b9e5_cast`]
/// and [`alias_cast`] say so and the device offers it
/// ([`relaxed_format_casting`]), else as before (`CreateCommittedResource`
/// in `state`); the bool says which. The castable one starts in the common
/// layout: the legacy common state, from which the layer's legacy barriers
/// move it as any other texture. A refusal other than for room falls back
/// to the plain texture, said once.
///
/// # Safety
/// `heap`, `desc` and `clear` are valid for the call.
pub(crate) unsafe fn create_committed_r9g9b9e5_or_legacy(
    device: &ID3D12Device,
    heap: &D3D12_HEAP_PROPERTIES,
    heap_flags: D3D12_HEAP_FLAGS,
    desc: &D3D12_RESOURCE_DESC,
    state: D3D12_RESOURCE_STATES,
    clear: Option<*const D3D12_CLEAR_VALUE>,
) -> windows::core::Result<(ID3D12Resource, bool)> {
    use windows::Win32::Foundation::E_OUTOFMEMORY;
    use windows::core::Interface;
    if want_r9g9b9e5_cast(desc)
        && relaxed_format_casting(device)
        && alias_cast()
        && let Ok(device10) = device.cast::<ID3D12Device10>()
    {
        let desc1 = D3D12_RESOURCE_DESC1 {
            Dimension: desc.Dimension,
            Alignment: desc.Alignment,
            Width: desc.Width,
            Height: desc.Height,
            DepthOrArraySize: desc.DepthOrArraySize,
            MipLevels: desc.MipLevels,
            Format: desc.Format,
            SampleDesc: desc.SampleDesc,
            Layout: desc.Layout,
            Flags: desc.Flags,
            SamplerFeedbackMipRegion: Default::default(),
        };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: the caller's descriptions; the castable list and the out
        // pointer are ours.
        let result = unsafe {
            device10.CreateCommittedResource3(
                heap,
                heap_flags,
                &desc1,
                D3D12_BARRIER_LAYOUT_COMMON,
                clear,
                None::<&ID3D12ProtectedResourceSession>,
                Some(&R9G9B9E5_CASTABLE),
                &mut made,
            )
        };
        match (result, made) {
            (Ok(()), Some(made)) => return Ok((made, true)),
            (Err(e), _) if e.code() == E_OUTOFMEMORY => return Err(e),
            (result, _) => {
                once!(
                    error = ?result.err(),
                    format = desc.Format.0,
                    "a texture with R9G9B9E5 among its castable formats was refused: made plain, its aliased views copied"
                );
            }
        }
    }
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: the caller's descriptions; the out pointer is ours.
    unsafe { device.CreateCommittedResource(heap, heap_flags, desc, state, clear, &mut made)? };
    made.map(|made| (made, false))
        .ok_or_else(windows::core::Error::empty)
}

/// Since the last frame line: reads of aliased views served in place
/// ([`alias_cast`]), and those that recorded [`alias`]'s copy.
#[cfg(feature = "diagnostics")]
static ALIAS_READS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Notes one read of an aliased view served in place ([`alias_cast`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn alias_cast_counted() {
    ALIAS_READS[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// The frame line's: aliased views read in place and copied per frame
/// (with [`alias_cast`] only).
#[cfg(feature = "diagnostics")]
pub(crate) fn alias_cast_line(frames: f64) {
    let [cast, copied] = [0, 1]
        .map(|i| ALIAS_READS[i].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    if alias_cast() {
        tracing::info!(
            "aliased views per frame (VICTORY_ALIAS_CAST=1): {cast:.1} read in place through a castable view, {copied:.1} copied"
        );
    }
}

/// Brings `placed`, the texture of a view the title placed in the memory
/// of `source` in another format (`crate::resource::alias_of`), up to date
/// with what the host wrote to `source`: the texels of every level and
/// layer are copied as they are, through a buffer (the host copies between
/// most formats of one texel width in no other way), or straight across
/// with [`direct`]. Recorded the first time
/// the list reads the view
/// and again whenever the list used `source` in another way since (wrote
/// it, or read it itself). Leaves `placed` in the copy destination state,
/// as [`upload`] does. False if the copy cannot be made: the caller fills
/// the texture from title memory, as before.
pub(crate) fn alias(list: &HostList, placed: This, source: This) -> bool {
    const TARGET_OR_UNORDERED: u32 = 0x4 | 0x8;
    const COPY_DEST: u32 = 0x400;
    const COPY_SOURCE: u32 = 0x800;
    // (All of its levels: the copy is level by level.)
    crate::resource::want_level(placed, 0);
    let (Some(to), Some(from)) = (
        crate::resource::host_resource(placed),
        crate::resource::host_resource(source),
    ) else {
        return false;
    };
    let Some(host) = host() else { return false };
    // SAFETY: live textures.
    let (of_from, of_to) = unsafe { (from.GetDesc(), to.GetDesc()) };
    let through = {
        let mut map = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
        let map = map.get_or_insert_with(HashMap::new);
        // Made for these two textures as they are, or made again
        // ([`through_fits`]).
        let stale = match map.get(&(placed as usize)) {
            Some(through) if through.fits(&of_from, &of_to) => None,
            Some(_) => map.remove(&(placed as usize)),
            None => None,
        };
        if let Some(stale) = stale {
            let n = THROUGH_STALE.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                let formats = |(w, r): &AliasPart| (w.Footprint.Format.0, r.Footprint.Format.0);
                tracing::info!(
                    times = n,
                    view = ?placed,
                    texture = ?source,
                    parts = stale.parts.len(),
                    made_for = ?stale.parts.first().map(formats),
                    formats_now = ?(of_from.Format.0, of_to.Format.0),
                    parts_now = ?(alias_parts(&of_from), alias_parts(&of_to)),
                    "an alias copy's layouts were made for other textures: made again"
                );
            }
        }
        match map.get(&(placed as usize)) {
            Some(through) => through.clone(),
            None => {
                let parts = alias_parts(&of_from);
                if parts == 0 || parts > ALIAS_PARTS || parts != alias_parts(&of_to) {
                    return false;
                }
                let mut rows = [(); 2]
                    .map(|()| vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); parts as usize]);
                let mut bytes = [0u64; 2];
                // SAFETY: plain queries; the out pointers are ours and
                // hold `parts` layouts each.
                unsafe {
                    host.device.GetCopyableFootprints(
                        &of_from,
                        0,
                        parts,
                        0,
                        Some(rows[0].as_mut_ptr()),
                        None,
                        None,
                        Some(&mut bytes[0]),
                    );
                    host.device.GetCopyableFootprints(
                        &of_to,
                        0,
                        parts,
                        0,
                        Some(rows[1].as_mut_ptr()),
                        None,
                        None,
                        Some(&mut bytes[1]),
                    );
                }
                let alike = rows[0].iter().zip(&rows[1]).all(|(a, b)| {
                    let (fa, fb) = (a.Footprint, b.Footprint);
                    a.Offset == b.Offset
                        && (fa.Width, fa.Height, fa.Depth, fa.RowPitch)
                            == (fb.Width, fb.Height, fb.Depth, fb.RowPitch)
                });
                if bytes[0] == 0 || bytes[0] != bytes[1] || !alike {
                    return false;
                }
                let buffer = if direct(of_from.Format, of_to.Format) {
                    None
                } else {
                    let Some(buffer) = host.uav_buffer(bytes[0]) else {
                        return false;
                    };
                    crate::host::name(&buffer, || {
                        format!(
                            "alias copy {}x{} f{} to f{}",
                            of_from.Width, of_from.Height, of_from.Format.0, of_to.Format.0
                        )
                    });
                    Some(buffer)
                };
                tracing::info!(
                    view = ?placed,
                    texture = ?source,
                    width = of_from.Width,
                    height = of_from.Height,
                    parts,
                    written_as = of_from.Format.0,
                    read_as = of_to.Format.0,
                    direct = buffer.is_none(),
                    "a view placed in the memory of a texture the host writes, in another format: read from that texture by a copy on the host"
                );
                let [of_written, of_read] = rows;
                let through = Arc::new(Through {
                    buffer,
                    parts: of_written.into_iter().zip(of_read).collect(),
                });
                map.insert(placed as usize, through.clone());
                through
            }
        }
    };
    let first = list.first_use(placed as usize);
    // The source's first use in the list records nothing (its prelude
    // brings it to the state); a use in another way since the last copy
    // shows as a change of state.
    let before = list.transition(source, COPY_SOURCE).map(|(texture, before)| {
        let state = crate::host::legal_state(texture, COPY_SOURCE);
        let barrier = crate::host::transition(
            texture,
            D3D12_RESOURCE_STATES(before as i32),
            D3D12_RESOURCE_STATES(state as i32),
        );
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[barrier]) };
        before
    });
    if !first && before.is_none() {
        return true;
    }
    #[cfg(test)]
    TEST_ALIAS_COPIES.set(TEST_ALIAS_COPIES.get() + 1);
    #[cfg(feature = "diagnostics")]
    ALIAS_READS[1].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    card_writes(list, placed, to, None);
    crate::list::ensure_state(list, placed, COPY_DEST);
    let part = |texture: &ID3D12Resource, index: usize| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed pointer the location never releases.
        pResource: unsafe { std::mem::transmute_copy(texture) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: index as u32,
        },
    };
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("alias copy of {source:?} into {placed:?}"));
    let Some(buffer) = &through.buffer else {
        for index in 0..through.parts.len() {
            // SAFETY: an open list and live textures whose formats the
            // host copies into each other ([`direct`]), part for part alike.
            unsafe {
                list.list
                    .CopyTextureRegion(&part(to, index), 0, 0, 0, &part(from, index), None);
            }
        }
        if let Some(before) = before
            && before & TARGET_OR_UNORDERED != 0
        {
            crate::list::ensure_state(list, source, before);
        }
        return true;
    };
    let rows = |row: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT| D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: as above.
        pResource: unsafe { std::mem::transmute_copy(buffer) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: *row,
        },
    };
    let (common, read, written) = (
        D3D12_RESOURCE_STATE_COMMON,
        D3D12_RESOURCE_STATE_COPY_SOURCE,
        D3D12_RESOURCE_STATE_COPY_DEST,
    );
    // SAFETY: an open list and live resources; the buffer is as big as
    // the footprints and rests in the common state between copies.
    unsafe {
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, common, written)]);
        for (index, (of_written, _)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&rows(of_written), 0, 0, 0, &part(from, index), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, written, read)]);
        for (index, (_, of_read)) in through.parts.iter().enumerate() {
            list.list
                .CopyTextureRegion(&part(to, index), 0, 0, 0, &rows(of_read), None);
        }
        list.list
            .ResourceBarrier(&[crate::host::transition(buffer, read, common)]);
    }
    list.keep(buffer);
    // A draw that also writes the source (a view of it handled before
    // this one) needs it in that state again; the next read of the alias
    // then copies once more, as it must after a write.
    if let Some(before) = before
        && before & TARGET_OR_UNORDERED != 0
    {
        crate::list::ensure_state(list, source, before);
    }
    true
}

/// Whether a texture refresh that finds the runtime remapping title memory
/// goes on without waiting for it (`VICTORY_TEXTURE_NO_WAIT=1`; off by
/// default).
///
/// A texture whose memory is all mapped is read in place, under a lock
/// the runtime takes alone while it changes a mapping
/// (`crate::watch::title_memory_reading`), so that no page goes away under
/// the read. While the world streams in the runtime remaps all the time,
/// and each of the frame's 150-360 refreshes waited for it: runs 99-101
/// have 4, 15 and 16 frame lines with over 300 ms of "textures", up to
/// 3,708 ms, and on every one of them the wait for this lock is the whole
/// of it (1,345 of 1,381 ms; 3,630 of 3,708; the write-watch askings 3-12
/// ms, the texture's own lock 0).
///
/// With the switch the refresh asks for the lock without waiting. If the
/// runtime has it, the texture is read through the kernel instead, which
/// needs no lock: it fails if a page is not there, and then the texture is
/// left as it is and read at its next refresh, a frame later. A read
/// through the kernel costs about 0.6 ms a megabyte against 0.3 in place.
///
/// What changes for the picture: a texture that arrives while the runtime
/// is remapping may show a frame later. A staging buffer that holds nothing
/// yet is filled with what is there all the same ([`fill_unlocked`]): a list
/// has recorded the upload from it by then.
fn no_wait() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_NO_WAIT").is_some_and(|v| v == "1"))
}

/// Whether a refresh that does not wait ([`no_wait`]) and finds a page
/// missing fills a staging buffer that was never filled from the pages that
/// are there (`VICTORY_TEXTURE_FILL=0`: it was left as it was made).
///
/// Left for the next refresh, it was uploaded as it was: the upload is
/// recorded before the refresh, and a texture picked by index has no next
/// refresh (its staging buffer goes with the upload). A texture the title
/// holds only the smaller levels of is never all there, so whenever the
/// runtime was remapping at that moment, its levels became zeros on the
/// card, good ones too: of 16,135 textures a recorded frame's slots show,
/// 2,382 had zeros in the first level shown; 137 of that frame's 787 repeated
/// uploads put zeros over a filled level (run pic1-1; 68,700 refreshes left
/// in the 150 s of world of run play1).
fn fill_unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_FILL").is_none_or(|v| v != "0"))
}

/// Since the last frame-rate line, with [`no_wait`]: refreshes that read
/// through the kernel because title memory was being remapped, and those
/// left for the next refresh because a page was not there; staging buffers
/// filled from the pages there ([`fill_unlocked`]), and of them those that
/// got less than was mapped (their slots are looked at again).
pub(crate) static UNLOCKED: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// Since the last frame-rate line, exact refreshes (for a bake) that found
/// the runtime remapping title memory ([`exact_unlocked`]): read whole
/// through the kernel without waiting, and those that had to wait (a page
/// was not there).
pub(crate) static EXACT_UNLOCKED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// Whether an exact refresh (the uploads before a bake, `BAKING`) that
/// finds the runtime remapping title memory first reads the texture whole
/// through the kernel, and waits for the remapping to end only if a page of
/// it is not there (`VICTORY_EXACT_NO_WAIT=0`: it always waits, as before).
/// A read through the kernel that succeeds got every byte as title memory
/// holds it at that moment, which is what waiting gave; it fails, rather
/// than reading something else, where a page is away. Waiting made the
/// texture refreshes of a cutscene second 866 ms a frame, 808 of them
/// waiting for title memory to hold still (diag run of 2026-11-26 15:58,
/// with `VICTORY_TEXTURE_NO_WAIT=1`, where only exact refreshes wait).
fn exact_unlocked() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_EXACT_NO_WAIT").is_none_or(|v| v != "0"))
}

/// Since the last frame-rate line, of texture refreshes on every thread, in
/// microseconds: waiting for the texture's own lock (another thread is
/// refreshing the same texture), asking the write watch and the guards,
/// waiting for title memory to hold still (the lock the runtime takes
/// alone while it remaps, `crate::watch::title_memory_reading`), and the
/// refreshes in all.
///
/// While the world streams in, the frame line's "textures" is seconds a
/// frame in some runs and tenths in others for the same megabytes (2,566
/// ms for 110 MB in run 93, 314 ms for 132 MB in run 91; before these
/// counters, runs 81, 83, 85 and 94 each had lines of 1.5-2.9 s), and the
/// submitting thread is not running while it lasts (run 93: 240-310 ms of
/// its own time a frame beside 1,100-1,800 ms of "textures"): it waits.
/// These say for what.
pub(crate) static REFRESH_WAITS: [std::sync::atomic::AtomicU64; 4] = [const { std::sync::atomic::AtomicU64::new(0) }; 4];

/// `f`'s result, its time added to [`REFRESH_WAITS`]' place `slot`.
fn waited<T>(slot: usize, f: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let out = f();
    REFRESH_WAITS[slot].fetch_add(started.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    out
}

thread_local! {
    /// Room to read a texture's memory into: one buffer per submitting
    /// thread. Each texture kept its own, a second copy in memory of every
    /// write-watched or partly mapped texture ever sampled, for the run.
    static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Calls `f` with `size` bytes of this thread's read buffer (their
/// contents are whatever the last texture left).
fn with_read<R>(size: usize, f: impl FnOnce(&mut [u8]) -> R) -> R {
    READ.with(|read| {
        let mut read = read.borrow_mut();
        if read.len() < size {
            read.resize(size, 0);
        }
        f(&mut read[..size])
    })
}

/// Whether a texture all of whose memory is mapped is read through the
/// kernel's copy instead of in place (`VICTORY_TEXTURE_COPY=1`; off by
/// default). Round 3 of the memory work read every such texture that way
/// to be safe from pages taken away under the read; it cost 0.6 ms per MB
/// against 0.3 in place (90-105 ms a frame while the world streams in, runs
/// 72 and 73, against 20-40), and both runs with it lost the graphics
/// device, for a reason not found. The read in place is safe now for
/// another reason (`crate::watch::title_memory_reading`); this switch is
/// left to tell whether the copy was what lost the device.
fn through_copy() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_COPY").is_some_and(|v| v == "1"))
}

/// Calls `f` with the `size` bytes of title memory at `memory`, read
/// through the kernel into this thread's read buffer; pages that are not
/// there read as zeros. The bytes are those a read in place would see.
fn with_title<R>(memory: *const u8, size: usize, f: impl FnOnce(&[u8]) -> R) -> R {
    with_read(size, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), memory, size, false);
        f(read)
    })
}

/// Staging buffers alive (also those only a list still holds) and their
/// bytes.
static STAGED: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

pub(crate) fn live_staging_bytes() -> u64 {
    STAGED[1].load(std::sync::atomic::Ordering::Relaxed)
}

impl Drop for Staging {
    fn drop(&mut self) {
        use std::sync::atomic::Ordering::Relaxed;
        STAGED[0].fetch_sub(1, Relaxed);
        STAGED[1].fetch_sub(self.bytes, Relaxed);
        if let Some(gpu) = &self.gpu
            && gpu.pooled != 0
        {
            let mut all = SPARE_LINEAR.lock().unwrap_or_else(|e| e.into_inner());
            if all.1 + gpu.pooled <= LINEAR_POOL_MOST {
                all.1 += gpu.pooled;
                all.0.entry(gpu.pooled).or_default().push(SpareLinear(gpu.linear.clone()));
            }
        }
    }
}

/// For the memory line: staging buffers alive, their bytes, and how many
/// of them their texture still has (the others wait for a list's reset).
#[cfg(feature = "diagnostics")]
pub(crate) fn memory() -> [u64; 3] {
    use std::sync::atomic::Ordering::Relaxed;
    let kept = STAGING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |map| map.len() as u64);
    [STAGED[0].load(Relaxed), STAGED[1].load(Relaxed), kept]
}

/// Staging buffers let go as idle since the start, and their bytes.
static LET_GO: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// For the memory line: staging buffers let go as idle, and their bytes.
#[cfg(feature = "diagnostics")]
pub(crate) fn let_go() -> [u64; 2] {
    use std::sync::atomic::Ordering::Relaxed;
    [LET_GO[0].load(Relaxed), LET_GO[1].load(Relaxed)]
}

/// Lets go of the staging buffers no list recorded a use of for `IDLE_MS`
/// and `IDLE_FRAMES` frames and no list holds: a staging buffer is system memory the size of its
/// texture, kept so that an unchanged texture is not uploaded again, and
/// those of textures no longer sampled were kept for the run (2,246 of
/// them, 2.1 GB, at the end of run 24). The next list that samples such a
/// texture makes a staging buffer anew, detiles and uploads once more.
/// Called before a submission starts, by the thread that submits.
pub(crate) fn let_go_idle() {
    let_go_staging(crate::host::ram_idle_ms(crate::residency::headroom()));
}

/// [`let_go_idle`] with the idle time given; how many went and their bytes.
pub(crate) fn let_go_staging(idle_ms: u64) -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    const IDLE_FRAMES: u64 = 4;
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let Some(map) = map.as_mut() else {
        return (0, 0);
    };
    if map.is_empty() {
        return (0, 0);
    }
    // A list that recorded an upload or a check holds the staging until it
    // is reset: one only the table holds is named by no list, recorded or
    // running.
    let (mut went, mut bytes) = (0u64, 0u64);
    map.retain(|_, s| {
        let keep = Arc::strong_count(s) > 1
            || !crate::host::long_ago(s.used.load(Relaxed), idle_ms, IDLE_FRAMES);
        if !keep {
            LET_GO[0].fetch_add(1, Relaxed);
            LET_GO[1].fetch_add(s.bytes, Relaxed);
            went += 1;
            bytes += s.bytes;
        }
        keep
    });
    if went > 0 {
        crate::host::trail(|| format!("sweep: {went} staging buffers of textures let go ({} KiB), held by no list", bytes >> 10));
    }
    (went, bytes)
}

/// Textures the host GPU wrote by a copy or resolve: their contents are on
/// the host, not in title memory, which stays as it was.
///
/// By the resource's address, with the hash for addresses of ours
/// (`crate::host::AddressHash`) where std's SipHash was: asked by
/// [`upload_from`] for the textures draws read, and at every submission's
/// prelude uploads (per-frame review 2026-12-01). Nothing iterates the set
/// (it is only added to, asked and taken from), so its order reached
/// nothing.
static HOST_WRITTEN: Mutex<Option<HostWritten>> = Mutex::new(None);

/// See [`HOST_WRITTEN`].
type HostWritten =
    std::collections::HashSet<usize, std::hash::BuildHasherDefault<crate::host::AddressHash>>;

/// A host copy or resolve writes `resource`.
pub(crate) fn host_written(resource: This) {
    let new = {
        let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
        set.get_or_insert_with(Default::default).insert(resource as usize)
    };
    // Diagnostics (run 177): where its title memory is, for placed views
    // the title reads that memory through ([`placed_in_host_written`]).
    if new && let Some((at, desc)) = crate::resource::texture_memory(resource) {
        // SAFETY: 56 bytes in the description's layout.
        let words = unsafe { std::ptr::from_ref(&desc).cast::<[u32; 14]>().read_unaligned() };
        let bytes = crate::resource::placed_bytes(&words).unwrap_or(0);
        if !at.is_null() && bytes > 0 {
            HOST_WRITTEN_AT
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(at as u64, (bytes, words[4], words[6], words[7], words[8], resource as usize));
        }
    }
}

/// The title memory of textures the host copied into, by address: bytes
/// and description words 4, 6, 7 and 8 (width, height, layers and levels,
/// format), and the resource.
static HOST_WRITTEN_AT: Mutex<WrittenAt> = Mutex::new(std::collections::BTreeMap::new());

/// See [`HOST_WRITTEN_AT`].
type WrittenAt = std::collections::BTreeMap<u64, (u64, u32, u32, u32, u32, usize)>;

/// A texture the title placed at `address` (description words `desc`) was
/// made: says so once if it lies in the memory of a texture the host
/// copied into ([`host_written`]). Its own host copy is filled from title
/// memory, which the copy never reached: the copied texels are on the
/// card in the other texture, where no shader that reads this view finds
/// them.
pub(crate) fn placed_in_host_written(address: u64, desc: &[u32; 14]) {
    let hit = {
        let map = HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
        map.range(..=address)
            .next_back()
            .filter(|(at, d)| address < **at + d.0)
            .map(|(at, d)| (*at, *d))
    };
    if let Some((at, (bytes, width, height, layers_levels, format, _))) = hit {
        static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 200 {
            tracing::warn!(
                view_address = format_args!("{address:#x}"),
                view_offset = address - at,
                view_width = desc[4],
                view_height = desc[6],
                view_layers_levels = format_args!("{:#x}", desc[7]),
                view_format = desc[8],
                copied_address = format_args!("{at:#x}"),
                copied_bytes = bytes,
                copied_width = width,
                copied_height = height,
                copied_layers_levels = format_args!("{layers_levels:#x}"),
                copied_format = format,
                "HERO LEAD: a placed texture view lies in the memory of a texture the host copied into: it is filled from title memory, which the copy never reached"
            );
        }
    }
}

/// Whether the host GPU wrote `resource` by a copy or resolve
/// ([`host_written`]): its host copy cannot be made again from title
/// memory.
pub(crate) fn host_wrote(resource: usize) -> bool {
    HOST_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&resource))
}

/// The title released a resource; `memory` is where a texture's memory is
/// (`None` for a buffer).
pub(crate) fn forget(resource: usize, memory: Option<u64>) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&resource);
    }
    let mut set = HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(set) = set.as_mut() {
        set.remove(&resource);
    }
    // Its memory may be given to other textures now (run 177: most of the
    // "HERO LEAD" lines were views in memory a released texture had held).
    forget_written_at(
        &mut HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner()),
        resource,
        memory,
    );
    let mut through = THROUGH.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(through) = through.as_mut() {
        through.remove(&resource);
    }
}

/// Takes `resource`'s entry out of `map` ([`HOST_WRITTEN_AT`]), if it has
/// one, `memory` being where the texture's memory is (`None` for a buffer).
///
/// The whole table was scanned for it at every release of a resource
/// (per-frame review 2026-12-01). A resource has at most one entry, at its
/// own memory: [`host_written`] makes one only for a live texture, under
/// the address [`crate::resource::texture_memory`] gives (a resource's
/// memory never moves), and only the first time the resource joins
/// [`HOST_WRITTEN`], which it leaves only here, when it is released. So
/// the entry under `memory`, if that entry names `resource`, is the only
/// one the scan could find; and none for a buffer, which `texture_memory`
/// gives no memory. An entry another texture at the same memory made later
/// replaced it, and is that texture's: left, as the scan left it.
fn forget_written_at(map: &mut WrittenAt, resource: usize, memory: Option<u64>) {
    if let Some(at) = memory
        && map.get(&at).is_some_and(|d| d.5 == resource)
    {
        map.remove(&at);
    }
}

/// For tests: the resource whose entry [`HOST_WRITTEN_AT`] has at `at`.
#[cfg(test)]
pub(crate) fn written_at(at: u64) -> Option<usize> {
    HOST_WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner()).get(&at).map(|d| d.5)
}

/// Whether `resource`'s host copy takes its contents from title memory:
/// a texture the host GPU does not render to or write.
pub(crate) fn title_written(texture: &ID3D12Resource) -> bool {
    const TARGET_DEPTH_UNORDERED: i32 = 0x7;
    // SAFETY: a live resource.
    unsafe { texture.GetDesc() }.Flags.0 & TARGET_DEPTH_UNORDERED == 0
}

/// Records, once per list, the copy of `resource`'s staging buffer into
/// its host copy, and the detiling that refreshes the staging buffer at
/// submission if the memory changed. Leaves the texture in the copy
/// destination state.
pub(crate) fn upload(list: &HostList, resource: This, _texture: &ID3D12Resource) {
    #[cfg(feature = "diagnostics")]
    crate::re_mem::texture_uploaded(resource as usize);
    upload_from(list, resource, 0);
}

thread_local! {
    /// The thread records uploads for a draw that bakes from them.
    pub(crate) static BAKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The thread records the upload of a texture picked by index, of which
    /// that many bytes were found mapped just now (`u64::MAX`: not asked).
    pub(crate) static PICKING: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Whether a staging buffer made for one upload of a texture picked by index
/// is filled without asking the write watch and the guards
/// (`VICTORY_TEXTURE_ONCE=0`: with, as before). What they say is for the next
/// refresh, and there is none: the buffer goes with the upload. Asking guards
/// the texture's blocks (a change of protection, under the lock every other
/// refresh wants), and the title's next write there faults to open them.
fn once() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_ONCE").is_none_or(|v| v != "0"))
}

/// A 128-bit digest of `bytes`, to tell a texture's memory changed. (Not a
/// cryptographic one, which took 0.27 ms a megabyte, four times the detiling
/// it was to spare; nobody makes up textures to collide.) [`digest_folded`];
/// with `VICTORY_DIGEST_AES=1` on a processor with AES-NI, [`digest_aes`].
/// The digests are only compared with one another inside one run (the
/// textures' checks and [`fingerprint`]), none is written out, and which of
/// the two is used is decided once: they need not agree on a value.
pub(crate) fn digest(bytes: &[u8]) -> Digest {
    #[cfg(target_arch = "x86_64")]
    if digest_aes_on() {
        // SAFETY: asked for only where the processor has AES-NI (and SSE2,
        // which every x86-64 one has).
        return unsafe { digest_aes(bytes) };
    }
    digest_folded(bytes)
}

/// Whether [`digest`] takes [`digest_aes`]: `VICTORY_DIGEST_AES=1` and the
/// processor has AES-NI; read once (upstream review 2026-12-01).
#[cfg(target_arch = "x86_64")]
fn digest_aes_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var_os("VICTORY_DIGEST_AES").is_some_and(|v| v == "1");
        let there = std::arch::is_x86_feature_detected!("aes");
        if asked {
            tracing::info!(aes = there, "texture digest by AES rounds asked for (VICTORY_DIGEST_AES=1): {}", if there { "on" } else { "the processor has no AES-NI, the fold stays" });
        }
        asked && there
    })
}

/// [`digest`] of eight 128-bit lanes of AES rounds over 128 bytes at a time:
/// lane `i` takes the block's `i`-th 16 bytes with `aesenc` (a round of AES
/// with those bytes as its round key), eight independent chains that hide
/// the rounds' latency. Before the lanes meet, each goes through two more
/// rounds on its own, so that a change in one of the last blocks has spread
/// over all 16 bytes of its lane: met by one round, two single-bit changes in
/// two lanes cancelled one time in about 2^7 (the negative control of
/// `no_two_changes_cancel_in_the_aes_digest`). The length is mixed in at the
/// end. 117-143 GB/s from cache and 70 GB/s from memory on a Ryzen 7 7800X3D,
/// where [`digest_folded`] is 23.5 GB/s at every size; for the 38-40 MB of
/// guarded textures a frame, 1.7 ms to 0.3-0.6 ms on the submitting thread
/// (mandy's estimate).
///
/// Ported from ProjectLeonida/mandy 4959d6b63 (bobcatchris; GPL-3.0).
///
/// # Safety
/// The processor has AES-NI and SSE2.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "aes,sse2")]
unsafe fn digest_aes(bytes: &[u8]) -> Digest {
    use std::arch::x86_64::{
        __m128i, _mm_aesenc_si128, _mm_loadu_si128, _mm_set_epi64x, _mm_storeu_si128, _mm_xor_si128,
    };
    // SAFETY: the intrinsics need the features this function enables, and the
    // loads and the store are of 16 bytes inside the block, the padded block
    // and `out`.
    unsafe {
        // Round keys, a different one for every `i`: two multiplications of
        // the splitmix constants by `i + 1`, folded.
        let key = |i: u64| {
            let x = (i + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            let lo = (x ^ x >> 29).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            let hi = (x ^ x >> 31).wrapping_mul(0x94d0_49bb_1331_11eb);
            _mm_set_epi64x((hi ^ hi >> 32) as i64, (lo ^ lo >> 32) as i64)
        };
        let mut lane: [__m128i; 8] = std::array::from_fn(|i| key(i as u64));
        let mut absorb = |block: &[u8; 128]| {
            let at = block.as_ptr().cast::<__m128i>();
            for (i, one) in lane.iter_mut().enumerate() {
                *one = _mm_aesenc_si128(*one, _mm_loadu_si128(at.add(i)));
            }
        };
        let mut blocks = bytes.chunks_exact(128);
        for block in &mut blocks {
            absorb(block.try_into().unwrap_or(&[0; 128]));
        }
        let rest = blocks.remainder();
        let mut last = [0u8; 128];
        last[..rest.len()].copy_from_slice(rest);
        absorb(&last);
        let mut met = _mm_set_epi64x(bytes.len() as i64, !(bytes.len() as i64));
        for (i, one) in lane.iter().enumerate() {
            let own = _mm_aesenc_si128(_mm_aesenc_si128(*one, key(8 + i as u64)), key(16 + i as u64));
            met = _mm_xor_si128(met, own);
        }
        let met = _mm_aesenc_si128(_mm_aesenc_si128(met, key(24)), key(25));
        let mut out = [0u8; 16];
        _mm_storeu_si128(out.as_mut_ptr().cast(), met);
        Digest(u128::from_le_bytes(out))
    }
}

/// [`digest`] of four lanes of folded multiplications over 64 bytes at a
/// time (23.5 GB/s at every size on a Ryzen 7 7800X3D: the multiplications
/// are the limit, not the memory).
fn digest_folded(bytes: &[u8]) -> Digest {
    const K: [u64; 8] = [
        0xa076_1d64_78bd_642f,
        0xe703_7ed1_a0b4_28db,
        0x8ebc_6af0_9c88_c6e3,
        0x5899_65cc_7537_4cc3,
        0x1d8e_4e27_c47d_124f,
        0xeb44_acca_b455_d165,
        0x9e37_79b9_7f4a_7c15,
        0xc2b2_ae3d_27d4_eb4f,
    ];
    let fold = |a: u64, b: u64| {
        let p = u128::from(a) * u128::from(b);
        p as u64 ^ (p >> 64) as u64
    };
    let word = |b: &[u8]| {
        let mut w = [0; 8];
        w[..b.len()].copy_from_slice(b);
        u64::from_le_bytes(w)
    };
    let mut lanes = [K[0], K[1], K[2], K[3]];
    let mut step = |block: &[u8; 64]| {
        for (i, lane) in lanes.iter_mut().enumerate() {
            let a = word(&block[16 * i..16 * i + 8]);
            let b = word(&block[16 * i + 8..16 * i + 16]);
            // (What went in is added again: a product with a factor of zero
            // forgets neither the lane nor the block.)
            *lane = fold(a ^ K[4 + i], b ^ *lane).wrapping_add(a.rotate_left(23) ^ lane.rotate_left(41)) ^ b;
        }
    };
    let mut blocks = bytes.chunks_exact(64);
    for block in &mut blocks {
        step(block.try_into().unwrap_or(&[0; 64]));
    }
    let rest = blocks.remainder();
    let mut last = [0u8; 64];
    last[..rest.len()].copy_from_slice(rest);
    step(&last);
    let len = bytes.len() as u64;
    let low = fold(lanes[0] ^ K[1], lanes[1] ^ len) ^ fold(lanes[2] ^ K[3], lanes[3] ^ K[5]);
    let high = fold(lanes[0].rotate_left(32) ^ K[6], lanes[2] ^ len) ^ fold(lanes[1].rotate_left(32) ^ K[7], lanes[3] ^ K[2]);
    Digest(u128::from(low) << 64 | u128::from(high))
}

/// See [`digest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Digest(u128);

/// [`upload`] of the levels from `first` on, the ones a view shows: of a
/// texture the title placed there may be no memory of the larger ones, and
/// what lies there is another texture's. (After victory-amd 4436f8f1.)
/// Whether `list` has recorded [`upload_from`]'s upload of `resource`
/// from level `first` (or been asked to: see [`UPLOAD_STAGED`]).
pub(crate) fn upload_listed(list: &HostList, resource: This, first: u32) -> bool {
    let first = if crate::resource::held_only() { first } else { 0 };
    list.used(upload_key(resource, first))
}

/// The key [`upload_from`] asks `HostList::first_use` with.
fn upload_key(resource: This, first: u32) -> usize {
    1 << 63 | (resource as usize) << 4 | first as usize & 15
}

thread_local! {
    /// Set by [`upload_from`] when it found or made the texture's staging
    /// buffer (its upload is recorded or checked at submission): for a
    /// caller that must know the upload happened.
    pub(crate) static UPLOAD_STAGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// [`upload_from`]'s first checks of the upload whose key is `key`
/// ([`upload_key`]): whether it goes on. `used` and `first_use` are the
/// list's (`HostList::used`, `HostList::first_use`), `host_written` whether
/// the host wrote the texture ([`is_host_written`]).
///
/// A key the list already asked about ends here whatever the rest says:
/// the host-written check returns, and so does `first_use`, which finds the
/// key there and changes nothing. So it is asked first, and the global
/// host-written set's lock is not taken for each of the list's later uses
/// of the texture (per-frame review 2026-12-01).
fn upload_due(
    key: usize,
    used: impl FnOnce(usize) -> bool,
    host_written: impl FnOnce() -> bool,
    first_use: impl FnOnce(usize) -> bool,
) -> bool {
    if used(key) {
        return false;
    }
    // shortcut: a texture the host copied into keeps the host's contents
    // even if the title later writes its memory too.
    if host_written() {
        return false;
    }
    // Once a list for each first level; not again for one that the list's
    // upload of larger ones held too.
    first_use(key)
}

pub(crate) fn upload_from(list: &HostList, resource: This, first: u32) {
    let first = if crate::resource::held_only() { first } else { 0 };
    let due = upload_due(
        upload_key(resource, first),
        |key| list.used(key),
        || is_host_written(resource as usize),
        |key| list.first_use(key),
    );
    if !due {
        return;
    }
    if !list.first_use(resource as usize) && staged_from(resource) <= first {
        return;
    }
    let Some(copy) = crate::resource::host_copy(resource) else {
        return;
    };
    let texture = &copy.texture;
    ahead::listed(&copy);
    let Some(staging) = staging(resource, &copy, first) else {
        return;
    };
    UPLOAD_STAGED.set(true);
    use std::sync::atomic::Ordering::Relaxed;
    let baking = BAKING.get();
    if baking {
        staging.exact.store(true, Relaxed);
    }
    let picking = PICKING.get();
    if picking.is_none() {
        // A draw samples it through a table: kept and checked from here on.
        staging.once.store(false, Relaxed);
    }
    staging.used.store(crate::host::moment(), Relaxed);
    // Levels on demand: a view of the texture now starts at another
    // level, or another texture now starts inside its span, with no byte
    // of its memory changed. The levels are judged anew: detiled again at
    // this list's submission, and uploaded by this list.
    if staging.on_demand && staging.judgement() != staging.judged() {
        staging.forget();
        staging.dirty.store(true, Relaxed);
    }
    // Levels on demand: the last upload left a held level without tiles
    // (the card had no room, or no heap could be had), and nothing else
    // would record an upload again until the title writes the texture: the
    // level stayed empty, the texture blurred or black. Asked again about
    // once a second, and only when the card has room; the staging buffer
    // still holds the level's bytes.
    if staging.on_demand {
        let since = staging.waiting.load(Relaxed);
        if since != 0 && crate::host::long_ago(since, 1000, 2) {
            if crate::resource::room_lately() {
                staging.waiting.store(0, Relaxed);
                staging.dirty.store(true, Relaxed);
                crate::tiles::STATS[10].fetch_add(1, Relaxed);
            } else {
                staging.waiting.store(crate::host::moment().max(1), Relaxed);
            }
        }
    }
    // The video decoder cycles CPU-written linear plane buffers. Keep a
    // dedicated per-list upload buffer through the list's GPU fence so
    // concurrent frames never overwrite each other or stall on staging hashes.
    if staging.movie_plane() {
        let (at, len) = staging.memory();
        let footprint = staging.footprints[0].Footprint;
        let pitch = footprint.RowPitch as usize;
        let bytes = pitch * staging.rows[0] as usize;
        let plane = staging.clone();
        let Some(source) = list.plane_upload(bytes as u64, (at, len), move |dst| {
            fill_plane(&plane.layout, at, len, dst, bytes, pitch);
        }) else {
            once!("no upload buffer for a CPU-written movie plane");
            return;
        };
        record_upload(list, resource, texture, &staging, &source, 0);
        staging.uploaded.store(true, Relaxed);
        return;
    }
    // With `VICTORY_PRELUDE_UPLOADS=1`: whether to upload is decided when
    // the list is submitted, after the check that refreshes the staging
    // buffer, and the copy goes on the list's prelude ([`PreludeUpload`]).
    if prelude_uploads() && !baking {
        if no_wait() && fill_unlocked() {
            let there = match picking {
                Some(there) if there != u64::MAX => there,
                _ => mapped_bytes(staging.memory, staging.read),
            };
            staging.expected.store(there, Relaxed);
        }
        let on_demand = if staging.on_demand { crate::resource::host_tiled(resource) } else { None };
        list.defer_prelude_upload(PreludeUpload { staging, copy, on_demand, resource: resource as usize });
        return;
    }
    // The host texture has the staging buffer's contents: only the check
    // at submission is left, and what it finds changed the next list that
    // samples the texture uploads (a frame late where every list of the
    // frame was recorded before that check). During a one-shot bake we
    // always record the copy so any change found at submission lands in
    // VRAM before the bake draw executes.
    if !baking && staging.uploaded.load(Relaxed) && !staging.dirty.load(Relaxed) {
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexSkipped, 1);
        list.defer_texture(staging);
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(crate::copystat::C::TexUploads, 1);
    if no_wait() && fill_unlocked() {
        let there = match picking {
            Some(there) if there != u64::MAX => there,
            _ => mapped_bytes(staging.memory, staging.read),
        };
        staging.expected.store(there, Relaxed);
    }
    record_upload(list, resource, texture, &staging, staging.copy_source(), staging.copy_base());
    // On the card's way: the list's prelude detiles the staging buffer into
    // the buffer the copies above read, at submission.
    if staging.gpu.is_some() {
        list.detile_first(staging.clone());
    }
    // When the list is submitted, its copy takes what the staging buffer
    // holds by then: noted before the check below, which sets `dirty`
    // again if it detiles (the next list then uploads once more).
    {
        let staging = staging.clone();
        list.defer_host(move || {
            staging.uploaded.store(true, Relaxed);
            staging.dirty.store(false, Relaxed);
        });
    }
    // A host copy that took the place of one with fewer levels: the slots
    // that show that one are made again once this upload has run.
    if staging.first == staging.level0 && copy.grown.swap(false, Relaxed) {
        let start = staging.memory as u64;
        list.defer_host(move || crate::descriptor::host::levels_changed_after(start));
    }
    let noted = staging.clone();
    // Levels on demand (`crate::tiles`): after the check below, in the
    // order of this list's steps, and before the list is executed, the
    // levels the staging buffer holds as the title's are given the card's
    // memory if they have none. The list copies every level, so each one
    // given here is written whole by it (the rest are copies into no
    // memory, which the card drops).
    let on_demand = if staging.on_demand { crate::resource::host_tiled(resource) } else { None };
    let Some(on_demand) = on_demand else {
        // Once per submission however many of its lists sample the texture.
        list.defer_texture(staging);
        // Then what the list's copy puts in the host copy is known.
        list.defer_host(move || noted.note_held());
        return;
    };
    list.defer_texture(staging.clone());
    list.defer_host(move || {
        let waiting = on_demand.uploaded(staging.detiled.load(Relaxed), staging.memory as u64);
        staging.waiting.store(if waiting { crate::host::moment().max(1) } else { 0 }, Relaxed);
        // A texture picked by index has no staging buffer after this
        // upload: its slots are made due again by the texture pass.
        if waiting {
            crate::descriptor::host::levels_waiting(staging.memory as u64);
        }
    });
}

/// Whether title textures that lists sample are uploaded on each list's
/// prelude at submission, when the check that refreshes the staging buffer
/// has run, if it changed or was never uploaded (`VICTORY_PRELUDE_UPLOADS=1`;
/// off: the list records the upload when it samples the texture, if the
/// staging buffer was changed then, as before; bakes and movie planes keep
/// that either way).
///
/// Ported from Belobug/VIctory-Belobug-AMD 5d6bd84 ("Upload title textures
/// in submission prelude to fix frame-order & flickering"), where it is the
/// only way. Recorded when the list samples a texture, an upload is left out
/// if the staging buffer held what the host copy holds at that moment; the
/// check at submission may then find the memory changed and detile it, and
/// only the next list that samples the texture uploads that: a frame late
/// when every list of the frame was recorded before the check (a ring of
/// video buffers then shows an old picture, a texture streamed in shows the
/// last one for a frame). Decided at submission, the copy takes what the
/// check found, in the submission that samples it. A candidate of the
/// flicker at scene loads (analysis 6.12).
pub(crate) fn prelude_uploads() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRELUDE_UPLOADS").is_some_and(|v| v == "1"))
}

/// Whether the prelude of the list being submitted records the upload into
/// a host texture ([`PreludeUpload::finish_refresh`]): `Some(first upload)`
/// when it was never uploaded or its staging buffer was detiled since the
/// last upload; `None` when the host texture holds what the staging buffer
/// holds. (Ported from Belobug/VIctory-Belobug-AMD 5d6bd84.)
fn claim_upload(uploaded: &std::sync::atomic::AtomicBool, dirty: &std::sync::atomic::AtomicBool) -> Option<bool> {
    use std::sync::atomic::Ordering::AcqRel;
    let was_uploaded = uploaded.swap(true, AcqRel);
    let was_dirty = dirty.swap(false, AcqRel);
    (!was_uploaded || was_dirty).then_some(!was_uploaded)
}

/// A title texture a list samples, its upload decided at the list's
/// submission ([`prelude_uploads`]): its staging buffer, its host copy (both
/// held by the list until it is reset), and its levels on demand. (Ported
/// from Belobug/VIctory-Belobug-AMD 5d6bd84, without its texture store's
/// prefill, which this tree does not have.)
#[derive(Clone)]
pub(crate) struct PreludeUpload {
    staging: Arc<Staging>,
    pub(crate) copy: Arc<crate::resource::HostTexture>,
    on_demand: Option<crate::resource::OnDemand>,
    /// The title's texture, for the check at submission that the host has
    /// not written it since the list was recorded ([`host_written`]).
    resource: usize,
}

/// Whether a host copy or resolve has written the title's texture `resource`.
fn is_host_written(resource: usize) -> bool {
    HOST_WRITTEN.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|set| set.contains(&resource))
}

/// `VICTORY_PRELUDE_RECHECK=0`: a prelude upload is not checked again at
/// submission for a host write made after its list was recorded (as before).
fn prelude_recheck() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_PRELUDE_RECHECK").is_none_or(|v| v != "0"))
}

impl PreludeUpload {
    /// The staging buffer, for the submission's check (`Step::Texture`).
    pub(crate) fn staging(&self) -> Arc<Staging> {
        self.staging.clone()
    }

    /// On the submitting thread, once the check that refreshes the staging
    /// buffer has run for this submission: `Some(first upload)` if the
    /// list's prelude records the copy into the host texture, with what the
    /// list's own upload noted when it was recorded (a host copy grown, the
    /// levels on demand given memory, what the host copy holds).
    pub(crate) fn finish_refresh(&self) -> Option<bool> {
        use std::sync::atomic::Ordering::Relaxed;
        // The host wrote the texture (a bake's copy into it) after this list
        // was recorded, on another recording thread: its title memory holds
        // what it held before, often another texture's bytes, and copying it
        // over the host's contents left them there for good (no later list
        // uploads a host-written texture): a character's baked skin drawn as
        // coloured specks or a blue face for a whole scene, in about half the
        // runs (the diner's bartender).
        if prelude_recheck() && is_host_written(self.resource) {
            static SKIPPED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SKIPPED.fetch_add(1, Relaxed) + 1;
            if n <= 8 || n.is_power_of_two() {
                // SAFETY: a live texture.
                let desc = unsafe { self.copy.texture.GetDesc() };
                tracing::warn!(
                    n,
                    resource = format_args!("{:#x}", self.resource),
                    width = desc.Width,
                    height = desc.Height,
                    format = desc.Format.0,
                    "prelude upload left out: the host wrote the texture after the list that samples it was recorded"
                );
            }
            return None;
        }
        let Some(first_upload) = claim_upload(&self.staging.uploaded, &self.staging.dirty) else {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexSkipped, 1);
            return None;
        };
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexUploads, 1);
        // A host copy that took the place of one with fewer levels: the slots
        // that show that one are made again once this upload has run.
        if self.staging.first == self.staging.level0 && self.copy.grown.swap(false, Relaxed) {
            crate::descriptor::host::levels_changed_after(self.staging.memory as u64);
        }
        // Levels on demand (`crate::tiles`): the held levels the staging
        // buffer holds as the title's are given the card's memory before the
        // prelude copies into them; else what the host copy now holds is
        // noted.
        match &self.on_demand {
            Some(on_demand) => {
                let waiting = on_demand.uploaded(self.staging.detiled.load(Relaxed), self.staging.memory as u64);
                self.staging.waiting.store(if waiting { crate::host::moment().max(1) } else { 0 }, Relaxed);
                // A texture picked by index has no staging buffer after this
                // upload: its slots are made due again by the texture pass.
                if waiting {
                    crate::descriptor::host::levels_waiting(self.staging.memory as u64);
                }
            }
            None => self.staging.note_held(),
        }
        Some(first_upload)
    }

    /// Records the copy of the staging buffer into the host texture on
    /// `list` (the prelude), the host texture in the copy destination state.
    pub(crate) fn record(&self, list: &ID3D12GraphicsCommandList) {
        let texture = &self.copy.texture;
        // The staging buffer lives as long as `self.staging`, which the
        // list's steps hold until it is reset.
        for (i, footprint) in self.staging.footprints.iter().enumerate() {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: self.staging.first - self.staging.level0 + i as u32,
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(self.staging.copy_source()) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: self.staging.copy_base() + footprint.Offset,
                        ..*footprint
                    },
                },
            };
            // SAFETY: an open list; both locations name live resources.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
}

fn record_upload(
    list: &HostList,
    resource: This,
    texture: &ID3D12Resource,
    staging: &Staging,
    source: &ID3D12Resource,
    base: u64,
) {
    use std::sync::atomic::Ordering::Relaxed;
    const COPY_DEST: u32 = 0x400;
    // A texture cut from a block may lie where another did: what the card
    // holds of that one is done with before the first upload into this one.
    if !staging.uploaded.load(Relaxed) && crate::pool::is_pooled(texture) {
        let aliasing = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Aliasing: std::mem::ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                    pResourceBefore: std::mem::ManuallyDrop::new(None),
                    // SAFETY: a borrowed pointer the barrier never releases.
                    pResourceAfter: unsafe { std::mem::transmute_copy(texture) },
                }),
            },
        };
        // SAFETY: an open list and a live texture.
        unsafe { list.list.ResourceBarrier(&[aliasing]) };
    }
    crate::list::ensure_state(list, resource, COPY_DEST);
    // The staging/plane upload buffer lives until the list is reset.
    for (i, footprint) in staging.footprints.iter().enumerate() {
        #[cfg(feature = "diagnostics")]
        {
            let f = footprint.Footprint;
            // SAFETY: live resources.
            let (gpu, d) = unsafe { (source.GetGPUVirtualAddress(), texture.GetDesc()) };
            let len = u64::from(f.RowPitch) * u64::from(staging.rows[i]) * u64::from(f.Depth);
            list.note_read(
                || {
                    format!(
                        "texture upload {resource:?} ({}x{}x{} f{} mips {}) sub {i} of {} from staging {gpu:#x}+{:#x}: offset {:#x} {}x{}x{} pitch {}",
                        d.Width,
                        d.Height,
                        d.DepthOrArraySize,
                        d.Format.0,
                        d.MipLevels,
                        staging.footprints.len(),
                        staging.size,
                        base + footprint.Offset,
                        f.Width,
                        f.Height,
                        f.Depth,
                        f.RowPitch
                    )
                },
                (gpu + base + footprint.Offset, len),
            );
        }
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: staging.first - staging.level0 + i as u32,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(source) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: base + footprint.Offset,
                    ..*footprint
                },
            },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

/// Fills a list's upload buffer (`bytes` at `dst`) with the CPU-written
/// plane at `at` (`len` bytes of title memory), rows `pitch` bytes apart,
/// when the list is submitted (`HostList::plane_upload`'s step): once for
/// each list that uses the plane. With [`plane_lockless`] it is first read
/// without the runtime's mapping lock ([`plane_unlocked`]); otherwise, and
/// wherever that read is not kept, with the lock, as before
/// ([`fill_plane_locked`]).
fn fill_plane(
    layout: &victory_formats::texture::Layout,
    at: usize,
    len: usize,
    dst: usize,
    bytes: usize,
    pitch: usize,
) {
    // SAFETY: the list owns this full upload allocation until its GPU work completes.
    let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut u8, bytes) };
    let (changes, read) = (crate::watch::changes, crate::host::read_into);
    if plane_lockless() && plane_unlocked(layout, at, len, out, pitch, changes, read) {
        return;
    }
    fill_plane_locked(layout, at, len, out, pitch);
}

/// Whether a CPU-written plane ([`Staging::movie_plane`]) is read into its
/// list's upload buffer without the runtime's mapping lock first
/// (`VICTORY_PLANE_LOCKLESS=1`; off by default: with the lock, as before).
///
/// Ported from readmet3xt-lab/foxhound v0.8 (5126fa3a, readmet3xt-lab,
/// GPL-3.0-or-later; `VICTORY_PLANE_PIN`, on there), fork review 2026-12-02.
/// There the thread that submits waited for the lock here behind the
/// title's remapping of its memory (85 to 375 times a frame while a scene
/// streams in): 19 waits and 4.9 ms a frame (RTX 4070 SUPER, Windows), gone
/// with the read without it.
///
/// Why such a read, where it is kept, is the read with the lock: it cannot
/// fault, as `crate::host::read_into` reads through a safe copy or the
/// kernel, which fail on a page that is away, and the plane is detiled
/// from our own buffer, never from title memory in place. And the lock
/// only keeps what title memory shows from changing during the read: every
/// such change is made between the two steps of `crate::watch::changes`
/// (odd while one is under way: `crate::watch::title_memory_remapping`). A
/// read begun at an even count that ends at the same count overlapped no
/// change, and is what a read holding the lock then would have read. Any
/// other read is thrown away and made again with the lock. (foxhound keeps
/// every read that found all its pages; one that a change overlapped can
/// hold some pages from before it and some from after.)
fn plane_lockless() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_PLANE_LOCKLESS.get() {
        return on;
    }
    // (Read once; with `VICTORY_AB` naming it, diagnostics builds, on and off
    // while the title runs: each upload chooses for itself, and one read
    // without the lock that a change overlapped is made again with it.)
    crate::asked_for!("VICTORY_PLANE_LOCKLESS")
}

#[cfg(test)]
thread_local! {
    /// A test's choice for [`plane_lockless`], for its thread only.
    static TEST_PLANE_LOCKLESS: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Whether the plane's rows lie in title memory as the upload buffer has
/// them, so that one read of `bytes` fills it.
fn plane_straight(
    layout: &victory_formats::texture::Layout,
    len: usize,
    bytes: usize,
    pitch: usize,
) -> bool {
    let mip = &layout.mips[0];
    mip.offset == 0
        && mip.pitch as usize * layout.desc.element_bytes as usize == pitch
        && bytes <= len
}

/// [`fill_plane`]'s read without the runtime's mapping lock
/// ([`plane_lockless`]): whether `out` now holds what the read with the
/// lock would have put there. Not if a change of what title memory shows
/// was under way when it began or began before it ended (`changes`:
/// `crate::watch::changes`), if a page was not there (`read`:
/// `crate::host::read_into`), or if the plane could not be detiled: then
/// the caller reads it with the lock.
fn plane_unlocked(
    layout: &victory_formats::texture::Layout,
    at: usize,
    len: usize,
    out: &mut [u8],
    pitch: usize,
    changes: impl Fn() -> u64,
    read: impl Fn(*const u8, &mut [u8]) -> bool,
) -> bool {
    // (A diagnostics mode that leaves copies out or makes them plainly,
    // `crate::copystat::mode`: as before.)
    #[cfg(feature = "diagnostics")]
    if crate::copystat::mode() != 0 {
        return false;
    }
    let since = changes();
    if !since.is_multiple_of(2) {
        return false;
    }
    let bytes = out.len();
    let whole = if plane_straight(layout, len, bytes, pitch) {
        read(at as *const u8, out)
    } else {
        with_read(len, |buffer| {
            read(at as *const u8, buffer) && layout.detile(buffer, 0, 0, out, pitch, bytes).is_ok()
        })
    };
    whole && changes() == since
}

/// [`fill_plane`] with the runtime's mapping lock held, as it always was.
fn fill_plane_locked(
    layout: &victory_formats::texture::Layout,
    at: usize,
    len: usize,
    out: &mut [u8],
    pitch: usize,
) {
    let _pin = crate::watch::title_memory_reading();
    let bytes = out.len();
    if plane_straight(layout, len, bytes, pitch) && crate::host::read_into(at as *const _, out) {
        return;
    }
    with_read(len, |read| {
        crate::host::copy_mapped(read.as_mut_ptr(), at as *const u8, len, false);
        if let Err(error) = layout.detile(read, 0, 0, out, pitch, bytes) {
            out.fill(0);
            once!("could not copy the linear plane into the list's upload buffer: {error:?}");
        }
    });
}

/// Levels on demand: the levels a list claimed for its zeros
/// (`crate::tiles::Tiled::claim`), held by the list's submission-time
/// step. A list that is reset without having been submitted gives the
/// claim up, or the next list that writes those levels would send no zeros
/// and what its write does not cover would be what the tiles' last owner
/// left.
struct Claimed {
    on_demand: crate::resource::OnDemand,
    fresh: u32,
    ran: std::sync::atomic::AtomicBool,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        if self.fresh != 0
            && !*self.ran.get_mut()
            && let Some(tiled) = self.on_demand.tiled()
        {
            tiled.unclaim(self.fresh);
        }
    }
}

/// Records copies of zeros into every subresource of `texture`, which is in
/// the copy destination state.
pub(crate) fn zeros(list: &HostList, host: &crate::host::Host, texture: &ID3D12Resource) {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let layers = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D { 1 } else { u32::from(d.DepthOrArraySize) };
    let count = u32::from(d.MipLevels) * layers;
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut bytes = 0u64;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device
            .GetCopyableFootprints(&d, 0, count, 0, Some(footprints.as_mut_ptr()), None, None, Some(&mut bytes));
    }
    if bytes == 0 || bytes == u64::MAX {
        return;
    }
    let Some((buffer, data)) = list.upload(host, bytes) else {
        return;
    };
    // SAFETY: a mapped buffer of `bytes` bytes, just made.
    unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
    for (i, footprint) in footprints.iter().enumerate() {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i as u32 },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above; the list holds the buffer until it is reset.
            pResource: unsafe { std::mem::transmute_copy(&buffer) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: *footprint },
        };
        // SAFETY: an open list; both locations name live resources.
        unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
    }
}

/// Levels on demand (`crate::tiles`): the card itself is about to write
/// title texture `resource` in `list` (a copy or a resolve into level
/// `level`, or into every level). If its host copy `texture` was made
/// without memory, the levels written get theirs when the list is
/// submitted, ahead of it on the queue; the ones that have none yet are
/// first written with zeros, here in the same list, so that what the
/// card's write does not cover is not what the tiles' last owner left.
/// To be called before the list is brought to the state of that write.
/// shortcut: two lists that write the same new level, submitted in the
/// other order than recorded, lose the first one's write under the zeros
/// of the other; so does an upload recorded and not yet submitted.
pub(crate) fn card_writes(list: &HostList, resource: This, texture: &ID3D12Resource, level: Option<u32>) {
    let Some(on_demand) = crate::resource::host_tiled(resource) else {
        return;
    };
    let Some(tiled) = on_demand.tiled() else {
        return;
    };
    let levels = match level {
        Some(level) => tiled.with_level(level),
        None => tiled.every_level(),
    };
    if levels == 0 {
        return;
    }
    let fresh = tiled.claim(levels);
    // Of them, the ones whose zeros could not be recorded.
    let mut unzeroed = if host().is_none() { fresh } else { 0 };
    if fresh != 0
        && let Some(host) = host()
    {
        const COPY_DEST: u32 = 0x400;
        crate::list::ensure_state(list, resource, COPY_DEST);
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        for level in (0..u32::from(d.MipLevels).min(32)).filter(|&level| fresh & (1u32 << level) != 0) {
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut bytes = 0u64;
            // SAFETY: outputs for one subresource.
            unsafe {
                host.device
                    .GetCopyableFootprints(&d, level, 1, 0, Some(&mut footprint), None, None, Some(&mut bytes));
            }
            let Some((buffer, data)) = list.upload(host, bytes) else {
                // (With the levels that share its tiles, if it is one of
                // the small ones.)
                unzeroed |= tiled.with_level(level);
                continue;
            };
            // SAFETY: a mapped buffer of `bytes` bytes, just made.
            unsafe { std::ptr::write_bytes(data, 0, bytes as usize) };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: level },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above; the list holds the buffer until it is reset.
                pResource: unsafe { std::mem::transmute_copy(&buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            // SAFETY: an open list; both locations name live resources.
            unsafe { list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
    // A new level without its zeros gets no tiles from this list: the
    // card's write into it is lost (the level reads zeros, as before the
    // write), which is less wrong than a part write over what the tiles'
    // last owner left. The next list that writes it claims it again.
    unzeroed &= fresh;
    if unzeroed != 0 {
        tiled.unclaim(unzeroed);
    }
    let levels = levels & !unzeroed;
    if levels == 0 {
        return;
    }
    let memory = crate::resource::texture_memory(resource).map_or(0, |(memory, _)| memory as u64);
    let step = Claimed {
        on_demand,
        fresh: fresh & !unzeroed,
        ran: std::sync::atomic::AtomicBool::new(false),
    };
    list.defer_host(move || {
        step.ran.store(true, std::sync::atomic::Ordering::Relaxed);
        step.on_demand.card_wrote(levels, memory);
    });
}

/// Bink writes its luma plane as `R8_UNORM` (already recognised exactly) and
/// its alpha plane as `A8_UNORM`. The alpha plane is still a one-byte CPU
/// decoder plane whose still letterbox edges frame generation would move, so
/// it extends the movie gate even though its upload path stays as it was.
/// This is the format of the 22:12:09 near-miss in the 2026-11-27 log
/// (`format=65`, 2048x2048), where only the Bink signal held the gate.
fn movie_alpha_plane_format(format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT) -> bool {
    format == windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_A8_UNORM
}

#[cfg(test)]
mod tabled_levels_tests {
    use super::staging_covers;

    /// `VICTORY_TABLED_LEVELS=1` (PR #25): a slot picked by index counts as
    /// uploaded only if its texture's staging buffer holds the levels the
    /// slot shows, of the copy the texture has now.
    #[test]
    fn a_staging_buffer_covers_the_levels_a_slot_shows_of_the_copy_it_has_now() {
        // A buffer from level 0 holds what any view shows.
        assert!(staging_covers(0, 7, 0, 0, 7));
        assert!(staging_covers(0, 7, 3, 0, 7));
        // A table draw's buffer begins at its own view's first level: a slot
        // showing the larger levels before it reads levels never filled.
        assert!(staging_covers(2, 7, 2, 0, 7));
        assert!(staging_covers(2, 7, 4, 0, 7));
        assert!(!staging_covers(2, 7, 0, 0, 7), "levels 0 and 1 were never staged");
        assert!(!staging_covers(2, 7, 1, 0, 7));
        // The copy holds levels from its base on: a view from below the base
        // reads from the base.
        assert!(staging_covers(2, 7, 0, 2, 7));
        assert!(!staging_covers(3, 7, 0, 2, 7), "the copy's level 2 was never staged");
        // A buffer made for the copy the texture had before it grew holds
        // nothing of this one.
        assert!(!staging_covers(0, 6, 0, 0, 7));
        assert!(!staging_covers(0, 8, 0, 0, 7));
    }
}

#[cfg(test)]
mod movie_plane_tests {
    use super::movie_alpha_plane_format;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_A8_UNORM, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8_UINT};

    #[test]
    fn only_binks_alpha_plane_extends_the_gate() {
        assert!(movie_alpha_plane_format(DXGI_FORMAT_A8_UNORM));
        assert!(!movie_alpha_plane_format(DXGI_FORMAT_R8_UNORM));
        assert!(!movie_alpha_plane_format(DXGI_FORMAT_R8_UINT));
    }
}

impl Staging {
    /// Levels on demand: what says, beside the mapping, which levels of
    /// the texture are the title's now. First the lowest level a live view
    /// of the texture shows (0 without a view that says): the title's own
    /// word, a texture it holds from level 3 on is viewed from level 3.
    /// Then where the next texture placed in this one's span starts, in
    /// bytes from this one's start (`u64::MAX`: none does): for a texture
    /// viewed from level 0 although a neighbour sits where its large
    /// levels would be.
    fn judgement(&self) -> [u64; 2] {
        let start = self.memory as u64;
        let first = crate::descriptor::host::first_viewed(start).map_or(0, u64::from);
        let limit = crate::descriptor::host::next_start(start, start.saturating_add(self.layout.size))
            .map_or(u64::MAX, |at| at - start);
        [first, limit]
    }

    /// What [`Staging::judgement`] said at the last detiling.
    fn judged(&self) -> [u64; 2] {
        use std::sync::atomic::Ordering::Relaxed;
        [self.judged[0].load(Relaxed), self.judged[1].load(Relaxed)]
    }

    /// Levels on demand: the levels that are the title's now, a bit a
    /// level. A level is held if no view starts above it, its bytes end
    /// before the next texture starts, and all of them are mapped. The
    /// smallest levels share the texture's first block and are held
    /// together. (The console layout: that block first, then the other
    /// levels from the smallest up, level 0 last:
    /// `victory_formats::texture::Layout`.) A texture this cannot tell
    /// the levels of holds them all.
    fn held_levels(&self, [first, limit]: [u64; 2]) -> u32 {
        let mips = &self.layout.mips;
        if self.layout.slices != 1 || mips.is_empty() || mips.len() > 32 {
            return u32::MAX;
        }
        let tail = (self.layout.first_tail_mip as usize).min(mips.len());
        let there = |from: u64, to: u64| {
            to > from && to <= limit && committed(self.memory.wrapping_add(from as usize), (to - from) as usize)
        };
        let mut held = 0u32;
        for (level, m) in mips.iter().enumerate().take(tail) {
            let end = if level == 0 { self.layout.slice_size } else { mips[level - 1].offset };
            if level as u64 >= first && there(m.offset, end) {
                held |= 1 << level;
            }
        }
        if tail < mips.len() && there(0, self.layout.alignment.min(self.layout.slice_size)) {
            for level in tail..mips.len() {
                if level as u64 >= first {
                    held |= 1 << level;
                }
            }
        }
        held
    }

    /// Forgets what the staging buffer was last filled from: the next
    /// refresh detiles anew, whether the memory changed or not.
    fn forget(&self) {
        *self.last.lock().unwrap_or_else(|e| e.into_inner()) = Last::default();
    }

    /// The title memory the texture is read from: address and bytes.
    pub(crate) fn memory(&self) -> (usize, usize) {
        (self.memory as usize, self.read)
    }

    /// The title's level and the array slice of the staging buffer's part
    /// `i`.
    fn part(&self, i: usize) -> (u32, u32) {
        let mips = self.mips - self.first;
        (self.first + i as u32 % mips, i as u32 / mips)
    }

    /// The host copy holds what the staging buffer was filled from
    /// ([`unchanged`]).
    fn note_held(&self) {
        let hash = self.last.lock().unwrap_or_else(|e| e.into_inner()).hash;
        *self.holds.lock().unwrap_or_else(|e| e.into_inner()) = hash.map(|hash| (self.first, hash));
    }

    /// Detiles the texture memory into the staging buffer if it changed
    /// since the last time (and is mapped at all).
    pub(crate) fn refresh(&self) {
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        let _texture = crate::timeline::span("a texture's refresh");
        let read = self.refresh_now();
        let preparing = &crate::host::PREPARING;
        preparing[2].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
        preparing[3].fetch_add(read as u64, Relaxed);
    }

    fn movie_plane(&self) -> bool {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8_UNORM;
        let desc = &self.layout.desc;
        let first = self.footprints.first();
        let plane = !self.on_demand
            && desc.dimension == victory_formats::texture::Dimension::Tex2d
            && desc.swizzle.0 == 0
            && desc.depth == 1
            && desc.mips == 1
            && desc.samples == 1
            && first.is_some_and(|f| f.Offset == 0 && f.Footprint.Format == DXGI_FORMAT_R8_UNORM);
        if plane {
            return true;
        }
        // Do not widen the upload path on a guess. A close match keeps its
        // old upload; only Bink's alpha plane is known to be a real decoder
        // plane, so it extends the movie gate on its own (the 2026-11-27
        // 22:12:09 near-miss was A8_UNORM and had only the Bink signal).
        let near = desc.dimension == victory_formats::texture::Dimension::Tex2d
            && desc.swizzle.0 == 0
            && desc.element_bytes == 1
            && desc.block == 1
            && first.is_some();
        if near {
            let f = first.expect("a first footprint");
            if movie_alpha_plane_format(f.Footprint.Format) {
                // Only an open Bink movie's alpha plane is a movie plane.
                // Ordinary CPU-written A8 UI textures refresh every frame and
                // would otherwise keep the four-present lease renewed forever
                // (and, through `note_movie_plane`, the 1,200-present Bink idle
                // lease too), leaving frame generation retired after a movie.
                crate::streamline::note_alpha_plane();
                once!(
                    format = f.Footprint.Format.0,
                    size = ?[desc.width, desc.height],
                    "a CPU-written alpha movie plane was recognised by the movie gate"
                );
            } else {
                once!(
                    on_demand = self.on_demand,
                    depth = desc.depth,
                    mips = desc.mips,
                    samples = desc.samples,
                    footprints = self.footprints.len(),
                    offset = f.Offset,
                    format = f.Footprint.Format.0,
                    size = ?[desc.width, desc.height],
                    "a CPU-written plane nearly matched the movie plane upload; frame generation is held off only by the Bink signal"
                );
            }
        }
        false
    }

    /// Returns the bytes of title memory read.
    fn refresh_now(&self) -> usize {
        let whole = std::time::Instant::now();
        let read = self.refresh_timed();
        REFRESH_WAITS[3].fetch_add(whole.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
        read
    }

    fn refresh_timed(&self) -> usize {
        let size = self.read;
        let start = self.memory as usize;
        let mut last = waited(0, || self.last.lock().unwrap_or_else(|e| e.into_inner()));
        let last = &mut *last;
        let exact = self.exact.swap(false, std::sync::atomic::Ordering::Relaxed);
        let alone = self.once.load(std::sync::atomic::Ordering::Relaxed);
        if alone && !exact && last.hash.is_some() {
            return 0;
        }
        if !alone && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, false)) {
            if !exact && last.asked != 0 && written.iter().all(|&(_, w)| w <= last.asked) {
                return 0;
            }
            last.asked = now;
            // Read through the copy, which stands unmapped pages: memory of
            // big pools is too slow to ask page by page.
            with_read(size, |read| {
                crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
                self.detile(read);
            });
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexWatched, size as u64);
            return size;
        }
        // View memory has no write-watch, and a texture there was hashed
        // whole at every check: 229 MB and 51 ms a frame in a gameplay view
        // where two textures change (run 58). It is guarded now, as buffers
        // in view memory are: a write of the title's to it faults once and
        // is noted, a mapping is announced by the runtime. While neither
        // happened the texture is as it was. What the guard cannot see (a
        // write to the same pages through another view) is still found by
        // the hash, which is taken every eighth frame only, by the
        // texture's address, so the textures take turns.
        // `VICTORY_TEXTURE_GUARD=0` hashes at every check, as before.
        static GUARD: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // The guard saw no write: a change the hash finds came another way.
        let mut blind = false;
        if !alone
            && *GUARD.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_GUARD").is_none_or(|v| v != "0"))
            && let Some((now, written)) = waited(1, || crate::watch::writes(start, start + size, true))
        {
            const HASH_EVERY: u64 = 8;
            let unwritten = last.asked != 0 && written.iter().all(|&(_, w)| w <= last.asked);
            last.asked = now;
            let frame = crate::frame::current();
            let turn = frame
                .wrapping_add((start >> 16) as u64)
                .is_multiple_of(HASH_EVERY);
            // A texture starts hot: one written that way from its first
            // frames on changes before the hash has ever caught it.
            if last.hot_until == 0 {
                last.hot_until = frame + HOT_FRAMES;
            }
            let hot = hot_textures() && frame < last.hot_until;
            // A quiet texture takes one of its turns in N ([`hash_backoff`]).
            let skipped = turn
                && !hot
                && hash_backoff()
                && turn_skipped(frame, start, last.quiet, backoff_after(), backoff_every(), HASH_EVERY);
            if !exact && unwritten && (!turn || skipped) && !hot {
                return 0;
            }
            if !unwritten {
                last.quiet = 0;
            }
            blind = unwritten;
        }
        // A change the guard did not see: hashed at every check for a while.
        let found_blind = |last: &mut Last| {
            last.quiet = 0;
            if blind && hot_textures() {
                last.hot_until = crate::frame::current() + HOT_FRAMES;
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexHot, 1);
            }
        };
        // From here on the texture's memory may be read in place. Held until
        // that read is done: the runtime changes what title memory shows
        // only with this taken alone, so what `committed` finds mapped
        // stays mapped (see `crate::watch::title_memory_reading`; without
        // it a page went between the asking and the read in runs 71 and
        // 74).
        static LOCKLESS: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
            std::env::var_os("VICTORY_REFRESH_LOCKLESS").is_some_and(|v| v == "1")
        });
        if *LOCKLESS {
            let epoch = crate::watch::changes();
            if epoch.is_multiple_of(2) && with_read(size, |bytes| {
                if !crate::host::read_into(self.memory, bytes) || epoch != crate::watch::changes() {
                    return false;
                }
                let hash = digest(bytes);
                if last.hash != Some(hash) {
                    // Streamed mip selection still needs the mapping guard.
                    if self.on_demand {
                        return false;
                    }
                    last.hash = Some(hash);
                    found_blind(last);
                    self.detile(bytes);
                } else if blind {
                    last.quiet = last.quiet.saturating_add(1);
                }
                true
            }) {
                return size;
            }
        }
        let _mapped = if no_wait() && !exact {
            // Not waited for: while the runtime remaps title memory the
            // texture is read through the kernel instead, whole or not at
            // all (`no_wait`).
            let Some(mapped) = crate::watch::title_memory_reading_now() else {
                return self.refresh_unlocked(last, size);
            };
            mapped
        } else if exact && exact_unlocked() {
            match crate::watch::title_memory_reading_now() {
                Some(mapped) => mapped,
                None => match self.refresh_exact_unlocked(last, size) {
                    Some(read) => {
                        if read {
                            found_blind(last);
                        }
                        return size;
                    }
                    None => waited(2, crate::watch::title_memory_reading),
                },
            }
        } else {
            waited(2, crate::watch::title_memory_reading)
        };
        if !committed(self.memory, size) {
            // Partly mapped: a streamed texture with only some mips' pages
            // there, the usual state while it streams in. Read through the
            // copy, which stands unmapped pages (zeros), and upload what
            // is there; nothing at all mapped changes nothing.
            // shortcut: read again at most every 30 frames (reading around
            // unmapped pages is slow, and nothing tells us when pages
            // arrive): a mip that streams in shows up to 30 frames late.
            let frame = crate::frame::current();
            if !exact && last.partial.is_some_and(|at| frame < at + 30) {
                return 0;
            }
            last.partial = Some(frame);
            // (A partly mapped texture is not quiet: [`hash_backoff`].)
            last.quiet = 0;
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
            let changed = with_read(size, |read| {
                crate::host::copy_mapped(read.as_mut_ptr(), self.memory, size, false);
                let hash = digest(read);
                if last.hash == Some(hash) {
                    return false;
                }
                last.hash = Some(hash);
                if read.iter().all(|&b| b == 0) {
                    return false;
                }
                self.detile(read);
                true
            });
            #[cfg(feature = "diagnostics")]
            if changed {
                crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
            }
            if changed {
                found_blind(last);
            }
            return size;
        }
        // (A texture with pages in views the runtime keeps in its books
        // alone, `VICTORY_SOFT_VIEWS`, has no memory to read in place: its
        // bytes come from the pages, through the copy. `_mapped` is held: no
        // view becomes one of those before the read in place below is done.)
        if through_copy() || !crate::watch::soft_runs(start, size).is_empty() {
            return with_title(self.memory, size, |tiled| {
                let hash = digest(tiled);
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
                if last.hash == Some(hash) {
                    if blind {
                        last.quiet = last.quiet.saturating_add(1);
                    }
                    return size;
                }
                last.hash = Some(hash);
                found_blind(last);
                self.detile(tiled);
                #[cfg(feature = "diagnostics")]
                crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
                size
            });
        }
        // SAFETY: committed memory of the texture's layout size, and it
        // stays committed while `_mapped` is held.
        let tiled = unsafe { std::slice::from_raw_parts(self.memory, size) };
        let hash = digest(tiled);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexHashed, size as u64);
        if last.hash == Some(hash) {
            if blind {
                last.quiet = last.quiet.saturating_add(1);
            }
            return size;
        }
        last.hash = Some(hash);
        found_blind(last);
        self.detile(tiled);
        #[cfg(feature = "diagnostics")]
        crate::copystat::add(crate::copystat::C::TexChanged, size as u64);
        size
    }

    /// A refresh while the runtime is remapping title memory ([`no_wait`]):
    /// the texture is read through the kernel, which fails if a page of it
    /// is not there at this moment. Then a staging buffer that was filled
    /// before keeps what it holds and the texture is looked at again at its
    /// next refresh (what was learnt about writes to it is forgotten, so
    /// that it is not passed over as unwritten); one never filled takes the
    /// pages that are there ([`Staging::fill`]). Returns the bytes read.
    fn refresh_unlocked(&self, last: &mut Last, size: usize) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        let read = with_read(size, |read| {
            if !crate::host::read_into(self.memory, read) {
                return false;
            }
            let hash = digest(read);
            if last.hash != Some(hash) {
                last.hash = Some(hash);
                self.detile(read);
            }
            true
        });
        if read {
            UNLOCKED[0].fetch_add(1, Relaxed);
            size
        } else if last.hash.is_none() && fill_unlocked() {
            self.fill(last, size)
        } else {
            UNLOCKED[1].fetch_add(1, Relaxed);
            last.asked = 0;
            0
        }
    }

    /// An exact refresh (for a bake) that finds the runtime remapping
    /// title memory ([`exact_unlocked`]): the texture is read whole through
    /// the kernel, which needs no lock and fails if a page of it is not
    /// there; read, it is what title memory holds now, as a read under the
    /// lock would be. `Some(changed)` if read (and detiled if it changed),
    /// `None` if a page was missing: then the refresh waits for the lock
    /// as before.
    fn refresh_exact_unlocked(&self, last: &mut Last, size: usize) -> Option<bool> {
        use std::sync::atomic::Ordering::Relaxed;
        let mut changed = false;
        let read = with_read(size, |read| {
            if !crate::host::read_into(self.memory, read) {
                return false;
            }
            let hash = digest(read);
            if last.hash != Some(hash) {
                last.hash = Some(hash);
                self.detile(read);
                changed = true;
            }
            true
        });
        EXACT_UNLOCKED[usize::from(!read)].fetch_add(1, Relaxed);
        read.then_some(changed)
    }

    /// The first filling of the staging buffer while the runtime is
    /// remapping title memory, of a texture not all of which can be read:
    /// with the pages that are there, zeros for the others, as a partly
    /// mapped texture is filled under the lock. Pages that are away only
    /// for the moment of a change (the runtime unmaps the rest of a view to
    /// change one page of it) are read when that change is over. If less
    /// was read than was mapped when the upload was recorded, or is mapped
    /// now, the texture's slots are looked at again.
    fn fill(&self, last: &mut Last, size: usize) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        let start = self.memory as u64;
        let mut there = 0;
        let got = with_read(size, |read| {
            let mut got = 0;
            for _ in 0..4 {
                got = crate::host::read_there(self.memory, read) as u64;
                there = mapped_bytes(self.memory, size);
                if got >= there.max(self.expected.load(Relaxed)) {
                    break;
                }
                crate::watch::change_over();
            }
            if got != 0 {
                last.hash = Some(digest(read));
                self.detile(read);
            }
            got
        });
        last.partial = Some(crate::frame::current());
        UNLOCKED[2].fetch_add(1, Relaxed);
        if got < there.max(self.expected.load(Relaxed)) {
            UNLOCKED[3].fetch_add(1, Relaxed);
            last.asked = 0;
            crate::descriptor::host::read_short(start);
        } else {
            crate::descriptor::host::read_all(start);
        }
        size
    }

    /// Whether this staging buffer is detiled on the card (`VICTORY_GPU_DETILE`).
    pub(super) fn is_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// The buffer the list copies the texture's subresources from.
    fn copy_source(&self) -> &ID3D12Resource {
        self.gpu.as_ref().map_or(&self.buffer, |g| &g.linear)
    }

    /// Offset in [`Staging::copy_source`] where the footprints begin.
    fn copy_base(&self) -> u64 {
        if self.gpu.is_some() { 0 } else { self.base }
    }

    /// On the card's way: records in `list` (the prelude of a list of
    /// submission `submission`) the detiling of the staging buffer, unless
    /// a prelude of the same submission already did. False if nothing was
    /// recorded.
    pub(crate) fn record_detile(&self, list: &ID3D12GraphicsCommandList, submission: u64) -> bool {
        use std::sync::atomic::Ordering::Relaxed;
        let (Some(gpu), Some(detiler)) = (&self.gpu, crate::gpudetile::detiler()) else {
            return false;
        };
        if gpu.recorded.swap(submission, Relaxed) == submission {
            return false;
        }
        crate::gpudetile::record(list, detiler, &self.buffer, &gpu.linear, &gpu.jobs);
        crate::gpudetile::STATS[0].fetch_add(1, Relaxed);
        crate::gpudetile::STATS[1].fetch_add(gpu.jobs.len() as u64, Relaxed);
        true
    }

    /// Detiles `tiled` (the texture's memory) into the staging buffer.
    fn detile(&self, tiled: &[u8]) {
        self.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
        // Levels on demand: which levels are the title's is judged here,
        // once, for what the staging buffer holds from now on. The step
        // that gives levels their memory goes by this answer.
        let held = if self.on_demand {
            use std::sync::atomic::Ordering::Relaxed;
            let judged = self.judgement();
            self.judged[0].store(judged[0], Relaxed);
            self.judged[1].store(judged[1], Relaxed);
            let held = self.held_levels(judged);
            self.detiled.store(held, Relaxed);
            held
        } else {
            u32::MAX
        };
        #[cfg(feature = "diagnostics")]
        if tiled.iter().all(|&b| b == 0) {
            tracing::debug!(
                memory = ?self.memory,
                desc = ?self.layout.desc,
                "a sampled texture's memory is all zero (not streamed yet, or a failed BCPack read)"
            );
        }
        use std::sync::atomic::Ordering::Relaxed;
        let started = std::time::Instant::now();
        let size = (self.layout.size as usize).min(tiled.len());
        if let Some(mode) = BY_MODE.get(self.layout.desc.swizzle.0 as usize) {
            mode.fetch_add(size as u64, Relaxed);
        }
        if let Some(gpu) = &self.gpu {
            // The card's way: the bytes as they are, and which levels are
            // the title's; the prelude's shader does the rest.
            // SAFETY: the staging buffer's mapping holds `gpu.raw.bytes`
            // (the layout's size, then the mask and the tables), written
            // only here, under `last`'s lock.
            unsafe {
                std::ptr::copy_nonoverlapping(tiled.as_ptr(), self.data, size);
                crate::gpudetile::write_mask(&gpu.raw, self.data, held);
            }
            crate::gpudetile::STATS[2].fetch_add(size as u64, Relaxed);
            crate::gpudetile::STATS[3].fetch_add(started.elapsed().as_micros() as u64, Relaxed);
            return;
        }
        DETILED[1].fetch_add(size as u64, Relaxed);
        DETILED[2].fetch_add(1, Relaxed);
        let _timed = DetileTimed(started);
        for (i, (footprint, &rows)) in self.footprints.iter().zip(&self.rows).enumerate() {
            let (mip, slice) = self.part(i);
            let f = footprint.Footprint;
            let pitch = f.RowPitch as usize;
            // The last row of the last subresource is not padded to its pitch
            // (VIctory 4fc9d70): to the end of the buffer at most, where a
            // block of the pool goes on with another texture's.
            let len = (pitch * rows as usize * f.Depth as usize)
                .min(self.bytes.saturating_sub(footprint.Offset) as usize);
            // SAFETY: the subresource's part of the mapped staging buffer.
            let linear = unsafe {
                std::slice::from_raw_parts_mut(self.data.add(footprint.Offset as usize), len)
            };
            if mip < 32 && held & (1 << mip) == 0 {
                // Not the title's: zeros, not what lies in that memory.
                linear.fill(0);
                continue;
            }
            if let Err(e) =
                self.layout
                    .detile(tiled, mip, slice, linear, pitch, pitch * rows as usize)
            {
                tracing::warn!(?e, mip, slice, "texture not detiled");
                return;
            }
        }
    }
}

/// Adds the time since its start to [`DETILED`] when dropped (the PC's
/// detile returns early on a refused subresource).
struct DetileTimed(std::time::Instant);

impl Drop for DetileTimed {
    fn drop(&mut self) {
        DETILED[0].fetch_add(self.0.elapsed().as_micros() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Lets go of a title texture's staging buffer (lists that recorded an
/// upload from it hold it until they have run); the next upload makes one
/// anew.
pub(crate) fn unstage(resource: This) {
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(map) = map.as_mut() {
        map.remove(&(resource as usize));
    }
}

/// Where a staged title texture's memory is: address and bytes.
pub(crate) fn staged_memory(resource: This) -> Option<(u64, u64)> {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let (at, len) = map.as_ref()?.get(&(resource as usize))?.memory();
    Some((at as u64, len as u64))
}

/// A fingerprint of the title memory `[at, at + len)`, never 0: of all of
/// it up to 48 KiB, else of 16 KiB at its start, its middle and its end
/// (a texture streams in whole mips; the small ones lie first). Read
/// through the kernel, so pages not there count as zeros.
pub(crate) fn fingerprint(at: u64, len: u64) -> u64 {
    const WINDOW: usize = 16 << 10;
    thread_local! {
        static READ: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let len = len as usize;
    let mut print = 0u128;
    READ.with(|read| {
        let mut read = read.borrow_mut();
        read.resize(3 * WINDOW, 0);
        let mut take = |from: usize, bytes: usize| {
            read[..bytes].fill(0);
            crate::host::copy_mapped(read.as_mut_ptr(), (at as usize + from) as *const u8, bytes, false);
            print = print.rotate_left(37) ^ digest(&read[..bytes]).0;
        };
        if len <= 3 * WINDOW {
            take(0, len);
        } else {
            take(0, WINDOW);
            take((len / 2) & !0xfff, WINDOW);
            take(len - WINDOW, WINDOW);
        }
    });
    let first = (print as u64 ^ (print >> 64) as u64).to_le_bytes();
    u64::from_le_bytes(first) | 1
}

/// Whether a title texture has a staging buffer: a list recorded its
/// upload, and the lists that sample it check it at submission.
/// For the frame listing: whether a list has uploaded `resource`'s staging
/// buffer, and whether it was detiled since. None: it has none.
#[cfg(feature = "diagnostics")]
pub(crate) fn staged_state(resource: This) -> Option<(bool, bool)> {
    use std::sync::atomic::Ordering::Relaxed;
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let staging = map.as_ref()?.get(&(resource as usize))?;
    Some((staging.uploaded.load(Relaxed), staging.dirty.load(Relaxed)))
}

/// The first level a title texture's staging buffer holds; `u32::MAX`
/// without one.
fn staged_from(resource: This) -> u32 {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|map| map.get(&(resource as usize)))
        .map_or(u32::MAX, |s| s.first)
}

/// Whether the levels from `first` on of `resource`'s host copy were filled
/// from the bytes title memory holds now: an upload would bring nothing new.
/// (Of 787 repeated uploads of a frame that streams 398 were equal in every
/// byte, and a texture uploaded again costs a staging buffer, a detiling and
/// a copy more than this look.) `VICTORY_TEXTURE_SAME=0`: not asked.
pub(crate) fn unchanged(resource: This, first: u32) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ON.get_or_init(|| std::env::var_os("VICTORY_TEXTURE_SAME").is_none_or(|v| v != "0")) {
        return false;
    }
    let Some(copy) = crate::resource::made_copy(resource) else {
        return false;
    };
    let Some((from, held)) = *copy.holds.lock().unwrap_or_else(|e| e.into_inner()) else {
        return false;
    };
    let Some((memory, _)) = crate::resource::texture_memory(resource) else {
        return false;
    };
    // The texture's own copy of its layout (per-frame review 2026-12-01):
    // the same as `texture_layout` of the description just asked for.
    let size = crate::resource::with_layout(resource, |layout| {
        (from <= crate::resource::read_from(layout, first).max(copy.base))
            .then(|| layout.bytes_from(from) as usize)
    });
    let Some(Some(size)) = size else {
        return false;
    };
    with_read(size, |read| {
        if crate::host::read_there(memory, read) == 0 {
            return false;
        }
        digest(read) == held
    })
}

/// Where the levels from `first` on of a title texture are: address and
/// bytes.
pub(crate) fn title_span(resource: This, first: u32) -> Option<(u64, u64)> {
    let (memory, _) = crate::resource::texture_memory(resource)?;
    // The texture's own copy of its layout (per-frame review 2026-12-01).
    crate::resource::with_layout(resource, |layout| {
        (memory as u64, layout.bytes_from(crate::resource::read_from(layout, first)))
    })
}

pub(crate) fn is_staged(resource: This) -> bool {
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref().is_some_and(|map| map.contains_key(&(resource as usize)))
}

/// Whether `resource` has a staging buffer that holds its host copy's
/// levels from `first` on and was made for the copy it has now. A table
/// draw's buffer begins at the first level of that draw's view, so a buffer
/// there does not say the larger levels another view shows were ever
/// filled. MTrv0/VIctory-AMD-UM 0074263a.
pub(crate) fn staged_covers(resource: This, first: u32) -> bool {
    // Asked before the table is locked, as in [`staging`].
    let Some(copy) = crate::resource::host_copy(resource) else {
        return false;
    };
    let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    map.as_ref()
        .and_then(|map| map.get(&(resource as usize)))
        .is_some_and(|s| staging_covers(s.first, s.serial, first, copy.base, copy.serial))
}

/// [`staged_covers`]' rule: a staging buffer that begins at level
/// `staged_first`, made for the host copy numbered `staged_serial`, holds
/// what a slot showing levels from `first` on reads of the copy the texture
/// has now (numbered `serial`, its levels from `base` on): it begins at or
/// before the first level the copy has of them, and it was made for this very
/// copy, not for one the texture had before it grew.
fn staging_covers(staged_first: u32, staged_serial: u64, first: u32, base: u32, serial: u64) -> bool {
    staged_first <= first.max(base) && staged_serial == serial
}

/// The bytes of a title texture's memory, and whether all of it is mapped,
/// if the texture has been staged for upload.
/// (Whether it is mapped is asked only if `ask`; else it counts as mapped.)
/// Only of a texture at an address the title mapped
/// ([`crate::resource::at_title_address`]): the memory of any other is all
/// there while it lives. The pass over textures picked by index asked it of
/// every texture object it took, 20,000-57,000 every 5 seconds, most of them
/// read through tables (a question per 256 pages: 18-111 us for 1-16 MB,
/// milliseconds when the pages had left the working set, and each such page
/// read back into it), for 66 found not all there in a whole run
/// (coolfox-20261126-223059); the pass's unattributed time went with their
/// count, 13 us each. Of one at a title address, the runtime's views of
/// physical pages answer where they cover the memory ([`all_there`]: one
/// look, under a microsecond), as they do for placed textures
/// ([`mapped_bytes`]). `VICTORY_STAGED_ASK_ALL=1`: Windows is asked of every
/// texture, as before.
pub(crate) fn staged(resource: This, ask: bool) -> Option<(u64, bool)> {
    static ALL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let s = {
        let map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
        map.as_ref()?.get(&(resource as usize))?.clone()
    };
    let whole = !ask
        || if *ALL.get_or_init(|| std::env::var_os("VICTORY_STAGED_ASK_ALL").is_some_and(|v| v == "1")) {
            committed(s.memory, s.read)
        } else {
            !crate::resource::at_title_address(resource) || all_there(s.memory, s.read)
        };
    Some((s.read as u64, whole))
}

/// Whether all of `[at, at + len)` is mapped: by the runtime's views of
/// physical pages where any lies there (as [`mapped_bytes`] asks), else by
/// asking Windows ([`committed`]).
fn all_there(at: *const u8, len: usize) -> bool {
    match by_views().then(|| crate::inplace::shown_bytes(at as usize, len)).flatten() {
        Some(there) => there >= len as u64,
        None => committed(at, len),
    }
}

/// Whether how much of title memory is mapped is asked of the runtime's
/// views of physical pages first (`VICTORY_MAPPED_BY_VIEWS=0`: of Windows).
fn by_views() -> bool {
    static BY_VIEWS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *BY_VIEWS.get_or_init(|| std::env::var_os("VICTORY_MAPPED_BY_VIEWS").is_none_or(|v| v != "0"))
}

/// Whether `[at, at + len)` is committed memory (streamed textures may be
/// unmapped until their pages arrive).
pub(crate) fn committed(at: *const u8, len: usize) -> bool {
    if crate::watch::soft().is_some() {
        // Views the runtime keeps in its books alone (`VICTORY_SOFT_VIEWS`)
        // are committed as far as the title goes, and stay as they are;
        // Windows is asked about what lies between them.
        let runs = crate::watch::soft_runs(at as usize, len);
        if runs.is_empty() {
            return committed_there(at, len);
        }
        let (mut from, end) = (at as usize, at as usize + len);
        for (run, bytes) in runs {
            if run > from && !committed_there(from as *const u8, run - from) {
                return false;
            }
            from = run + bytes;
        }
        return from >= end || committed_there(from as *const u8, end - from);
    }
    // Memory the runtime mapped lazily is committed as far as the title
    // goes: made real before Windows is asked.
    crate::watch::materialize(at as usize, len);
    committed_there(at, len)
}

/// [`committed`], of memory the host has mapped or has not.
fn committed_there(at: *const u8, len: usize) -> bool {
    if by_query() {
        return committed_by_query(at, len);
    }
    if len == 0 {
        return true;
    }
    let (there, of) = readable(at as usize, len, true);
    there == of
}

/// Whether the two questions above and below are put to `VirtualQuery`, as
/// they were (`VICTORY_COMMITTED_QUERY=1`). `VirtualQuery` answers with the
/// length of the run of pages in the same state, which it finds by walking
/// the page tables to the run's end: 8.8 ms for one question in the title's
/// 1.1 GB block (round 6). The pass over the heap's views asks three or
/// more of them for every texture slot that is due, 3,000 slots a frame
/// when the card has no room (run 75): that pass then ran 208-264 ms, and
/// while it ran the submitting thread's write-watch askings waited behind
/// the walks (run 76: 8-22 askings a frame of 6-21 ms each, 46-172 ms).
fn by_query() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_COMMITTED_QUERY").is_some_and(|v| v == "1"))
}

/// Of the kernel's pages that hold `[at, at + len)` (`len > 0`): how many
/// can be read, and how many there are; with `all`, it stops at the first
/// that cannot. One question to the kernel for up to 256 pages at once
/// (`QueryWorkingSetEx`: the state of each page asked about, no walk); a
/// page not in the working set may still be there (never touched, or
/// trimmed), and a one-byte read through the kernel says.
/// A page that is committed and may not be read counts as not there, which
/// is what the callers ask for: they read or write the memory next.
fn readable(at: usize, len: usize, all: bool) -> (usize, usize) {
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    const KERNEL_PAGE: usize = 4096;
    let (first, last) = (at / KERNEL_PAGE, at.saturating_add(len - 1) / KERNEL_PAGE);
    let of = last - first + 1;
    let mut there = 0;
    // SAFETY: plain data.
    let mut info: [PSAPI_WORKING_SET_EX_INFORMATION; 256] = unsafe { std::mem::zeroed() };
    let mut page = first;
    while page <= last {
        let n = (last - page + 1).min(info.len());
        for (i, entry) in info[..n].iter_mut().enumerate() {
            entry.VirtualAddress = ((page + i) * KERNEL_PAGE) as *mut _;
        }
        // SAFETY: `n` entries of the size given; our own process.
        let asked = unsafe {
            K32QueryWorkingSetEx(
                GetCurrentProcess(),
                info.as_mut_ptr().cast(),
                (n * size_of::<PSAPI_WORKING_SET_EX_INFORMATION>()) as u32,
            )
        } != 0;
        for (i, entry) in info[..n].iter().enumerate() {
            // Bit 0 of the answer: the page is in the working set.
            // SAFETY: plain data the query filled in.
            let valid = asked && unsafe { entry.VirtualAttributes.Flags } & 1 != 0;
            let mut byte = [0u8];
            if valid || crate::host::read_into(((page + i) * KERNEL_PAGE) as *const u8, &mut byte) {
                there += 1;
            } else if all {
                return (there, of);
            }
        }
        page += n;
    }
    (there, of)
}

fn committed_by_query(at: *const u8, len: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut p = at as usize;
    let end = p + len;
    while p < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(p as *const _, &mut info, size_of_val(&info)) };
        if n == 0 || info.State != MEM_COMMIT {
            return false;
        }
        p = info.BaseAddress as usize + info.RegionSize;
    }
    true
}

/// How many bytes of `[at, at + len)` are committed memory: all of a
/// texture that is there, some of one streaming in (its smaller mips lie
/// at the start of its memory, and their pages are mapped first), none of
/// one not there. With neither the first nor the last page committed the
/// answer is none without a look at the pages between (two queries for the
/// slots whose texture is away, which are asked again and again).
pub(crate) fn mapped_bytes(at: *const u8, len: usize) -> u64 {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    if len == 0 {
        return 0;
    }
    let start = at as usize;
    let end = start.saturating_add(len);
    // Streamed textures lie in views of physical pages, of which the runtime
    // knows which are there: one look, where the host was asked for every
    // 64 KiB of the texture (and once more for each that is not there).
    // `VICTORY_MAPPED_BY_VIEWS=0`: the host is asked, as before.
    if by_views()
        && let Some(there) = crate::inplace::shown_bytes(start, len)
    {
        return there;
    }
    if !committed(at, 1) && !committed((end - 1) as *const u8, 1) {
        return 0;
    }
    if !by_query() {
        static BY_PAGE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *BY_PAGE.get_or_init(|| std::env::var_os("VICTORY_MAPPED_BY_PAGE").is_some_and(|v| v == "1")) {
            // By page, without the walk: whole pages, cut to the range.
            let (there, _) = readable(start, len, false);
            return (there as u64 * 4096).min(len as u64);
        }
        // By 64 KiB block, one page asked of each: the title's memory is
        // mapped in blocks of that size (the console's page), and the
        // answer is a measure of how much of a texture has arrived, not a
        // promise that every byte can be read (the upload reads through the
        // kernel). By page, a texture half there cost a failed kernel read
        // for each of its missing pages, every frame it stayed due: 1,663
        // textures "uploaded in part" kept the pass over the heap's views at
        // 90-160 ms a frame (run 81). `VICTORY_MAPPED_BY_PAGE=1`: by page.
        const BLOCK: usize = 64 << 10;
        let mut there = 0u64;
        let mut block = start & !(BLOCK - 1);
        while block < end {
            let (lo, hi) = (block.max(start), block.saturating_add(BLOCK).min(end));
            if readable(lo, 1, true).0 == 1 {
                there += (hi - lo) as u64;
            }
            block = block.saturating_add(BLOCK);
        }
        return there;
    }
    let (mut p, mut there) = (start, 0u64);
    while p < end {
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(p as *const _, &mut info, size_of_val(&info)) };
        let next = (info.BaseAddress as usize).saturating_add(info.RegionSize).min(end);
        if n == 0 || next <= p {
            break;
        }
        if info.State == MEM_COMMIT {
            there += (next - p) as u64;
        }
        p = next;
    }
    there
}

/// Whether all of `[at, at + len)` is proven unmapped: no view of physical
/// pages the runtime keeps touches it (`crate::inplace::shown_bytes`), nor a
/// view it keeps in its books alone (`VICTORY_SOFT_VIEWS`), and every region
/// Windows has there is free or only reserved. Any region it cannot tell, or
/// a range broken into more regions than its own size in 64 KiB units (an
/// unmapped view leaves a placeholder of 64 KiB at least) plus two, is not.
/// [`mapped_bytes`] answers "none" when neither end is mapped, whatever lies
/// between; a host copy let go on that loses what a mapped middle holds.
/// `_reading`: the caller holds the mapping still until it has let go.
/// Ported from Broadside-RT 61df6b30, with 01a8414a's bound (a fixed 64
/// regions never proved a texture over 4 MB mapped a page at a time).
pub(crate) fn wholly_unmapped(at: usize, len: usize, _reading: &crate::watch::Reading) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_FREE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, VirtualQuery,
    };
    let Some(end) = at.checked_add(len) else {
        return false;
    };
    if at == 0 || len == 0 || crate::inplace::shown_bytes(at, len).is_some() {
        return false;
    }
    if crate::watch::soft().is_some() && !crate::watch::soft_runs(at, len).is_empty() {
        return false;
    }
    let mut cursor = at;
    for _ in 0..len.div_ceil(64 << 10).saturating_add(2) {
        if cursor >= end {
            return true;
        }
        // SAFETY: plain data filled in by the query.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a valid out pointer of the right size.
        let n = unsafe { VirtualQuery(cursor as *const _, &mut info, size_of_val(&info)) };
        let base = info.BaseAddress as usize;
        let Some(next) = base.checked_add(info.RegionSize) else {
            return false;
        };
        if n != size_of_val(&info)
            || base > cursor
            || next <= cursor
            || !matches!(info.State, MEM_FREE | MEM_RESERVE)
        {
            return false;
        }
        cursor = next;
    }
    cursor >= end
}

/// A committed page between two reserved ones: not wholly unmapped, until it
/// is decommitted (Broadside-RT 61df6b30).
#[cfg(test)]
#[test]
fn a_committed_middle_page_is_not_wholly_unmapped() {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE,
        VirtualAlloc, VirtualFree,
    };
    const PAGE: usize = 4096;
    // SAFETY: a new private reservation for this test alone.
    let base = unsafe { VirtualAlloc(std::ptr::null(), 3 * PAGE, MEM_RESERVE, PAGE_NOACCESS) };
    assert!(!base.is_null());
    let middle = (base as usize + PAGE) as *mut std::ffi::c_void;
    // SAFETY: the middle page of the reservation above.
    assert_eq!(
        unsafe { VirtualAlloc(middle, PAGE, MEM_COMMIT, PAGE_READWRITE) },
        middle
    );
    {
        let reading = crate::watch::title_memory_reading();
        assert!(!wholly_unmapped(base as usize, 3 * PAGE, &reading));
    }
    // SAFETY: this test's committed page.
    assert_ne!(unsafe { VirtualFree(middle, PAGE, MEM_DECOMMIT) }, 0);
    {
        let reading = crate::watch::title_memory_reading();
        assert!(wholly_unmapped(base as usize, 3 * PAGE, &reading));
    }
    // SAFETY: this test's reservation, whole.
    assert_ne!(unsafe { VirtualFree(base, 0, MEM_RELEASE) }, 0);
}

/// A range of more than 64 placeholders, all unmapped (what an unmapped
/// texture mapped a page at a time leaves), is wholly unmapped
/// (Broadside-RT 01a8414a).
#[cfg(test)]
#[test]
fn many_placeholders_side_by_side_are_wholly_unmapped() {
    use windows_sys::Win32::System::Memory::{
        MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS,
        VirtualAlloc2, VirtualFree,
    };
    const UNIT: usize = 64 << 10;
    const UNITS: usize = 100;
    // SAFETY: a new placeholder reservation for this test alone.
    let base = unsafe {
        VirtualAlloc2(
            std::ptr::null_mut(),
            std::ptr::null(),
            UNITS * UNIT,
            MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
            PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        )
    } as usize;
    assert_ne!(base, 0);
    // Cut into one placeholder per unit, as views of a page each leave it.
    for k in 0..UNITS - 1 {
        // SAFETY: a unit of the placeholder above.
        assert_ne!(
            unsafe {
                VirtualFree(
                    (base + k * UNIT) as _,
                    UNIT,
                    MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER,
                )
            },
            0
        );
    }
    {
        let reading = crate::watch::title_memory_reading();
        assert!(wholly_unmapped(base, UNITS * UNIT, &reading));
        assert!(wholly_unmapped(
            base + UNIT / 2,
            UNITS * UNIT - UNIT,
            &reading
        ));
    }
    for k in 0..UNITS {
        // SAFETY: each placeholder of this test's reservation.
        assert_ne!(
            unsafe { VirtualFree((base + k * UNIT) as _, 0, MEM_RELEASE) },
            0
        );
    }
}

/// The staging state of a title texture, made on first use.
fn staging(resource: This, copy: &crate::resource::HostTexture, first: u32) -> Option<Arc<Staging>> {
    let texture = &copy.texture;
    // Asked before the table is locked: the sweep lets go of a staging
    // buffer with its texture's host side locked, in that order.
    let on_demand = crate::resource::host_tiled(resource).is_some();
    let mut map = STAGING.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    if let Some(s) = map.get(&(resource as usize))
        && s.first <= first.max(copy.base)
        && s.serial == copy.serial
    {
        return Some(s.clone());
    }
    let (memory, desc) = crate::resource::texture_memory(resource)?;
    let Some(layout) = crate::resource::texture_layout(&desc).map(|t| t.planes[0].layout.clone())
    else {
        once!(
            ?desc,
            "texture contents without a console layout not uploaded"
        );
        return None;
    };
    if layout.desc.swizzle.xor() {
        once!(?desc, "texture contents in an XOR mode not uploaded");
        return None;
    }
    let host = host()?;
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    let level0 = copy.base;
    let mips = level0 + u32::from(d.MipLevels);
    let first = crate::resource::read_from(&layout, first).max(level0).min(mips - 1);
    let read = layout.bytes_from(first) as usize;
    let count = if d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE3D {
        mips - first
    } else {
        (mips - first) * u32::from(d.DepthOrArraySize)
    };
    let mut footprints = vec![D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default(); count as usize];
    let mut rows = vec![0u32; count as usize];
    let mut total = 0;
    // SAFETY: outputs for `count` subresources.
    unsafe {
        host.device.GetCopyableFootprints(
            &d,
            first - level0,
            count,
            0,
            Some(footprints.as_mut_ptr()),
            Some(rows.as_mut_ptr()),
            None,
            Some(&mut total),
        );
    }
    // On the card's way (`VICTORY_GPU_DETILE`): the dispatches, if every
    // subresource can be detiled so, and the buffer they write. Only full
    // textures starting at mip 0 use the GPU path so `footprints` matches
    // `0..mips` per slice and the upload buffer begins at GPU offset 0.
    let gpu = if first == 0 && level0 == 0 && crate::gpudetile::on() && crate::gpudetile::detiler().is_some() {
        let raw = crate::gpudetile::raw_layout(&layout);
        let jobs = crate::gpudetile::jobs(&layout, &footprints, &rows, mips, &raw);
        let linear = jobs.as_ref().and_then(|_| linear_buffer(host, total));
        match (jobs, linear) {
            (Some(jobs), Some((linear, pooled))) => {
                crate::gpudetile::STATS[4].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(Gpu { linear, pooled, raw, jobs, recorded: std::sync::atomic::AtomicU64::new(0) })
            }
            _ => {
                crate::gpudetile::STATS[5].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                None
            }
        }
    } else {
        None
    };
    let upload_bytes = gpu.as_ref().map_or(total, |g| g.raw.bytes);
    let pooled_piece = if gpu.is_some() { None } else { crate::pool::staging(host, upload_bytes) };
    let (piece, buffer, base, data) = match pooled_piece {
        Some((piece, buffer, base, data)) => (Some(piece), buffer, base, data),
        None => {
            let speculative = PICKING.get().is_some() && !BAKING.get();
            if crate::residency::upload_refused()
                || (speculative && !crate::residency::allow_staging_growth(false))
            {
                crate::residency::note_staging_deferred();
                return None;
            }
            let (buffer, data) = host.upload_buffer(upload_bytes)?;
            crate::host::name(&buffer, || {
                format!(
                    "staging of {resource:?} {}x{}x{} f{}",
                    d.Width, d.Height, d.DepthOrArraySize, d.Format.0
                )
            });
            (None, buffer, 0, data)
        }
    };
    if let Some(gpu) = &gpu {
        // SAFETY: a new staging buffer of `raw.bytes` (all zeros: the
        // texture reads as zeros until its first detiling, as on the PC's
        // way) that nothing else holds.
        unsafe { crate::gpudetile::write_tables(&layout, &gpu.raw, data) };
    }
    tracing::debug!(?desc, total, "texture contents uploaded from title memory");
    STAGED[0].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    STAGED[1].fetch_add(upload_bytes, std::sync::atomic::Ordering::Relaxed);
    let s = Arc::new(Staging {
        buffer,
        base,
        _piece: piece,
        #[cfg(feature = "diagnostics")]
        size: upload_bytes,
        data,
        footprints,
        rows,
        layout,
        mips,
        first,
        level0,
        read,
        serial: copy.serial,
        holds: copy.holds.clone(),
        once: std::sync::atomic::AtomicBool::new(once() && !on_demand && PICKING.get().is_some()),
        bytes: upload_bytes,
        memory,
        last: Mutex::default(),
        dirty: std::sync::atomic::AtomicBool::new(true),
        uploaded: std::sync::atomic::AtomicBool::new(false),
        used: std::sync::atomic::AtomicU64::new(crate::host::moment()),
        expected: std::sync::atomic::AtomicU64::new(0),
        on_demand,
        detiled: std::sync::atomic::AtomicU32::new(0),
        judged: [const { std::sync::atomic::AtomicU64::new(0) }; 2],
        waiting: std::sync::atomic::AtomicU64::new(0),
        exact: std::sync::atomic::AtomicBool::new(BAKING.get()),
        gpu,
    });
    map.insert(resource as usize, s.clone());
    Some(s)
}

#[cfg(test)]
mod title_memory_tests {
    use super::with_title;

    /// Whether memory is all there is answered by the runtime's views of
    /// physical pages where they lie, and by Windows where none does.
    #[test]
    fn all_there_asks_the_views_where_they_lie() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};
        const BLOCK: usize = 64 << 10;
        // SAFETY: a reservation of our own, its first two blocks committed.
        let at = unsafe {
            let at = VirtualAlloc(std::ptr::null(), 4 * BLOCK, MEM_RESERVE, PAGE_READWRITE);
            VirtualAlloc(at, 2 * BLOCK, MEM_COMMIT, PAGE_READWRITE);
            at as usize
        };
        let there = |len| super::all_there(at as *const u8, len);
        assert!(there(2 * BLOCK));
        assert!(!there(3 * BLOCK));
        // The runtime's views of the first two blocks answer for them.
        for block in 0..2 {
            crate::title_memory_view(at + block * BLOCK, BLOCK, 9, 0);
        }
        assert!(there(2 * BLOCK));
        assert!(!there(3 * BLOCK));
        crate::inplace::views_gone(at, 4 * BLOCK);
        // SAFETY: our reservation, released whole.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }

    /// Title memory whose tail is reserved and not committed reads through
    /// the copy as its bytes and then zeros, without a fault; so does
    /// memory a page of which is taken away between two reads, and the
    /// zeros are zeros whatever the read buffer held before.
    #[test]
    fn an_uncommitted_tail_reads_as_zeros() {
        use windows_sys::Win32::System::Memory::*;
        const HEAD: usize = 0xb_0000;
        const SIZE: usize = 0x20_0000;
        // SAFETY: a private reservation of our own; only committed pages
        // are written in place, and nothing else reads them in place.
        unsafe {
            // The read buffer holds something else first.
            let other = vec![0x77u8; SIZE];
            with_title(other.as_ptr(), SIZE, |bytes| assert!(bytes.iter().all(|&b| b == 0x77)));
            let base = VirtualAlloc(std::ptr::null(), SIZE, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
            assert!(!base.is_null());
            assert_eq!(VirtualAlloc(base.cast(), HEAD, MEM_COMMIT, PAGE_READWRITE), base.cast());
            base.write_bytes(0x5a, HEAD);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..HEAD].iter().all(|&b| b == 0x5a), "what is mapped");
                assert!(bytes[HEAD..].iter().all(|&b| b == 0), "what is not: zeros");
            });
            // The title takes a page in the middle away: zeros from then
            // on, the rest as before.
            assert_ne!(VirtualFree(base.add(0x4_0000).cast(), 0x1_0000, MEM_DECOMMIT), 0);
            with_title(base, SIZE, |bytes| {
                assert!(bytes[..0x4_0000].iter().all(|&b| b == 0x5a));
                assert!(bytes[0x4_0000..0x5_0000].iter().all(|&b| b == 0));
                assert!(bytes[0x5_0000..HEAD].iter().all(|&b| b == 0x5a));
                assert!(bytes[HEAD..].iter().all(|&b| b == 0));
            });
            assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
        }
    }

    /// The texture both device-loss runs named last (16 texels wide, 4 or 8
    /// high, format 10, layout 0x100, console flags 0x300000; its memory
    /// began 0x300 into a page in run 73 and 0x700 in run 72, and here also
    /// 0xf00, so that a page line runs through it): what the detiling is
    /// given and what it writes are the same read in place and read through
    /// the copy, and the rows it writes end where the staging buffer the
    /// host sizes for it ends (896 bytes for 4 rows of 128 bytes 256 apart,
    /// 1,920 for 8).
    #[test]
    fn the_small_texture_of_runs_72_and_73_detiles_the_same_both_ways() {
        use windows_sys::Win32::System::Memory::*;
        for (height, within) in [(4u32, 0x300usize), (8, 0x700), (4, 0xf00), (8, 0xf00)] {
            // The description as the log printed it, word for word.
            let words: [u32; 14] = [3, 0, 0, 0, 16, 0, height, 65537, 10, 1, 0, 256, 3_145_728, 0];
            // SAFETY: fourteen words are a resource description (56 bytes,
            // plain numbers).
            let desc: crate::resource::ResourceDesc = unsafe { std::mem::transmute(words) };
            let layout = crate::resource::texture_layout(&desc)
                .expect("a console layout")
                .planes[0]
                .layout
                .clone();
            let size = layout.size as usize;
            let (row, pitch) = (16 * 8, 256usize);
            assert!(size >= row * height as usize, "the layout holds every texel");
            // Committed pages and a reserved one after them; the texture
            // begins `within` bytes into the first, as the title placed it.
            // SAFETY: our own reservation; the committed part is written
            // and read in place, by this thread alone.
            unsafe {
                let pages = size.div_ceil(4096) + 1;
                let base = VirtualAlloc(std::ptr::null(), (pages + 1) * 4096, MEM_RESERVE, PAGE_NOACCESS).cast::<u8>();
                assert!(!base.is_null());
                assert_eq!(VirtualAlloc(base.cast(), pages * 4096, MEM_COMMIT, PAGE_READWRITE), base.cast());
                for i in 0..pages * 4096 {
                    base.add(i).write((i * 7 + i / 251) as u8);
                }
                let memory = base.add(within);
                let in_place = std::slice::from_raw_parts(memory, size);
                // The bytes: the same in place and through the copy.
                with_title(memory, size, |copied| assert_eq!(copied, in_place));
                // What the detiling writes: the same, and inside the bytes
                // the host's staging buffer for this texture has.
                let staged = (height as usize - 1) * pitch + row;
                assert_eq!(staged, if height == 4 { 896 } else { 1920 });
                let detile = |tiled: &[u8]| {
                    // The slice `Staging::detile` hands over: whole rows.
                    let mut linear = vec![0xeeu8; pitch * height as usize];
                    layout
                        .detile(tiled, 0, 0, &mut linear, pitch, pitch * height as usize)
                        .expect("detiled");
                    linear
                };
                let direct = detile(in_place);
                let through = with_title(memory, size, |copied| detile(copied));
                assert_eq!(direct, through);
                for y in 0..height as usize {
                    assert!(direct[y * pitch..][..row].iter().any(|&b| b != 0xee), "row {y} written");
                    assert!(direct[y * pitch + row..(y + 1) * pitch].iter().all(|&b| b == 0xee), "nothing past row {y}");
                }
                // A buffer of exactly the staged bytes is enough.
                let mut exact = vec![0u8; staged];
                layout
                    .detile(in_place, 0, 0, &mut exact, pitch, pitch * height as usize)
                    .expect("the staging buffer's bytes are enough");
                assert_ne!(VirtualFree(base.cast(), 0, MEM_RELEASE), 0);
            }
        }
    }
}

/// [`claim_upload`] (ported from Belobug/VIctory-Belobug-AMD 5d6bd84).
#[cfg(test)]
mod prelude_upload_tests {
    use super::claim_upload;
    use std::sync::atomic::{AtomicBool, Ordering::Release};

    /// The first upload is claimed, a second list of the submission skips,
    /// an unchanged texture skips, a changed one is claimed in the same
    /// submission, every time it changes.
    #[test]
    fn first_upload_clean_skip_and_immediate_same_frame_reupload() {
        let uploaded = AtomicBool::new(false);
        let dirty = AtomicBool::new(true);
        assert_eq!(claim_upload(&uploaded, &dirty), Some(true));
        assert_eq!(claim_upload(&uploaded, &dirty), None);
        assert_eq!(claim_upload(&uploaded, &dirty), None);
        dirty.store(true, Release);
        assert_eq!(claim_upload(&uploaded, &dirty), Some(false));
        dirty.store(true, Release);
        assert_eq!(claim_upload(&uploaded, &dirty), Some(false));
    }

    /// A ring of three buffers written in turn (a video's) never shows a
    /// picture older than the one its buffer holds, a held picture
    /// included.
    #[test]
    fn three_buffer_ring_never_displays_stale_frame() {
        let ring: [(AtomicBool, AtomicBool); 3] = std::array::from_fn(|_| (AtomicBool::new(false), AtomicBool::new(true)));
        let mut shown = [0u32; 3];
        let schedule = [
            (0, 1, true),
            (1, 2, true),
            (2, 3, true),
            (0, 4, true),
            (1, 5, true),
            (1, 5, false),
            (2, 6, true),
            (0, 7, true),
            (1, 8, true),
            (2, 9, true),
            (0, 10, true),
            (1, 11, true),
        ];
        for (slot, picture, changed) in schedule {
            let (uploaded, dirty) = &ring[slot];
            if changed {
                dirty.store(true, Release);
            }
            if claim_upload(uploaded, dirty).is_some() {
                shown[slot] = picture;
            }
            assert_eq!(shown[slot], picture, "slot {slot} shows picture {} instead of {picture}", shown[slot]);
        }
    }
}

#[cfg(test)]
mod backoff_tests {
    use super::turn_skipped;

    /// A texture that is not quiet yet takes every turn; a quiet one takes one
    /// in `every`, whatever its address (the turns of different textures are
    /// spread over the frames as before; mandy b8bd37111).
    #[test]
    fn a_quiet_texture_takes_one_turn_in_n() {
        let (after, every, hash_every) = (4, 16, 8);
        for start in [0usize, 0x1_0000, 0x37_0000, 0x7ff3_0000] {
            let turns: Vec<u64> =
                (0..2048u64).filter(|f| f.wrapping_add((start >> 16) as u64).is_multiple_of(hash_every)).collect();
            assert_eq!(turns.len(), 256);
            assert!(turns.iter().all(|&f| !turn_skipped(f, start, after - 1, after, every, hash_every)));
            let taken: Vec<u64> =
                turns.iter().copied().filter(|&f| !turn_skipped(f, start, after, after, every, hash_every)).collect();
            assert_eq!(taken.len(), 16, "{start:#x}");
            // Evenly: one turn in `every`, so a missed write shows at most that many turns late.
            assert!(taken.windows(2).all(|w| w[1] - w[0] == every * hash_every), "{start:#x}");
        }
    }
}

/// How long this PC's card takes to make the allocations a staged texture needs, for
/// `cargo test -p victory-gpu allocation_costs -- --ignored --nocapture`.
#[cfg(test)]
mod allocation_costs {
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    fn texture(size: u32) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size),
            Height: size,
            DepthOrArraySize: 1,
            MipLevels: 0,
            Format: DXGI_FORMAT_BC7_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        }
    }

    fn buffer(size: u64) -> D3D12_RESOURCE_DESC {
        D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        }
    }

    fn committed(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, flags: D3D12_HEAP_FLAGS, desc: &D3D12_RESOURCE_DESC) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COMMON };
        let mut out = None;
        // SAFETY: plain creation.
        unsafe { device.CreateCommittedResource(&heap, flags, desc, state, None, &mut out) }.expect("committed");
        out.unwrap()
    }

    fn timed(what: &str, n: usize, threads: usize, make: &(dyn Fn(usize) -> ID3D12Resource + Sync)) {
        let began = std::time::Instant::now();
        let all: Vec<_> = std::thread::scope(|s| {
            (0..threads)
                .map(|t| s.spawn(move || (t..n).step_by(threads).map(make).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });
        let took = began.elapsed().as_secs_f64() * 1e3;
        println!("{what}, {threads} thread(s): {n} in {took:.1} ms, {:.0} us each", took * 1e3 / n as f64);
        drop(all);
    }

    /// What a look at how much of a texture is there costs: by questions to
    /// the host, and by the runtime's record of its views.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn look_costs() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const BLOCK: usize = 64 << 10;
        for (name, blocks, there) in [("350 KB, all there", 6, 6), ("22 MB, all there", 350, 350), ("22 MB, 1 MB there", 350, 16)] {
            let make = || {
                // SAFETY: a reservation of our own, of which the first part
                // is committed and touched.
                unsafe {
                    let at = VirtualAlloc(std::ptr::null(), blocks * BLOCK, MEM_RESERVE, PAGE_READWRITE);
                    VirtualAlloc(at, there * BLOCK, MEM_COMMIT, PAGE_READWRITE);
                    std::ptr::write_bytes(at.cast::<u8>(), 1, there * BLOCK);
                    at as usize
                }
            };
            let (asked, noted) = (make(), make());
            for block in 0..there {
                crate::title_memory_view(noted + block * BLOCK, BLOCK, 9, 0);
            }
            for (how, at) in [("asking the host", asked), ("by the views", noted)] {
                const N: u32 = 200;
                let began = std::time::Instant::now();
                for _ in 0..N {
                    assert_eq!(super::mapped_bytes(at as *const u8, blocks * BLOCK), (there * BLOCK) as u64);
                }
                println!("{name}, {how}: {:.1} us a look", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            }
            crate::inplace::views_gone(noted, blocks * BLOCK);
        }
    }

    /// What the pass over textures picked by index pays per slot outside its
    /// timed parts (2026-11-26): asking whether a staged texture's memory is
    /// all there (`staged(_, true)`, a question per 256 pages), and the
    /// fingerprint of 48 KiB made after each upload and each texture found
    /// the same. For `cargo test -p victory-gpu --release --lib pass_costs --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn pass_costs() {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        for mb in [1usize, 4, 16] {
            let len = mb << 20;
            // SAFETY: memory of our own, committed and touched.
            let at = unsafe {
                let at = VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
                std::ptr::write_bytes(at.cast::<u8>(), 1, len);
                at as usize
            };
            const N: u32 = 200;
            let began = std::time::Instant::now();
            for _ in 0..N {
                assert!(super::committed(at as *const u8, len));
            }
            println!("{mb} MB, all in the working set: whether it is all there, {:.1} us", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
            // Pages out of the working set (trimmed, as Windows does to a
            // process under pressure) are asked again by a read of a byte.
            let mut worst = 0f64;
            for _ in 0..5 {
                // SAFETY: our own process.
                unsafe { K32EmptyWorkingSet(GetCurrentProcess()) };
                let began = std::time::Instant::now();
                assert!(super::committed(at as *const u8, len));
                worst = worst.max(began.elapsed().as_secs_f64() * 1e6);
            }
            println!("{mb} MB, just trimmed from the working set: {worst:.1} us");
            let began = std::time::Instant::now();
            for _ in 0..N {
                std::hint::black_box(super::fingerprint(at as u64, len as u64));
            }
            println!("{mb} MB: a fingerprint, {:.1} us", began.elapsed().as_secs_f64() * 1e6 / f64::from(N));
        }
    }

    /// The digest tells every length and every changed byte apart, zeros
    /// among them: the one `digest` takes, and each of its two versions.
    #[test]
    fn a_digest_tells_bytes_apart() {
        tells_bytes_apart(super::digest);
        tells_bytes_apart(super::digest_folded);
        #[cfg(target_arch = "x86_64")]
        if std::arch::is_x86_feature_detected!("aes") {
            // SAFETY: the processor has AES-NI.
            tells_bytes_apart(|bytes| unsafe { super::digest_aes(bytes) });
        }
    }

    fn tells_bytes_apart(digest: impl Fn(&[u8]) -> super::Digest) {
        let zeros = [0u8; 400];
        let mut seen: Vec<super::Digest> = (0..400).map(|n| digest(&zeros[..n])).collect();
        for at in 0..400 {
            for value in [1u8, 0x80, 0xff] {
                let mut bytes = zeros;
                bytes[at] = value;
                seen.push(digest(&bytes));
            }
        }
        let text: Vec<u8> = (0..400u32).map(|i| ((i * 37) >> 2) as u8).collect();
        for at in 0..399 {
            let mut bytes = text.clone();
            bytes.swap(at, at + 1);
            if bytes != text {
                seen.push(digest(&bytes));
            }
        }
        seen.push(digest(&text));
        let n = seen.len();
        seen.sort_unstable_by_key(|d| d.0);
        seen.dedup();
        assert_eq!(seen.len(), n);
        assert_eq!(digest(&text), digest(&text.clone()));
    }

    /// [`super::digest`] before AES rounds could stand in for the fold, as it was.
    fn old_digest(bytes: &[u8]) -> super::Digest {
        const K: [u64; 8] = [
            0xa076_1d64_78bd_642f,
            0xe703_7ed1_a0b4_28db,
            0x8ebc_6af0_9c88_c6e3,
            0x5899_65cc_7537_4cc3,
            0x1d8e_4e27_c47d_124f,
            0xeb44_acca_b455_d165,
            0x9e37_79b9_7f4a_7c15,
            0xc2b2_ae3d_27d4_eb4f,
        ];
        let fold = |a: u64, b: u64| {
            let p = u128::from(a) * u128::from(b);
            p as u64 ^ (p >> 64) as u64
        };
        let word = |b: &[u8]| {
            let mut w = [0; 8];
            w[..b.len()].copy_from_slice(b);
            u64::from_le_bytes(w)
        };
        let mut lanes = [K[0], K[1], K[2], K[3]];
        let mut step = |block: &[u8; 64]| {
            for (i, lane) in lanes.iter_mut().enumerate() {
                let a = word(&block[16 * i..16 * i + 8]);
                let b = word(&block[16 * i + 8..16 * i + 16]);
                // (What went in is added again: a product with a factor of zero
                // forgets neither the lane nor the block.)
                *lane = fold(a ^ K[4 + i], b ^ *lane).wrapping_add(a.rotate_left(23) ^ lane.rotate_left(41)) ^ b;
            }
        };
        let mut blocks = bytes.chunks_exact(64);
        for block in &mut blocks {
            step(block.try_into().unwrap_or(&[0; 64]));
        }
        let rest = blocks.remainder();
        let mut last = [0u8; 64];
        last[..rest.len()].copy_from_slice(rest);
        step(&last);
        let len = bytes.len() as u64;
        let low = fold(lanes[0] ^ K[1], lanes[1] ^ len) ^ fold(lanes[2] ^ K[3], lanes[3] ^ K[5]);
        let high = fold(lanes[0].rotate_left(32) ^ K[6], lanes[2] ^ len) ^ fold(lanes[1].rotate_left(32) ^ K[7], lanes[3] ^ K[2]);
        super::Digest(u128::from(low) << 64 | u128::from(high))
    }

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    /// The fold is the digest as it was, and with `VICTORY_DIGEST_AES` unset
    /// (as here) `digest` takes it: the same value for every input, lengths
    /// around each block's edges and seeded noise.
    #[test]
    fn the_folded_digest_is_the_one_before() {
        let mut state = 0x2545_f491_4f6c_dd1d;
        let mut lengths: Vec<usize> = (0..300).collect();
        lengths.extend([511, 512, 513, 1023, 1024, 4095, 4096, 4097, 65_536, 65_537]);
        for len in lengths {
            for kind in 0..3 {
                let bytes: Vec<u8> = (0..len)
                    .map(|i| match kind {
                        0 => 0,
                        1 => 0xff,
                        _ => (xorshift(&mut state) >> (i % 7)) as u8,
                    })
                    .collect();
                let old = old_digest(&bytes);
                assert_eq!(super::digest_folded(&bytes), old, "{len} {kind}");
                assert_eq!(super::digest(&bytes), old, "{len} {kind}");
            }
        }
    }

    /// The digests of `base` with each one bit of `bits` turned over, and each
    /// two of them: how many of them are another's.
    #[cfg(target_arch = "x86_64")]
    fn collisions_among_flips(digest: &dyn Fn(&[u8]) -> super::Digest, base: &[u8], bits: &[usize]) -> usize {
        let mut all = vec![digest(base).0];
        for (k, &a) in bits.iter().enumerate() {
            let mut once = base.to_vec();
            once[a / 8] ^= 1 << (a % 8);
            all.push(digest(&once).0);
            for &c in &bits[k + 1..] {
                let mut twice = once.clone();
                twice[c / 8] ^= 1 << (c % 8);
                all.push(digest(&twice).0);
            }
        }
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        n - all.len()
    }

    /// [`super::digest_aes`] with its lanes met by one round each, as mandy
    /// first wrote it: the negative control of
    /// `no_two_changes_cancel_in_the_aes_digest`.
    ///
    /// # Safety
    /// The processor has AES-NI and SSE2.
    #[cfg(target_arch = "x86_64")]
    #[target_feature(enable = "aes,sse2")]
    unsafe fn aes_digest_met_by_one_round(bytes: &[u8]) -> super::Digest {
        use std::arch::x86_64::{__m128i, _mm_aesenc_si128, _mm_loadu_si128, _mm_set_epi64x, _mm_storeu_si128};
        // SAFETY: as in `digest_aes`.
        unsafe {
            let key = |i: u64| {
                _mm_set_epi64x(
                    (i.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ 0x9e37) as i64,
                    !i.wrapping_mul(0x9e37_79b9_7f4a_7c15) as i64,
                )
            };
            let mut lane: [__m128i; 8] = std::array::from_fn(|i| key(i as u64 + 1));
            let mut absorb = |block: &[u8; 128]| {
                let at = block.as_ptr().cast::<__m128i>();
                for (i, one) in lane.iter_mut().enumerate() {
                    *one = _mm_aesenc_si128(*one, _mm_loadu_si128(at.add(i)));
                }
            };
            let mut blocks = bytes.chunks_exact(128);
            for block in &mut blocks {
                absorb(block.try_into().unwrap_or(&[0; 128]));
            }
            let rest = blocks.remainder();
            let mut last = [0u8; 128];
            last[..rest.len()].copy_from_slice(rest);
            absorb(&last);
            let len = _mm_set_epi64x(bytes.len() as i64, !(bytes.len() as i64));
            let a = _mm_aesenc_si128(_mm_aesenc_si128(lane[0], lane[1]), key(20));
            let b = _mm_aesenc_si128(_mm_aesenc_si128(lane[2], lane[3]), len);
            let c = _mm_aesenc_si128(_mm_aesenc_si128(lane[4], lane[5]), key(21));
            let d = _mm_aesenc_si128(_mm_aesenc_si128(lane[6], lane[7]), key(22));
            let e = _mm_aesenc_si128(_mm_aesenc_si128(a, b), key(23));
            let f = _mm_aesenc_si128(_mm_aesenc_si128(c, d), key(24));
            let met = _mm_aesenc_si128(_mm_aesenc_si128(e, f), key(25));
            let mut out = [0u8; 16];
            _mm_storeu_si128(out.as_mut_ptr().cast(), met);
            super::Digest(u128::from_le_bytes(out))
        }
    }

    /// Pairs of one-bit changes, in 520 bytes of noise and of zeros (four
    /// 128-byte blocks and a tail, where a lane's change meets another's) and
    /// in 4 KiB of both spread over its blocks: no two have the same digest,
    /// as with the fold; the version whose lanes meet by one round has some
    /// (mandy 4959d6b63: 83 in this test).
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn no_two_changes_cancel_in_the_aes_digest() {
        if !std::arch::is_x86_feature_detected!("aes") {
            return;
        }
        let mut state = 0x1234_5678_9abc_def1_u64;
        let mut noise = |n: usize| -> Vec<u8> { (0..n).map(|_| xorshift(&mut state) as u8).collect() };
        // Every seventh bit of 520 bytes and the 64 of the last eight.
        let mut near: Vec<usize> = (0..520 * 8).filter(|b| b % 7 == 0).chain(4096..4160).collect();
        near.sort_unstable();
        near.dedup();
        // A bit in each of eleven places of each of 32 blocks, and the end of 4 KiB.
        let mut spread: Vec<usize> = Vec::new();
        for block in 0..32 {
            for place in [0usize, 3, 4, 15, 16, 20, 31, 64, 67, 112, 127] {
                spread.push((block * 128 + place) * 8 + (block + place) % 8);
            }
        }
        spread.extend((4096 - 70..4096).map(|b| b * 8 + 1));
        spread.sort_unstable();
        spread.dedup();
        // SAFETY (both): the processor has AES-NI.
        let real = |bytes: &[u8]| unsafe { super::digest_aes(bytes) };
        let control = |bytes: &[u8]| unsafe { aes_digest_met_by_one_round(bytes) };
        let (mut thin, mut thick) = (0, 0);
        for (base, bits) in [(noise(520), &near), (vec![0; 520], &near), (noise(4096), &spread), (vec![0; 4096], &spread)] {
            assert_eq!(collisions_among_flips(&real, &base, bits), 0, "{} bytes", base.len());
            thin += collisions_among_flips(&control, &base, bits);
            if base.len() == 520 {
                thick += collisions_among_flips(&super::digest_folded, &base, bits);
            }
        }
        assert_eq!(thick, 0, "the folded digest");
        assert!(thin > 20, "the control has {thin} of them: the test could not tell it from the real one");
    }

    /// What a texture met for the first time costs, by step, in
    /// milliseconds a megabyte on one thread: for whether a store of
    /// detiled copies on disk could be worth it (its key is a hash of the
    /// title's bytes, so reading and hashing them stay; `VICTORY_BENCH_FILE`
    /// is a big file to read past the system's cache).
    #[test]
    #[ignore = "a measurement, not a check"]
    fn cold_texture_costs() {
        let Some(host) = crate::host::host() else { return };
        let desc = [3u32, 0, 0, 0, 1024, 0, 1024, 0xb_0001, 98, 1, 0, 0x105, 0, 0];
        // SAFETY: 56 bytes in the description's layout.
        let desc = unsafe { desc.as_ptr().cast::<crate::resource::ResourceDesc>().read_unaligned() };
        let layout = crate::resource::texture_layout(&desc).unwrap().planes[0].layout.clone();
        let size = layout.size as usize;
        let title: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        let (_buffer, up) = host.upload_buffer(2 * layout.size).unwrap();
        // SAFETY: the mapping.
        let up = unsafe { std::slice::from_raw_parts_mut(up, 2 * size) };
        let mut read = vec![0u8; size];
        const N: u32 = 200;
        let per_mb = |t: std::time::Duration| t.as_secs_f64() * 1e3 / (f64::from(N) * size as f64 / 1e6);
        let timed = |what: &str, f: &mut dyn FnMut()| {
            f();
            let started = std::time::Instant::now();
            (0..N).for_each(|_| f());
            println!("{what}: {:.3} ms/MB", per_mb(started.elapsed()));
        };
        timed("read through the kernel or a safe copy", &mut || {
            std::hint::black_box(crate::host::read_into(title.as_ptr(), &mut read));
        });
        timed("blake3", &mut || {
            std::hint::black_box(blake3::hash(&title));
        });
        timed("digest", &mut || {
            std::hint::black_box(super::digest(&title));
        });
        timed("detiled into upload memory", &mut || {
            let mut at = 0;
            for (mip, m) in layout.mips.iter().enumerate() {
                let pitch = (m.width as usize * 16).next_multiple_of(256);
                let len = pitch * m.height as usize;
                layout.detile(&title, mip as u32, 0, &mut up[at..at + len], pitch, len).unwrap();
                at += len.next_multiple_of(512);
            }
        });
        timed("copied into upload memory", &mut || up[..size].copy_from_slice(&title));
        if let Some(file) = std::env::var_os("VICTORY_BENCH_FILE") {
            use std::os::windows::fs::{FileExt, OpenOptionsExt};
            const NO_BUFFERING: u32 = 0x2000_0000;
            let file = std::fs::OpenOptions::new().read(true).custom_flags(NO_BUFFERING).open(file).unwrap();
            let len = file.metadata().unwrap().len();
            let mut block = vec![0u8; size + 4096];
            let skew = block.as_ptr().align_offset(4096);
            let n = size / 4096 * 4096;
            let mut at = 0u64;
            timed("read from the disk, one request at a time", &mut || {
                at = (at + 7919 * 4096 * 64) % (len - n as u64) / 4096 * 4096;
                file.seek_read(&mut block[skew..skew + n], at).unwrap();
            });
        }
    }

    #[test]
    #[ignore = "a measurement, not a check"]
    fn allocation_costs() {
        let Some(host) = crate::host::host() else { return };
        let device = &host.device;
        let not_zeroed = D3D12_HEAP_FLAG_CREATE_NOT_ZEROED;
        const N: usize = 1000;
        for size in [128u32, 512, 1024] {
            let (t, b) = (texture(size), buffer(u64::from(size * size) * 4 / 3 + 65536));
            println!("-- BC7 {size}x{size}");
            for threads in [1, 4, 8] {
                timed("texture committed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, D3D12_HEAP_FLAG_NONE, &t));
                timed("texture committed not zeroed", N, threads, &|_| committed(device, D3D12_HEAP_TYPE_DEFAULT, not_zeroed, &t));
                let mapped = |flags| {
                    let b = &b;
                    move |_| {
                        let r = committed(device, D3D12_HEAP_TYPE_UPLOAD, flags, b);
                        let mut data = std::ptr::null_mut();
                        // SAFETY: a live upload buffer.
                        unsafe { r.Map(0, None, Some(&mut data)) }.unwrap();
                        // SAFETY: the first byte of the mapping (its first touch).
                        unsafe { data.cast::<u8>().write_volatile(1) };
                        r
                    }
                };
                timed("staging committed and mapped", N, threads, &mapped(D3D12_HEAP_FLAG_NONE));
                timed("staging committed and mapped, not zeroed", N, threads, &mapped(not_zeroed));
            }
            // SAFETY: plain query.
            let info = unsafe { device.GetResourceAllocationInfo(0, &[t]) };
            let per_heap = ((64u64 << 20) / info.SizeInBytes).max(1) as usize;
            let heaps: Vec<ID3D12Heap> = (0..N.div_ceil(per_heap))
                .map(|_| {
                    let desc = D3D12_HEAP_DESC {
                        SizeInBytes: per_heap as u64 * info.SizeInBytes,
                        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_NON_RT_DS_TEXTURES | not_zeroed,
                        ..Default::default()
                    };
                    let mut heap = None;
                    // SAFETY: plain creation.
                    unsafe { device.CreateHeap(&desc, &mut heap) }.expect("heap");
                    heap.unwrap()
                })
                .collect();
            let place = |i: usize| {
                let mut out: Option<ID3D12Resource> = None;
                let at = (i % per_heap) as u64 * info.SizeInBytes;
                // SAFETY: a part of a live heap no other texture has.
                unsafe { device.CreatePlacedResource(&heaps[i / per_heap], at, &t, D3D12_RESOURCE_STATE_COMMON, None, &mut out) }.expect("placed");
                out.unwrap()
            };
            timed("texture placed in 64 MB heaps", N, 1, &place);
            timed("texture placed in 64 MB heaps", N, 8, &place);
        }
    }
}

/// GPU tests of R9G9B9E5 views read in place ([`alias_cast`]), ported from
/// mandy d9a75eb8f / 8aaf91fd9 (its `alias_cast_tests`, root signatures
/// serialized by hand for Wine's compiler). Each skips where there is no
/// host device, or where it lacks enhanced barriers or relaxed format
/// casting ([`relaxed_format_casting`]).
#[cfg(all(test, windows))]
mod alias_cast_tests {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D::ID3DBlob;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::s;

    use super::{TEST_ALIAS_CAST, TEST_ALIAS_COPIES};
    use crate::descriptor::View;
    use crate::descriptor::host::HostHeap;
    use crate::object::{This, guid};
    use victory_shader::{ResourceType, RootType, UsedResource};

    /// Sets [`super::alias_cast`] for this thread while it lives.
    struct CastGuard(Option<bool>);

    impl CastGuard {
        fn set(cast: bool) -> Self {
            CastGuard(TEST_ALIAS_CAST.replace(Some(cast)))
        }
    }

    impl Drop for CastGuard {
        fn drop(&mut self) {
            TEST_ALIAS_CAST.set(self.0);
        }
    }

    /// Zeroed memory standing for the title's, kept for the run (the
    /// textures made at it are views of it).
    fn title_pages(bytes: usize) -> u64 {
        let layout = std::alloc::Layout::from_size_align(bytes.max(65536), 65536).unwrap();
        // SAFETY: a non-zero aligned allocation, never freed.
        unsafe { std::alloc::alloc_zeroed(layout) as u64 }
    }

    /// A title texture description: dimension, size, layers (or depth) and
    /// levels, format, flags (4: unordered access).
    fn texture_words(
        dimension: u32,
        w: u32,
        h: u32,
        layers: u16,
        levels: u16,
        format: u32,
        flags: u32,
    ) -> [u32; 14] {
        [
            dimension,
            0,
            0,
            0,
            w,
            0,
            h,
            u32::from(layers) | u32::from(levels) << 16,
            format,
            1,
            0,
            0x105,
            flags,
            0,
        ]
    }

    #[repr(C, align(8))]
    struct Aligned([u32; 14]);

    /// A title texture at `address` (`create_at_address`).
    fn texture_at(address: u64, words: &[u32; 14]) -> This {
        let aligned = Aligned(*words);
        let iid = guid(
            0x696442be,
            0xa72e,
            0x4059,
            [0xbc, 0x79, 0x5b, 0x5c, 0x98, 0x04, 0x0f, 0xad],
        );
        let mut out: This = std::ptr::null();
        let hr = crate::resource::create_at_address(
            std::ptr::null(),
            address,
            aligned.0.as_ptr().cast(),
            0,
            std::ptr::null(),
            &iid,
            &mut out,
        );
        assert_eq!(hr, 0, "create_at_address: {hr:#x}");
        out
    }

    /// The words of a shader view the title places at `address`: format,
    /// dimension, the default mapping, then the levels.
    fn placed_desc(format: u32, dimension: u32, levels: u32, address: u64) -> [u32; 16] {
        let mut desc = [0u32; 16];
        desc[..10].copy_from_slice(&[format, dimension, 5768, 0, 0, levels, 0, 0, 0, 0]);
        (desc[10], desc[11]) = (address as u32, (address >> 32) as u32);
        desc
    }

    #[derive(Clone, Copy)]
    enum Slot {
        SrvTable,
        UavTable,
        SrvUavTable,
        Uav(u32),
        Constants(u32, u32),
    }

    fn root(device: &ID3D12Device, slots: &[Slot], point_sampler: bool) -> ID3D12RootSignature {
        let range = |kind, base, offset| D3D12_DESCRIPTOR_RANGE {
            RangeType: kind,
            NumDescriptors: 1,
            BaseShaderRegister: base,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: offset,
        };
        let srv = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0, 0)];
        let uav = [range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 0, 0)];
        let srv_uav = [
            range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 0, 0),
            range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 0, 1),
        ];
        let table = |ranges: &[D3D12_DESCRIPTOR_RANGE]| D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                    NumDescriptorRanges: ranges.len() as u32,
                    pDescriptorRanges: ranges.as_ptr(),
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        };
        let params: Vec<D3D12_ROOT_PARAMETER> = slots
            .iter()
            .map(|&slot| match slot {
                Slot::SrvTable => table(&srv),
                Slot::UavTable => table(&uav),
                Slot::SrvUavTable => table(&srv_uav),
                Slot::Uav(register) => D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_UAV,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Descriptor: D3D12_ROOT_DESCRIPTOR {
                            ShaderRegister: register,
                            RegisterSpace: 0,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
                Slot::Constants(register, count) => D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: register,
                            RegisterSpace: 0,
                            Num32BitValues: count,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
                },
            })
            .collect();
        let sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MaxLOD: f32::MAX,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            ..Default::default()
        };
        let desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: u32::from(point_sampler),
            pStaticSamplers: if point_sampler {
                &sampler
            } else {
                std::ptr::null()
            },
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let (mut blob, mut error): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        // SAFETY: the parameters, ranges and sampler outlive the call; the
        // blob holds the bytes while the root signature is made.
        unsafe {
            if let Err(e) = D3D12SerializeRootSignature(
                &desc,
                D3D_ROOT_SIGNATURE_VERSION_1,
                &mut blob,
                Some(&mut error),
            ) {
                let text = error.map_or_else(String::new, |b| {
                    String::from_utf8_lossy(std::slice::from_raw_parts(
                        b.GetBufferPointer().cast::<u8>(),
                        b.GetBufferSize(),
                    ))
                    .into_owned()
                });
                panic!("D3D12SerializeRootSignature: {e}: {text}");
            }
            let blob = blob.unwrap();
            let bytes = std::slice::from_raw_parts(
                blob.GetBufferPointer().cast::<u8>(),
                blob.GetBufferSize(),
            );
            device.CreateRootSignature(0, bytes).unwrap()
        }
    }

    fn compute(
        hlsl: &str,
        slots: &[Slot],
        point_sampler: bool,
    ) -> (ID3D12RootSignature, ID3D12PipelineState) {
        let host = crate::host::host().unwrap();
        let (mut code, mut errors): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
        // SAFETY: the source and the names live through the call.
        let compiled = unsafe {
            D3DCompile(
                hlsl.as_ptr().cast(),
                hlsl.len(),
                s!("alias_cast_test"),
                None,
                None,
                s!("main"),
                s!("cs_5_0"),
                0,
                0,
                &mut code,
                Some(&mut errors),
            )
        };
        if let Err(e) = compiled {
            // SAFETY: the compiler's message, while its blob lives.
            let text = errors.map_or_else(String::new, |b| unsafe {
                String::from_utf8_lossy(std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                ))
                .into_owned()
            });
            panic!("D3DCompile: {e}: {text}");
        }
        let code = code.unwrap();
        let root = root(&host.device, slots, point_sampler);
        // SAFETY: the root signature and the code outlive the pipeline's making.
        unsafe {
            let bytes = std::slice::from_raw_parts(
                code.GetBufferPointer().cast::<u8>(),
                code.GetBufferSize(),
            );
            let pipeline: ID3D12PipelineState = host
                .device
                .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&root),
                    CS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: bytes.as_ptr().cast(),
                        BytecodeLength: bytes.len(),
                    },
                    ..Default::default()
                })
                .unwrap();
            (root, pipeline)
        }
    }

    /// Exact integer mantissas `(r, g, b)` below 512 with an exponent of
    /// 24 (a scale of 1): R9G9B9E5 reads them as `[r, g, b]`.
    fn pack(r: u32, g: u32, b: u32) -> u32 {
        24 << 27 | (r & 0x1ff) | (g & 0x1ff) << 9 | (b & 0x1ff) << 18
    }

    fn gpu_slot(heap: &HostHeap, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let host = crate::host::host().unwrap();
        // SAFETY: plain queries on a live device and heap.
        unsafe {
            let step = host
                .device
                .GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
            let start = heap.heap.GetGPUDescriptorHandleForHeapStart();
            D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: start.ptr + u64::from(slot) * u64::from(step),
            }
        }
    }

    /// The host device, if it can run these tests.
    fn host() -> Option<&'static crate::host::Host> {
        let host = crate::host::host()?;
        if !super::relaxed_format_casting(&host.device) {
            eprintln!("the host device lacks enhanced barriers or relaxed format casting: skipped");
            return None;
        }
        Some(host)
    }

    const WRITE_2D: &str = "RWTexture2D<uint> u : register(u0);\n\
        cbuffer C : register(b0) { uint packed; };\n\
        [numthreads(4, 4, 1)]\n\
        void main(uint3 id : SV_DispatchThreadID) { u[id.xy] = packed; }";

    /// R9G9B9E5 views placed over R32_UINT and R32_SINT textures a compute
    /// program writes (2D, with the view's format given or unknown; four
    /// levels; a cube of six layers; a volume) read what was written in
    /// place: no alias copy, and no host texture for the placed view; the
    /// same values as through the copy.
    #[test]
    fn castable_r9g9b9e5_views_read_written_r32_textures_without_copies() {
        let Some(host) = host() else {
            return;
        };
        let heap = HostHeap::new(false, 64).unwrap();
        let (out, out_ptr) = host.shared_buffer(4096).unwrap();
        // SAFETY: a live buffer.
        let out_gpu = unsafe { out.GetGPUVirtualAddress() };
        let write_uint = compute(WRITE_2D, &[Slot::UavTable, Slot::Constants(0, 1)], false);
        let write_sint = compute(
            "RWTexture2D<int> u : register(u0);\n\
             cbuffer C : register(b0) { uint packed; };\n\
             [numthreads(4, 4, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) { u[id.xy] = asint(packed); }",
            &[Slot::UavTable, Slot::Constants(0, 1)],
            false,
        );
        let read_2d = compute(
            "Texture2D<float3> t : register(t0);\n\
             RWByteAddressBuffer o : register(u0);\n\
             cbuffer C : register(b0) { uint level; };\n\
             [numthreads(1, 1, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) { o.Store3(level * 12, asuint(t.Load(int3(1, 1, level)))); }",
            &[Slot::SrvTable, Slot::Uav(0), Slot::Constants(0, 1)],
            false,
        );

        // 1. 2D: R32_UINT and R32_SINT, the view's format given or not;
        // copied, then read in place.
        for (format, view_format, writer) in [
            (42u32, 67u32, &write_uint),
            (43, 67, &write_sint),
            (42, 0, &write_uint),
        ] {
            let mut results = [[0.0f32; 3]; 2];
            for (i, cast) in [false, true].into_iter().enumerate() {
                let _cast = CastGuard::set(cast);
                let at = title_pages(256 << 10);
                let source = texture_at(at, &texture_words(3, 16, 16, 1, 1, format, 4));
                let srv = View::Placed(
                    false,
                    texture_words(3, 16, 16, 1, 1, 67, 0),
                    placed_desc(view_format, 4, 1, at),
                );
                let uav = View::Unordered(
                    source as usize,
                    0,
                    Some([format, 4, 0, 0, 0, 0, 0, 0, 0, 0]),
                );
                let placed = match crate::descriptor::host::placed_texture(&srv) {
                    Some(View::Shader(r, _)) => r as This,
                    _ => panic!("no placed texture"),
                };
                let slots = heap.dynamic(2).unwrap();
                heap.make_at(slots, &uav);
                heap.make_at(slots + 1, &srv);
                let copies = TEST_ALIAS_COPIES.get();
                let packed = pack(37 + format, 19, 105);
                let list = host.new_list().unwrap();
                crate::draw::readable(&list, ResourceType::Uav, &uav);
                // SAFETY: an open list and live descriptors and pipelines.
                unsafe {
                    list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
                    list.list.SetComputeRootSignature(&writer.0);
                    list.list.SetPipelineState(&writer.1);
                    list.list
                        .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots));
                    list.list
                        .SetComputeRoot32BitConstants(1, 1, (&raw const packed).cast(), 0);
                    list.list.Dispatch(4, 4, 1);
                }
                crate::draw::readable(&list, ResourceType::Srv, &srv);
                let level = 0u32;
                // SAFETY: as above.
                unsafe {
                    list.list.SetComputeRootSignature(&read_2d.0);
                    list.list.SetPipelineState(&read_2d.1);
                    list.list
                        .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 1));
                    list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                    list.list
                        .SetComputeRoot32BitConstants(2, 1, (&raw const level).cast(), 0);
                    list.list.Dispatch(1, 1, 1);
                }
                list.close();
                host.execute(&[&list]);
                let copied = TEST_ALIAS_COPIES.get() - copies;
                if cast {
                    assert_eq!(copied, 0, "a view read in place records no alias copy");
                    assert!(
                        crate::resource::made_copy(placed).is_none(),
                        "nor a host texture of its own"
                    );
                } else {
                    assert_eq!(copied, 1, "the copy, as before");
                }
                // SAFETY: the list has run; the buffer is mapped.
                results[i] = unsafe { out_ptr.cast::<[f32; 3]>().read_volatile() };
                heap.release(heap.id(), slots, 2);
                crate::object::release(source);
            }
            let want = [(37 + format) as f32, 19.0, 105.0];
            assert_eq!(
                results[1], want,
                "read in place, format {format}, view format {view_format}"
            );
            assert_eq!(results[1], results[0], "the same as through the copy");
        }

        // 2. Four levels (the screen probes' atlas): each its own light.
        {
            let _cast = CastGuard::set(true);
            let at = title_pages(512 << 10);
            let source = texture_at(at, &texture_words(3, 64, 64, 1, 4, 42, 4));
            let srv = View::Placed(
                false,
                texture_words(3, 64, 64, 1, 4, 67, 0),
                placed_desc(67, 4, 4, at),
            );
            let slots = heap.dynamic(5).unwrap();
            for level in 0..4u32 {
                let uav = View::Unordered(
                    source as usize,
                    0,
                    Some([42, 4, level, 0, 0, 0, 0, 0, 0, 0]),
                );
                heap.make_at(slots + level, &uav);
            }
            heap.make_at(slots + 4, &srv);
            let copies = TEST_ALIAS_COPIES.get();
            let list = host.new_list().unwrap();
            let uav = View::Unordered(source as usize, 0, Some([42, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
            crate::draw::readable(&list, ResourceType::Uav, &uav);
            // SAFETY: an open list and live descriptors and pipelines.
            unsafe {
                list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
                list.list.SetComputeRootSignature(&write_uint.0);
                list.list.SetPipelineState(&write_uint.1);
                for level in 0..4u32 {
                    let packed = pack(10 + level * 20, 3 + level * 7, 100 + level);
                    list.list
                        .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + level));
                    list.list
                        .SetComputeRoot32BitConstants(1, 1, (&raw const packed).cast(), 0);
                    list.list.Dispatch(16 >> level, 16 >> level, 1);
                }
            }
            crate::draw::readable(&list, ResourceType::Srv, &srv);
            // SAFETY: as above.
            unsafe {
                list.list.SetComputeRootSignature(&read_2d.0);
                list.list.SetPipelineState(&read_2d.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 4));
                list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                for level in 0..4u32 {
                    list.list
                        .SetComputeRoot32BitConstants(2, 1, (&raw const level).cast(), 0);
                    list.list.Dispatch(1, 1, 1);
                }
            }
            list.close();
            host.execute(&[&list]);
            assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
            for level in 0..4u32 {
                // SAFETY: the list has run; the buffer is mapped.
                let got = unsafe {
                    out_ptr
                        .add(level as usize * 12)
                        .cast::<[f32; 3]>()
                        .read_volatile()
                };
                let want = [
                    (10 + level * 20) as f32,
                    (3 + level * 7) as f32,
                    (100 + level) as f32,
                ];
                assert_eq!(got, want, "level {level}");
            }
            heap.release(heap.id(), slots, 5);
            crate::object::release(source);
        }

        // 3. A cube of six layers (the sky light cache), and a volume.
        {
            let _cast = CastGuard::set(true);
            let write_layers = compute(
                "RWTexture2DArray<uint> u : register(u0);\n\
                 [numthreads(4, 4, 1)]\n\
                 void main(uint3 id : SV_DispatchThreadID) {\n\
                     uint face = id.z;\n\
                     u[id] = (24u << 27) | (face * 10u + 1u) | ((face * 5u + 2u) << 9) | ((face + 3u) << 18);\n\
                 }",
                &[Slot::UavTable],
                false,
            );
            let read_cube = compute(
                "TextureCube<float3> t : register(t0);\n\
                 SamplerState s : register(s0);\n\
                 RWByteAddressBuffer o : register(u0);\n\
                 [numthreads(1, 1, 1)]\n\
                 void main(uint3 id : SV_DispatchThreadID) {\n\
                     float3 dirs[6] = { float3(1,0,0), float3(-1,0,0), float3(0,1,0), float3(0,-1,0), float3(0,0,1), float3(0,0,-1) };\n\
                     [unroll] for (uint f = 0; f < 6; ++f) { o.Store3(f * 12, asuint(t.SampleLevel(s, dirs[f], 0))); }\n\
                 }",
                &[Slot::SrvTable, Slot::Uav(0)],
                true,
            );
            let at = title_pages(512 << 10);
            let source = texture_at(at, &texture_words(3, 16, 16, 6, 1, 42, 4));
            let cube = D3D12_SRV_DIMENSION_TEXTURECUBE.0 as u32;
            let srv = View::Placed(
                false,
                texture_words(3, 16, 16, 6, 1, 67, 0),
                placed_desc(67, cube, 1, at),
            );
            let uav = View::Unordered(source as usize, 0, Some([42, 5, 0, 0, 6, 0, 0, 0, 0, 0]));
            let slots = heap.dynamic(2).unwrap();
            heap.make_at(slots, &uav);
            heap.make_at(slots + 1, &srv);
            let copies = TEST_ALIAS_COPIES.get();
            let list = host.new_list().unwrap();
            crate::draw::readable(&list, ResourceType::Uav, &uav);
            // SAFETY: an open list and live descriptors and pipelines.
            unsafe {
                list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
                list.list.SetComputeRootSignature(&write_layers.0);
                list.list.SetPipelineState(&write_layers.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots));
                list.list.Dispatch(4, 4, 6);
            }
            crate::draw::readable(&list, ResourceType::Srv, &srv);
            // SAFETY: as above.
            unsafe {
                list.list.SetComputeRootSignature(&read_cube.0);
                list.list.SetPipelineState(&read_cube.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 1));
                list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                list.list.Dispatch(1, 1, 1);
            }
            list.close();
            host.execute(&[&list]);
            assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
            for face in 0..6u32 {
                // SAFETY: the list has run; the buffer is mapped.
                let got = unsafe {
                    out_ptr
                        .add(face as usize * 12)
                        .cast::<[f32; 3]>()
                        .read_volatile()
                };
                assert_eq!(
                    got,
                    [
                        (face * 10 + 1) as f32,
                        (face * 5 + 2) as f32,
                        (face + 3) as f32
                    ],
                    "face {face}"
                );
            }
            heap.release(heap.id(), slots, 2);
            crate::object::release(source);

            let write_volume = compute(
                "RWTexture3D<uint> u : register(u0);\n\
                 [numthreads(4, 4, 4)]\n\
                 void main(uint3 id : SV_DispatchThreadID) {\n\
                     u[id] = (24u << 27) | (id.x + 10u) | ((id.y + 20u) << 9) | ((id.z + 30u) << 18);\n\
                 }",
                &[Slot::UavTable],
                false,
            );
            let read_volume = compute(
                "Texture3D<float3> t : register(t0);\n\
                 RWByteAddressBuffer o : register(u0);\n\
                 [numthreads(1, 1, 1)]\n\
                 void main(uint3 id : SV_DispatchThreadID) { o.Store3(0, asuint(t.Load(int4(3, 5, 7, 0)))); }",
                &[Slot::SrvTable, Slot::Uav(0)],
                false,
            );
            let at = title_pages(512 << 10);
            let source = texture_at(at, &texture_words(4, 8, 8, 8, 1, 42, 4));
            let srv = View::Placed(
                false,
                texture_words(4, 8, 8, 8, 1, 67, 0),
                placed_desc(67, 8, 1, at),
            );
            let uav = View::Unordered(source as usize, 0, Some([42, 8, 0, 0, 8, 0, 0, 0, 0, 0]));
            let slots = heap.dynamic(2).unwrap();
            heap.make_at(slots, &uav);
            heap.make_at(slots + 1, &srv);
            let copies = TEST_ALIAS_COPIES.get();
            let list = host.new_list().unwrap();
            crate::draw::readable(&list, ResourceType::Uav, &uav);
            // SAFETY: an open list and live descriptors and pipelines.
            unsafe {
                list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
                list.list.SetComputeRootSignature(&write_volume.0);
                list.list.SetPipelineState(&write_volume.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots));
                list.list.Dispatch(2, 2, 2);
            }
            crate::draw::readable(&list, ResourceType::Srv, &srv);
            // SAFETY: as above.
            unsafe {
                list.list.SetComputeRootSignature(&read_volume.0);
                list.list.SetPipelineState(&read_volume.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 1));
                list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                list.list.Dispatch(1, 1, 1);
            }
            list.close();
            host.execute(&[&list]);
            assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
            // SAFETY: the list has run; the buffer is mapped.
            let got = unsafe { out_ptr.cast::<[f32; 3]>().read_volatile() };
            assert_eq!(got, [13.0, 25.0, 37.0]);
            heap.release(heap.id(), slots, 2);
            crate::object::release(source);
        }
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
    }

    /// Another source texture made at the same address, with the title's
    /// slot of the view not written again: the slot (`HostHeap::mirror`)
    /// and the list's made view (`HostHeap::make_listed`) read the new one.
    #[test]
    fn a_view_read_in_place_follows_a_new_source_at_its_address() {
        let Some(host) = host() else {
            return;
        };
        let _cast = CastGuard::set(true);
        let heap = HostHeap::new(false, 8).unwrap();
        let (out, out_ptr) = host.shared_buffer(256).unwrap();
        // SAFETY: a live buffer.
        let out_gpu = unsafe { out.GetGPUVirtualAddress() };
        let write = compute(WRITE_2D, &[Slot::UavTable, Slot::Constants(0, 1)], false);
        let read = compute(
            "Texture2D<float3> t : register(t0);\n\
             RWByteAddressBuffer o : register(u0);\n\
             [numthreads(1, 1, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) { o.Store3(0, asuint(t.Load(int3(0, 0, 0)))); }",
            &[Slot::SrvTable, Slot::Uav(0)],
            false,
        );
        let at = title_pages(256 << 10);
        let mut source = texture_at(at, &texture_words(3, 8, 8, 1, 1, 42, 4));
        let placed_words = texture_words(3, 8, 8, 1, 1, 67, 0);
        let desc = placed_desc(67, 4, 1, at);
        let srv = View::Placed(false, placed_words, desc);
        // The title's slot of the view, in its memory.
        let mut slot_words = [0u32; 8];
        crate::descriptor::create_placed_srv(
            std::ptr::null(),
            &placed_words,
            &desc,
            slot_words.as_mut_ptr() as u64,
        );
        let handle = slot_words.as_ptr() as u64;
        let record = [slot_words[0], slot_words[1], slot_words[2]];
        let slots = heap.dynamic(2).unwrap();
        let phase = |source: This, r: u32| {
            let uav = View::Unordered(source as usize, 0, Some([42, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
            heap.make_at(slots, &uav);
            assert!(heap.mirror(0, handle, true).is_some());
            assert!(heap.make_listed(0x7777, record, slots + 1).is_some());
            for (i, srv_slot) in [0u32, slots + 1].into_iter().enumerate() {
                let copies = TEST_ALIAS_COPIES.get();
                let red = r + i as u32;
                let packed = pack(red, 12, 34);
                let list = host.new_list().unwrap();
                crate::draw::readable(&list, ResourceType::Uav, &uav);
                // SAFETY: an open list and live descriptors and pipelines.
                unsafe {
                    list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
                    list.list.SetComputeRootSignature(&write.0);
                    list.list.SetPipelineState(&write.1);
                    list.list
                        .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots));
                    list.list
                        .SetComputeRoot32BitConstants(1, 1, (&raw const packed).cast(), 0);
                    list.list.Dispatch(2, 2, 1);
                }
                crate::draw::readable(&list, ResourceType::Srv, &srv);
                // SAFETY: as above.
                unsafe {
                    list.list.SetComputeRootSignature(&read.0);
                    list.list.SetPipelineState(&read.1);
                    list.list
                        .SetComputeRootDescriptorTable(0, gpu_slot(&heap, srv_slot));
                    list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                    list.list.Dispatch(1, 1, 1);
                }
                list.close();
                host.execute(&[&list]);
                assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
                // SAFETY: the list has run; the buffer is mapped.
                let got = unsafe { out_ptr.cast::<[f32; 3]>().read_volatile() };
                assert_eq!(got, [red as f32, 12.0, 34.0], "slot {srv_slot}");
            }
        };
        phase(source, 40);
        phase(source, 80);
        // Another texture at the very address; the title's slot as it was.
        crate::object::release(source);
        source = texture_at(at, &texture_words(3, 8, 8, 1, 1, 42, 4));
        phase(source, 110);
        heap.release(heap.id(), slots, 2);
        crate::object::release(source);
    }

    /// A dispatch that writes the source (level 1) and reads the view of it
    /// (level 0) goes by the copy (`crate::draw::draw_writes_texture`), so
    /// the source stays in unordered access and the view's own texture is
    /// read; the next read alone reads the source in place again, level 1
    /// included.
    #[test]
    fn a_dispatch_that_writes_the_source_reads_the_copy() {
        let Some(host) = host() else {
            return;
        };
        let _cast = CastGuard::set(true);
        let heap = HostHeap::new(false, 16).unwrap();
        let (out, out_ptr) = host.shared_buffer(256).unwrap();
        // SAFETY: a live buffer.
        let out_gpu = unsafe { out.GetGPUVirtualAddress() };
        let seed = compute(WRITE_2D, &[Slot::UavTable, Slot::Constants(0, 1)], false);
        let downsample = compute(
            "Texture2D<float3> src : register(t0);\n\
             RWTexture2D<uint> dst : register(u0);\n\
             [numthreads(2, 2, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) {\n\
                 float3 c = src.Load(int3(id.xy * 2, 0)) * 2.0;\n\
                 dst[id.xy] = (24u << 27) | (uint)round(c.r) | ((uint)round(c.g) << 9) | ((uint)round(c.b) << 18);\n\
             }",
            &[Slot::SrvUavTable],
            false,
        );
        let read_level1 = compute(
            "Texture2D<float3> t : register(t0);\n\
             RWByteAddressBuffer o : register(u0);\n\
             [numthreads(1, 1, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) { o.Store3(0, asuint(t.Load(int3(0, 0, 1)))); }",
            &[Slot::SrvTable, Slot::Uav(0)],
            false,
        );
        let at = title_pages(256 << 10);
        let source = texture_at(at, &texture_words(3, 16, 16, 1, 2, 42, 4));
        let placed_words = texture_words(3, 16, 16, 1, 2, 67, 0);
        let uav0 = View::Unordered(source as usize, 0, Some([42, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
        let uav1 = View::Unordered(source as usize, 0, Some([42, 4, 1, 0, 0, 0, 0, 0, 0, 0]));
        let srv0 = View::Placed(false, placed_words, placed_desc(67, 4, 1, at));
        let srv_all = View::Placed(false, placed_words, placed_desc(67, 4, 2, at));
        let placed = match crate::descriptor::host::placed_texture(&srv0) {
            Some(View::Shader(r, _)) => r as This,
            _ => panic!("no placed texture"),
        };
        let slots = heap.dynamic(4).unwrap();
        heap.make_at(slots, &uav0);
        let list = host.new_list().unwrap();
        let packed = pack(15, 25, 35);
        crate::draw::readable(&list, ResourceType::Uav, &uav0);
        // SAFETY: an open list and live descriptors and pipelines.
        unsafe {
            list.list.SetDescriptorHeaps(&[Some(heap.heap.clone())]);
            list.list.SetComputeRootSignature(&seed.0);
            list.list.SetPipelineState(&seed.1);
            list.list
                .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots));
            list.list
                .SetComputeRoot32BitConstants(1, 1, (&raw const packed).cast(), 0);
            list.list.Dispatch(4, 4, 1);
        }
        // Read (level 0) and written (level 1) by one dispatch.
        let copies = TEST_ALIAS_COPIES.get();
        crate::draw::with_test_written_cast_source(source, || {
            assert!(crate::resource::cast_alias_of(placed).is_none());
            heap.make_at(slots + 1, &srv0);
            heap.make_at(slots + 2, &uav1);
            crate::draw::readable(&list, ResourceType::Uav, &uav1);
            crate::draw::readable(&list, ResourceType::Srv, &srv0);
        });
        assert_eq!(TEST_ALIAS_COPIES.get() - copies, 1);
        // SAFETY: as above.
        unsafe {
            list.list.SetComputeRootSignature(&downsample.0);
            list.list.SetPipelineState(&downsample.1);
            list.list
                .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 1));
            list.list.Dispatch(4, 4, 1);
        }
        // Read alone: in place again, level 1 twice level 0.
        assert!(crate::resource::cast_alias_of(placed).is_some());
        heap.make_at(slots + 3, &srv_all);
        let copies = TEST_ALIAS_COPIES.get();
        crate::draw::readable(&list, ResourceType::Srv, &srv_all);
        assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
        // SAFETY: as above.
        unsafe {
            list.list.SetComputeRootSignature(&read_level1.0);
            list.list.SetPipelineState(&read_level1.1);
            list.list
                .SetComputeRootDescriptorTable(0, gpu_slot(&heap, slots + 3));
            list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
            list.list.Dispatch(1, 1, 1);
        }
        list.close();
        host.execute(&[&list]);
        // SAFETY: the list has run; the buffer is mapped.
        let got = unsafe { out_ptr.cast::<[f32; 3]>().read_volatile() };
        assert_eq!(got, [30.0, 50.0, 70.0]);
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
        heap.release(heap.id(), slots, 4);
        crate::object::release(source);
    }

    /// A list's table made fresh (it holds a constant buffer) is made again
    /// when the source its aliased view reads in place is another texture at
    /// the same address, the title's slots unchanged: its key holds the
    /// source's serial (`crate::draw::State::tables`).
    #[test]
    fn a_fresh_table_is_made_again_for_a_new_source_at_its_view_address() {
        let Some(host) = host() else {
            return;
        };
        let _cast = CastGuard::set(true);
        let heap_iid = guid(
            0x8efb471d,
            0x616c,
            0x4f49,
            [0x90, 0xf7, 0x12, 0x7b, 0xb7, 0x63, 0xfa, 0x51],
        );
        // A shader-visible view heap of 16 slots, its memory its own.
        let heap_desc: [u32; 8] = [0, 16, 1, 0, 0, 0, 0, 0];
        let mut title_heap: This = std::ptr::null();
        let made = crate::descriptor::create_heap(
            std::ptr::null(),
            heap_desc.as_ptr().cast(),
            &heap_iid,
            &mut title_heap,
        );
        assert_eq!(made, 0);
        let heap = crate::descriptor::heap(title_heap);
        let host_heap = heap.host().unwrap();
        let table = heap.start;
        let constants = title_pages(65536);
        crate::descriptor::create_cbv(
            std::ptr::null(),
            &[constants as u32, (constants >> 32) as u32, 256, 0],
            table,
        );
        let at = title_pages(256 << 10);
        let first = texture_at(at, &texture_words(3, 8, 8, 1, 1, 42, 4));
        let placed_words = texture_words(3, 8, 8, 1, 1, 67, 0);
        crate::descriptor::create_placed_srv(
            std::ptr::null(),
            &placed_words,
            &placed_desc(67, 4, 1, at),
            table + 32,
        );
        let entry = |kind, offset, dwords| UsedResource {
            kind,
            root: RootType::Table,
            table_offset_dwords: offset,
            lower_bound: 0,
            stride: 0,
            dwords,
            user_data: 0,
            slot: 0,
        };
        let plan = crate::draw::TablePlan::new(
            &[
                entry(ResourceType::Cbv, 0, 4),
                entry(ResourceType::Srv, 8, 8),
            ],
            &[],
        );
        let mut state = crate::draw::test_state_for_table(title_heap, table);
        let (out, out_ptr) = host.shared_buffer(256).unwrap();
        // SAFETY: a live buffer.
        let out_gpu = unsafe { out.GetGPUVirtualAddress() };
        let write = compute(WRITE_2D, &[Slot::UavTable, Slot::Constants(0, 1)], false);
        let read = compute(
            "Texture2D<float3> t : register(t0);\n\
             RWByteAddressBuffer o : register(u0);\n\
             cbuffer C : register(b0) { uint at; };\n\
             [numthreads(1, 1, 1)]\n\
             void main(uint3 id : SV_DispatchThreadID) { o.Store3(at, asuint(t.Load(int3(0, 0, 0)))); }",
            &[Slot::SrvTable, Slot::Uav(0), Slot::Constants(0, 1)],
            false,
        );
        let uav_slots = host_heap.dynamic(2).unwrap();
        let list = host.new_list().unwrap();
        // SAFETY: an open list and a live heap.
        unsafe {
            list.list
                .SetDescriptorHeaps(&[Some(host_heap.heap.clone())])
        };
        let record_write = |source: This, slot: u32, rgb: [u32; 3]| {
            let uav = View::Unordered(source as usize, 0, Some([42, 4, 0, 0, 0, 0, 0, 0, 0, 0]));
            host_heap.make_at(slot, &uav);
            let packed = pack(rgb[0], rgb[1], rgb[2]);
            crate::draw::readable(&list, ResourceType::Uav, &uav);
            // SAFETY: an open list and live descriptors and pipelines.
            unsafe {
                list.list.SetComputeRootSignature(&write.0);
                list.list.SetPipelineState(&write.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(host_heap, slot));
                list.list
                    .SetComputeRoot32BitConstants(1, 1, (&raw const packed).cast(), 0);
                list.list.Dispatch(2, 2, 1);
            }
        };
        let record_read = |srv_slot: u32, at: u32| {
            // SAFETY: as above.
            unsafe {
                list.list.SetComputeRootSignature(&read.0);
                list.list.SetPipelineState(&read.1);
                list.list
                    .SetComputeRootDescriptorTable(0, gpu_slot(host_heap, srv_slot));
                list.list.SetComputeRootUnorderedAccessView(1, out_gpu);
                list.list
                    .SetComputeRoot32BitConstants(2, 1, (&raw const at).cast(), 0);
                list.list.Dispatch(1, 1, 1);
            }
        };
        // Made, then found again unchanged.
        record_write(first, uav_slots, [45, 11, 22]);
        let copies = TEST_ALIAS_COPIES.get();
        let made_a = state.tables(&list, &plan, true)[0].1;
        assert_eq!(
            state.tables(&list, &plan, true)[0].1,
            made_a,
            "the same table, found again"
        );
        assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
        record_read(made_a / 32 + 1, 0);
        // Another texture at the view's address, the table's slots unchanged.
        crate::object::release(first);
        let second = texture_at(at, &texture_words(3, 8, 8, 1, 1, 42, 4));
        record_write(second, uav_slots + 1, [75, 22, 88]);
        let copies = TEST_ALIAS_COPIES.get();
        let made_b = state.tables(&list, &plan, true)[0].1;
        assert_ne!(made_b, made_a, "not the table made for the first source");
        assert_eq!(TEST_ALIAS_COPIES.get() - copies, 0);
        record_read(made_b / 32 + 1, 16);
        list.close();
        host.execute(&[&list]);
        // SAFETY: a plain query.
        assert!(unsafe { host.device.GetDeviceRemovedReason() }.is_ok());
        for (i, want) in [[45.0f32, 11.0, 22.0], [75.0, 22.0, 88.0]]
            .iter()
            .enumerate()
        {
            // SAFETY: the list has run; the buffer is mapped.
            let got = unsafe { out_ptr.add(i * 16).cast::<[f32; 3]>().read_volatile() };
            assert_eq!(&got, want, "read {i}");
        }
        host_heap.release(host_heap.id(), uav_slots, 2);
        drop(state);
        crate::object::release(second);
        crate::object::release(title_heap);
    }

    /// Only single-sample R32_UINT and R32_SINT textures shaders may read,
    /// not depth, in a layout the host chooses, are made castable.
    #[test]
    fn only_readable_r32_textures_are_made_castable() {
        use windows::Win32::Graphics::Dxgi::Common::*;
        let desc = |format, flags| D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 64,
            Height: 64,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Flags: flags,
            ..Default::default()
        };
        let unordered = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        assert!(super::want_r9g9b9e5_cast(&desc(
            DXGI_FORMAT_R32_UINT,
            unordered
        )));
        assert!(super::want_r9g9b9e5_cast(&desc(
            DXGI_FORMAT_R32_SINT,
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
        )));
        assert!(!super::want_r9g9b9e5_cast(&desc(
            DXGI_FORMAT_R32_FLOAT,
            unordered
        )));
        let denied = unordered | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE;
        assert!(!super::want_r9g9b9e5_cast(&desc(
            DXGI_FORMAT_R32_UINT,
            denied
        )));
        let mut sampled = desc(DXGI_FORMAT_R32_UINT, unordered);
        sampled.SampleDesc.Count = 4;
        assert!(!super::want_r9g9b9e5_cast(&sampled));
        let mut tiled = desc(DXGI_FORMAT_R32_UINT, unordered);
        tiled.Layout = D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE;
        assert!(!super::want_r9g9b9e5_cast(&tiled));
        let mut buffer = desc(DXGI_FORMAT_R32_UINT, unordered);
        buffer.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        assert!(!super::want_r9g9b9e5_cast(&buffer));
    }
}

/// Tests of the per-frame review 2026-12-01's changes: each against the
/// code it replaced, kept here as it was.
#[cfg(test)]
mod per_frame_review {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    /// A seeded xorshift, for the random cases.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// A list's keys as `HostList::first_use` and `HostList::used` keep
    /// them (`Deferred::textures`: an insertion, a lookup), with every
    /// question asked of them.
    #[derive(Default)]
    struct List {
        textures: RefCell<HashSet<usize>>,
        asked: RefCell<Vec<(&'static str, usize)>>,
    }

    impl List {
        fn first_use(&self, key: usize) -> bool {
            self.asked.borrow_mut().push(("first_use", key));
            self.textures.borrow_mut().insert(key)
        }
        fn used(&self, key: usize) -> bool {
            self.asked.borrow_mut().push(("used", key));
            self.textures.borrow().contains(&key)
        }
    }

    /// `upload_from`'s first checks before the review, as they were, with
    /// `list` and `written` in place of the host list and `HOST_WRITTEN`:
    /// whether `upload_from` went on.
    fn old_upload_from(
        list: &List,
        written: &Mutex<Option<std::collections::HashSet<usize>>>,
        resource: This,
        first: u32,
    ) -> bool {
        let host_written = written
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|set| set.contains(&(resource as usize)));
        // shortcut: a texture the host copied into keeps the host's contents
        // even if the title later writes its memory too.
        if host_written {
            return false;
        }
        // Once a list for each first level; not again for one that the list's
        // upload of larger ones held too.
        if !list.first_use(upload_key(resource, first)) {
            return false;
        }
        true
    }

    /// The same checks now, as `upload_from` asks them.
    fn new_upload_from(
        list: &List,
        written: &Mutex<Option<std::collections::HashSet<usize>>>,
        resource: This,
        first: u32,
    ) -> bool {
        let host_written = || {
            written
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|set| set.contains(&(resource as usize)))
        };
        upload_due(
            upload_key(resource, first),
            |key| list.used(key),
            host_written,
            |key| list.first_use(key),
        )
    }

    /// What a check changes: the list's keys (the host-written set is only
    /// read). The answer and those keys are the same as before the review
    /// for each state: the key asked about before or not, the texture
    /// written by the host or not, the set made or not.
    #[test]
    fn upload_checks_do_as_before_in_every_state() {
        let resource = 0x7_1230_0040 as This;
        for first in [0, 1, 3, 15] {
            for used in [false, true] {
                for written in [None, Some(false), Some(true)] {
                    let set = |w: Option<bool>| {
                        Mutex::new(w.map(|w| HashSet::from_iter(w.then_some(resource as usize))))
                    };
                    let (old, new) = (List::default(), List::default());
                    if used {
                        old.first_use(upload_key(resource, first));
                        new.first_use(upload_key(resource, first));
                    }
                    let (old_set, new_set) = (set(written), set(written));
                    let went = old_upload_from(&old, &old_set, resource, first);
                    assert_eq!(new_upload_from(&new, &new_set, resource, first), went);
                    assert_eq!(*new.textures.borrow(), *old.textures.borrow());
                    assert_eq!(went, !used && written != Some(true));
                    // A key asked about before: nothing but the one lookup.
                    if used {
                        assert_eq!(
                            new.asked.borrow().last(),
                            Some(&("used", upload_key(resource, first)))
                        );
                    }
                }
            }
        }
    }

    /// Over random runs of uploads of a few textures and levels, some of
    /// them written by the host along the way, every answer and the list's
    /// keys after every step are as before.
    #[test]
    fn upload_checks_do_as_before_over_random_runs() {
        for seed in 1..=16u64 {
            let mut rng = Rng(0xD1B5_4A32_D192_ED03 ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let resources: Vec<usize> = (0..5).map(|i| 0x2_4000_0000 + i * 0x140).collect();
            let (old, new) = (List::default(), List::default());
            let old_set = Mutex::new(None);
            let new_set = Mutex::new(None);
            for step in 0..3000 {
                let resource = resources[rng.below(5) as usize] as This;
                if rng.below(40) == 0 {
                    // The host writes it (`host_written`).
                    for s in [&old_set, &new_set] {
                        s.lock()
                            .unwrap()
                            .get_or_insert_with(HashSet::new)
                            .insert(resource as usize);
                    }
                    continue;
                }
                let first = rng.below(4) as u32;
                let went = old_upload_from(&old, &old_set, resource, first);
                assert_eq!(
                    new_upload_from(&new, &new_set, resource, first),
                    went,
                    "seed {seed} step {step}"
                );
                assert_eq!(
                    *new.textures.borrow(),
                    *old.textures.borrow(),
                    "seed {seed} step {step}"
                );
            }
        }
    }

    /// The host-written set with the hash for addresses answers every
    /// insertion, question and removal as the set with std's hash did.
    #[test]
    fn the_host_written_set_answers_as_before() {
        for seed in 1..=8u64 {
            let mut rng = Rng(0xA076_1D64_78BD_642F ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut old = std::collections::HashSet::<usize>::new();
            let mut new = HostWritten::default();
            for step in 0..5000 {
                // Resource addresses: a few hundred, 0x140 bytes apart.
                let r = 0x1_8000_0000 + rng.below(300) as usize * 0x140;
                let (a, b) = match rng.below(3) {
                    0 => (old.insert(r), new.insert(r)),
                    1 => (old.remove(&r), new.remove(&r)),
                    _ => (old.contains(&r), new.contains(&r)),
                };
                assert_eq!(a, b, "seed {seed} step {step}");
                assert_eq!(old.len(), new.len());
            }
            let mut left: Vec<usize> = new.iter().copied().collect();
            left.sort_unstable();
            let mut was: Vec<usize> = old.into_iter().collect();
            was.sort_unstable();
            assert_eq!(left, was);
        }
    }

    /// A value that notes when it is dropped, and whether the table's lock
    /// `forget`'s part for the memory the host copied into, before the
    /// review, as it was: a scan of the whole table.
    fn old_forget_written_at(map: &mut WrittenAt, resource: usize) {
        map.retain(|_, d| d.5 != resource);
    }

    /// A release takes out of the host-written memory what the scan took
    /// out, over random runs of resources made (textures at a few shared
    /// memories, and buffers), written by the host ([`host_written`]'s
    /// entry: once while the resource is in the set, at its memory) and
    /// released, their addresses taken again by later resources.
    #[test]
    fn a_release_forgets_the_written_memory_as_the_scan_did() {
        for seed in 1..=16u64 {
            let mut rng = Rng(0x2D35_8DCC_AA6C_78A5 ^ seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let resources: Vec<usize> = (0..12).map(|i| 0x5_0000_0000 + i * 0x140).collect();
            let memories: Vec<u64> = (0..6).map(|i| 0x7_0000_0000 + i * 0x1_0000).collect();
            // The live resources and their memory (`None`: a buffer).
            let mut live = HashMap::<usize, Option<u64>>::new();
            let mut written = HashSet::<usize>::new();
            let (mut old, mut new) = (WrittenAt::new(), WrittenAt::new());
            let mut released = 0;
            for step in 0..5000 {
                let r = resources[rng.below(12) as usize];
                match live.get(&r).copied() {
                    None => {
                        let memory = (rng.below(5) != 0).then(|| memories[rng.below(6) as usize]);
                        live.insert(r, memory);
                    }
                    Some(memory) if rng.below(3) == 0 => {
                        written.remove(&r);
                        old_forget_written_at(&mut old, r);
                        forget_written_at(&mut new, r, memory);
                        live.remove(&r);
                        released += 1;
                    }
                    Some(memory) => {
                        if written.insert(r)
                            && let Some(at) = memory
                        {
                            let entry = (rng.below(1 << 24), 64, 64, 0x1_0001, 28, r);
                            old.insert(at, entry);
                            new.insert(at, entry);
                        }
                    }
                }
                assert_eq!(new, old, "seed {seed} step {step}");
            }
            assert!(released > 500);
        }
    }
}

/// Tests of `VICTORY_PLANE_LOCKLESS` (fork review 2026-12-02): the plane's
/// upload read without the runtime's mapping lock first, against the code
/// it replaced, kept here as it was.
#[cfg(test)]
mod plane_lockless_tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
        VirtualFree,
    };

    /// [`fill_plane`] before `VICTORY_PLANE_LOCKLESS`, as it was.
    fn old_fill_plane(
        layout: &victory_formats::texture::Layout,
        at: usize,
        len: usize,
        dst: usize,
        bytes: usize,
        pitch: usize,
    ) {
        let _pin = crate::watch::title_memory_reading();
        // SAFETY: the list owns this full upload allocation until its GPU work completes.
        let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut u8, bytes) };
        let mip = &layout.mips[0];
        if mip.offset == 0
            && mip.pitch as usize * layout.desc.element_bytes as usize == pitch
            && bytes <= len
            && crate::host::read_into(at as *const _, out)
        {
            return;
        }
        with_read(len, |read| {
            crate::host::copy_mapped(read.as_mut_ptr(), at as *const u8, len, false);
            if let Err(error) = layout.detile(read, 0, 0, out, pitch, bytes) {
                out.fill(0);
                once!("could not copy the linear plane into the list's upload buffer: {error:?}");
            }
        });
    }

    /// foxhound's read without the lock (5126fa3a, `fill_plane`): kept
    /// whenever every page was there. The negative control.
    fn foxhound_unlocked(
        layout: &victory_formats::texture::Layout,
        at: usize,
        len: usize,
        out: &mut [u8],
        pitch: usize,
        read: impl Fn(*const u8, &mut [u8]) -> bool,
    ) -> bool {
        let bytes = out.len();
        if plane_straight(layout, len, bytes, pitch) {
            read(at as *const u8, out)
        } else {
            with_read(len, |buffer| {
                read(at as *const u8, buffer)
                    && layout.detile(buffer, 0, 0, out, pitch, bytes).is_ok()
            })
        }
    }

    /// A seeded xorshift.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    const PAGE: usize = 4096;

    /// Title memory for a test: `pages` pages reserved, those `there` says
    /// committed and filled from `rng`; given back when dropped.
    struct Memory {
        at: *mut u8,
        pages: usize,
        there: Vec<bool>,
    }

    impl Memory {
        fn new(pages: usize, there: impl Fn(usize) -> bool, rng: &mut Rng) -> Memory {
            // SAFETY: a reservation of ours; only committed pages are written.
            unsafe {
                let at = VirtualAlloc(std::ptr::null(), pages * PAGE, MEM_RESERVE, PAGE_NOACCESS)
                    .cast::<u8>();
                assert!(!at.is_null());
                let there: Vec<bool> = (0..pages).map(there).collect();
                for (page, _) in there.iter().enumerate().filter(|p| *p.1) {
                    let to = at.add(page * PAGE);
                    assert!(!VirtualAlloc(to.cast(), PAGE, MEM_COMMIT, PAGE_READWRITE).is_null());
                    for i in 0..PAGE {
                        to.add(i).write(rng.next() as u8);
                    }
                }
                Memory { at, pages, there }
            }
        }

        /// Writes new bytes into the committed pages from `from` on.
        fn change(&self, from: usize, rng: &mut Rng) {
            for page in (from / PAGE)..self.pages {
                if self.there[page] {
                    // SAFETY: a committed page of ours.
                    unsafe {
                        let to = self.at.add(page * PAGE);
                        for i in 0..PAGE {
                            to.add(i).write(rng.next() as u8);
                        }
                    }
                }
            }
        }
    }

    impl Drop for Memory {
        fn drop(&mut self) {
            // SAFETY: our reservation, released whole.
            unsafe { assert_ne!(VirtualFree(self.at.cast(), 0, MEM_RELEASE), 0) };
        }
    }

    /// A plane as `upload_from` hands it to [`fill_plane`]: its layout, the
    /// title memory's bytes, the upload buffer's bytes and row pitch.
    struct Plane {
        layout: victory_formats::texture::Layout,
        len: usize,
        bytes: usize,
        pitch: usize,
    }

    impl Plane {
        /// [`old_fill_plane`] of the plane at `at` into `out`.
        fn old(&self, at: usize, out: &mut [u8]) {
            let dst = out.as_mut_ptr() as usize;
            old_fill_plane(&self.layout, at, self.len, dst, self.bytes, self.pitch);
        }

        /// [`fill_plane`] of the plane at `at` into `out`.
        fn now(&self, at: usize, out: &mut [u8]) {
            let dst = out.as_mut_ptr() as usize;
            fill_plane(&self.layout, at, self.len, dst, self.bytes, self.pitch);
        }
    }

    /// A single-level linear R8 plane of seeded size, read straight or
    /// detiled (a wider row in the upload buffer), with title memory that
    /// may hold less than the rows (detiled, then refused: zeros), and an
    /// upload buffer that may be too small to detile into (zeros).
    fn plane(rng: &mut Rng) -> Plane {
        use victory_formats::texture::{Desc, Dimension, Layout, Swizzle};
        let desc = Desc {
            dimension: Dimension::Tex2d,
            width: 1 + rng.below(1300) as u32,
            height: 1 + rng.below(40) as u32,
            depth: 1,
            mips: 1,
            element_bytes: 1,
            block: 1,
            samples: 1,
            swizzle: Swizzle::LINEAR,
        };
        let layout = Layout::new(&desc).expect("a linear R8 plane");
        let mip = &layout.mips[0];
        let pitch = match rng.below(6) {
            0 => mip.pitch as usize + 256,
            1 if mip.pitch > 256 => mip.pitch as usize - 256,
            _ => mip.pitch as usize,
        };
        let rows = mip.height as usize;
        let bytes = pitch * rows - usize::from(rng.below(8) == 0);
        let len = match rng.below(8) {
            0 => layout.size as usize - 1,
            1 | 2 => layout.size as usize + 1 + rng.below(3 * PAGE as u64) as usize,
            _ => layout.size as usize,
        };
        Plane {
            layout,
            len,
            bytes,
            pitch,
        }
    }

    /// Title memory holding a plane `len` bytes long at a seeded offset
    /// into its first page: all there, a page not there, or nothing there.
    fn memory_for(len: usize, rng: &mut Rng) -> (Memory, usize) {
        let offset = rng.below(PAGE as u64) as usize;
        let pages = (offset + len).div_ceil(PAGE) + 1;
        let away = rng.below(pages as u64) as usize;
        let memory = match rng.below(4) {
            0 => Memory::new(pages, |p| p != away, rng),
            1 => Memory::new(pages, |_| false, rng),
            _ => Memory::new(pages, |_| true, rng),
        };
        (memory, offset)
    }

    /// The upload buffer after `fill`, which was given one holding `fill`'s
    /// seeded leftovers.
    fn filled(bytes: usize, seed: u64, fill: impl FnOnce(&mut [u8])) -> Vec<u8> {
        let mut rng = Rng(seed | 1);
        let mut out: Vec<u8> = (0..bytes).map(|_| rng.next() as u8).collect();
        fill(&mut out);
        out
    }

    /// One after the other, with no change of mapping under way, the
    /// upload buffer holds what it held before, byte for byte, with the
    /// switch on and off: planes read straight and detiled, all their
    /// pages there, one page away, none there, the plane refused (zeros).
    /// Where every page is there the read without the lock is the one
    /// kept.
    #[test]
    fn a_plane_is_read_as_before_with_and_without_the_lock() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let (mut kept, mut cases) = (0, 0);
        for case in 0..400 {
            let p = plane(&mut rng);
            let (memory, offset) = memory_for(p.len, &mut rng);
            let at = memory.at as usize + offset;
            let seed = rng.next();
            let old = filled(p.bytes, seed, |out| p.old(at, out));
            for on in [None, Some(false), Some(true)] {
                TEST_PLANE_LOCKLESS.set(on);
                let new = filled(p.bytes, seed, |out| p.now(at, out));
                assert!(new == old, "case {case}, switch {on:?}");
            }
            TEST_PLANE_LOCKLESS.set(None);
            // The read without the lock alone, no change under way: kept
            // where every page it reads is there and the plane detiles.
            let mut whole = false;
            let alone = filled(p.bytes, seed, |out| {
                whole = plane_unlocked(
                    &p.layout,
                    at,
                    p.len,
                    out,
                    p.pitch,
                    || 6,
                    crate::host::read_into,
                );
            });
            let straight = plane_straight(&p.layout, p.len, p.bytes, p.pitch);
            let end = offset + if straight { p.bytes } else { p.len };
            let there = (offset / PAGE..end.div_ceil(PAGE)).all(|page| memory.there[page]);
            let detiles = straight || {
                let (tiled, mut linear) = (vec![0u8; p.len], vec![0u8; p.bytes]);
                p.layout
                    .detile(&tiled, 0, 0, &mut linear, p.pitch, p.bytes)
                    .is_ok()
            };
            assert_eq!(whole, there && detiles, "case {case}");
            if whole {
                assert!(
                    alone == old,
                    "case {case}: kept, so as the read with the lock"
                );
                kept += 1;
            }
            cases += 1;
        }
        assert!(
            kept > 100 && kept < cases,
            "{kept} of {cases} kept: both ways tried"
        );
    }

    /// A read that a change of mapping was under way at, or that one began
    /// in, is not kept: the plane is read again with the lock and holds
    /// what that read finds, as it would have. Here the change comes in
    /// the middle of the read (new bytes from the plane's middle on). The
    /// negative control, foxhound's read that keeps every read that found
    /// all its pages, keeps one made of two halves, which neither a read
    /// before the change nor one after it holds.
    #[test]
    fn a_read_a_change_overlapped_is_not_kept() {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let mut torn = 0;
        for case in 0..200 {
            let p = plane(&mut rng);
            let offset = rng.below(PAGE as u64) as usize;
            let pages = (offset + p.len).div_ceil(PAGE) + 1;
            let memory = Memory::new(pages, |_| true, &mut rng);
            let at = memory.at as usize + offset;
            let seed = rng.next();
            let before = filled(p.bytes, seed, |out| p.old(at, out));
            // The change: under way from the first read on (odd), or begun
            // and done in the middle of it.
            for odd in [true, false] {
                let epoch = std::cell::Cell::new(if odd { 7 } else { 8 });
                let calls = std::cell::Cell::new(0);
                let changed = std::cell::RefCell::new(Rng(seed ^ 0x5555));
                let read = |from: *const u8, to: &mut [u8]| {
                    calls.set(calls.get() + 1);
                    let half = to.len() / 2;
                    let first = crate::host::read_into(from, &mut to[..half]);
                    if epoch.get() % 2 == 0 {
                        epoch.set(epoch.get() + 1);
                        memory.change(offset + half, &mut changed.borrow_mut());
                        epoch.set(epoch.get() + 1);
                    }
                    // SAFETY: `half` is inside the read.
                    let rest = crate::host::read_into(unsafe { from.add(half) }, &mut to[half..]);
                    first && rest
                };
                let new = filled(p.bytes, seed, |out| {
                    let kept =
                        plane_unlocked(&p.layout, at, p.len, out, p.pitch, || epoch.get(), read);
                    assert!(!kept, "case {case}, odd {odd}");
                    fill_plane_locked(&p.layout, at, p.len, out, p.pitch);
                });
                let after = filled(p.bytes, seed, |out| p.old(at, out));
                assert!(
                    new == after,
                    "case {case}, odd {odd}: as the read with the lock after it"
                );
                if odd {
                    // Not begun: nothing read, nothing changed.
                    assert_eq!(calls.get(), 0, "case {case}");
                    assert!(after == before, "case {case}");
                    continue;
                }
                assert_eq!(calls.get(), 1, "case {case}");
                // The control, on the same memory and the same change.
                epoch.set(8);
                let start = filled(p.bytes, seed, |out| p.old(at, out));
                let control = filled(p.bytes, seed, |out| {
                    if !foxhound_unlocked(&p.layout, at, p.len, out, p.pitch, read) {
                        fill_plane_locked(&p.layout, at, p.len, out, p.pitch);
                    }
                });
                let end = filled(p.bytes, seed, |out| p.old(at, out));
                if control != start && control != end {
                    torn += 1;
                }
            }
        }
        assert!(
            torn > 100,
            "the control kept a torn read in only {torn} of 200 cases"
        );
    }

    /// What the read without the lock is checked against, in the runtime
    /// itself: while a change of what title memory shows is under way
    /// (`crate::watch::title_memory_remapping`), `crate::watch::changes` is
    /// odd and stays so, and the read is not even begun; it is even again
    /// once the change is done.
    #[test]
    fn while_a_change_is_under_way_nothing_is_read_without_the_lock() {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let p = plane(&mut rng);
        let memory = Memory::new(p.len.div_ceil(PAGE) + 1, |_| true, &mut rng);
        let at = memory.at as usize;
        let before = crate::watch::changes();
        {
            let _changing = crate::watch::title_memory_remapping();
            let during = crate::watch::changes();
            assert_eq!(during % 2, 1);
            assert!(during > before);
            let read = std::cell::Cell::new(false);
            let mut out = vec![0x77u8; p.bytes];
            let reader = |from: *const u8, to: &mut [u8]| {
                read.set(true);
                crate::host::read_into(from, to)
            };
            assert!(!plane_unlocked(
                &p.layout,
                at,
                p.len,
                &mut out,
                p.pitch,
                crate::watch::changes,
                reader
            ));
            assert!(!read.get() && out.iter().all(|&b| b == 0x77));
            assert_eq!(crate::watch::changes(), during);
        }
        assert!(crate::watch::changes() >= before + 2);
    }
}
