//! Diagnostics: what the layer's own lists on the card's queue take of the
//! card per frame (`VICTORY_OWN_STAMPS=1`; off by default). A timestamp at
//! the start and one at the end of each such list, resolved into memory the
//! PC reads and summed by kind once the card wrote them; the frame line
//! gives the milliseconds per frame by kind ("the layer's own lists on the
//! card per frame: ...").
//!
//! The kinds: the sends to copies in the card's memory with their hash
//! passes (`Host::card_before`'s first list), the compares behind a
//! submission's lists (its second), the preludes that bring textures to the
//! states a list starts in (`HostList::prelude`), and the present's list.
//! `VICTORY_GPU_TIMING` times the title's commands only; of the card's 43 ms
//! a frame on the RTX 5090 they were 27.9 (session E), and this says how
//! much of the rest is the layer's lists (notes/CARD-TIME-PLAN.md section 3).
//!
//! Ported from mandy 281280d3f (`LEONIDA_OWN_STAMPS`), which stamps its sends,
//! cross copies and compares; ours has no cross copies, and stamps the
//! preludes and the present too. A stamp is read once both of its values are
//! there (they are cleared before the list is recorded), not by its
//! submission's number: a present runs in a submission of its own.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

use super::Host;

/// Whether the lists are stamped (`VICTORY_OWN_STAMPS=1`).
pub(super) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_OWN_STAMPS").is_some_and(|v| v == "1"))
}

/// The lists stamped, by kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sends = 0,
    Compares = 1,
    Preludes = 2,
    Present = 3,
}

const KINDS: usize = 4;

/// Their names on the frame line, in [`Kind`]'s order.
const NAMES: [&str; KINDS] = ["sends", "compares", "preludes", "present"];

/// Pairs of stamps, used in turn (a frame takes some tens: a prelude for
/// most of the title's lists).
const PAIRS: u32 = 8192;

struct Stamps {
    heap: ID3D12QueryHeap,
    back: (ID3D12Resource, usize),
    ticks_per_ms: f64,
    /// Stamped lists not read yet, oldest first.
    pending: Mutex<std::collections::VecDeque<Stamp>>,
}

// SAFETY: free-threaded objects, and a mapping each pair of which is
// written by the card or cleared here before its list is recorded.
unsafe impl Send for Stamps {}
// SAFETY: as above.
unsafe impl Sync for Stamps {}

static STAMPS: OnceLock<Option<Stamps>> = OnceLock::new();
static NEXT: AtomicU32 = AtomicU32::new(0);
/// Since the last line, per kind: lists, and microseconds on the card.
static TAKEN: [[AtomicU64; 2]; KINDS] = [const { [const { AtomicU64::new(0) }; 2] }; KINDS];

fn stamps(host: &Host) -> Option<&'static Stamps> {
    STAMPS
        .get_or_init(|| {
            // SAFETY: plain object creation and queries.
            unsafe {
                let mut heap: Option<ID3D12QueryHeap> = None;
                host.device
                    .CreateQueryHeap(
                        &D3D12_QUERY_HEAP_DESC {
                            Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                            Count: 2 * PAIRS,
                            NodeMask: 0,
                        },
                        &mut heap,
                    )
                    .ok()?;
                let back = host.shared_buffer(u64::from(2 * PAIRS) * 8)?;
                let frequency = host.queue.GetTimestampFrequency().ok().filter(|f| *f > 0)?;
                tracing::info!(
                    "the layer's own lists are stamped on the card (VICTORY_OWN_STAMPS=1)"
                );
                Some(Stamps {
                    heap: heap?,
                    back: (back.0, back.1 as usize),
                    ticks_per_ms: frequency as f64 / 1000.0,
                    pending: Default::default(),
                })
            }
        })
        .as_ref()
}

/// A stamped list: its pair, its kind.
pub(super) type Stamp = (u32, Kind);

/// The first stamp, at the start of `list` (open, on the card's direct
/// queue). `None` when off.
///
/// # Safety
/// An open list of ours.
pub(super) unsafe fn begin(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    kind: Kind,
) -> Option<Stamp> {
    if !on() {
        return None;
    }
    let s = stamps(host)?;
    read(s);
    let pair = NEXT.fetch_add(1, Ordering::Relaxed) % PAIRS;
    // SAFETY: the pair's place in the mapping; its last list ran long ago
    // (or never: see `end`). The caller's list; the index is in the heap.
    unsafe {
        (s.back.1 as *mut [u64; 2])
            .add(pair as usize)
            .write_volatile([0, 0]);
        list.EndQuery(&s.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair);
    }
    Some((pair, kind))
}

/// The second stamp, at the end of `list`, and both into the memory read
/// later.
///
/// # Safety
/// As [`begin`]'s, the same list.
pub(super) unsafe fn end(host: &Host, list: &ID3D12GraphicsCommandList, stamp: Option<Stamp>) {
    let (Some((pair, kind)), Some(s)) = (stamp, stamps(host)) else {
        return;
    };
    // SAFETY: the caller's; the indices and the place in the buffer are in range.
    unsafe {
        list.EndQuery(&s.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * pair + 1);
        list.ResolveQueryData(
            &s.heap,
            D3D12_QUERY_TYPE_TIMESTAMP,
            2 * pair,
            2,
            &s.back.0,
            u64::from(pair) * 16,
        );
    }
    let mut pending = s.pending.lock().unwrap_or_else(|e| e.into_inner());
    pending.push_back((pair, kind));
    // A list recorded and never run would wait for ever: the oldest go
    // unread before their pair is used again.
    while pending.len() > PAIRS as usize / 2 {
        pending.pop_front();
    }
}

/// The time between two stamps of the card's clock, in microseconds;
/// `None` while the card has not written both.
fn took_us(start: u64, end: u64, ticks_per_ms: f64) -> Option<u64> {
    (start != 0 && end >= start).then(|| ((end - start) as f64 / ticks_per_ms * 1000.0) as u64)
}

/// Counts the stamped lists the card has run.
fn read(s: &Stamps) {
    let mut pending = s.pending.lock().unwrap_or_else(|e| e.into_inner());
    pending.retain(|&(pair, kind)| {
        // SAFETY: the mapping holds two tick counts per pair.
        let [a, b] = unsafe {
            (s.back.1 as *const [u64; 2])
                .add(pair as usize)
                .read_volatile()
        };
        let Some(us) = took_us(a, b, s.ticks_per_ms) else {
            return true;
        };
        TAKEN[kind as usize][0].fetch_add(1, Ordering::Relaxed);
        TAKEN[kind as usize][1].fetch_add(us, Ordering::Relaxed);
        false
    });
}

/// The frame line's: per kind, milliseconds and lists per frame.
fn text(per_frame: &[(f64, f64); KINDS]) -> String {
    let times: Vec<String> = NAMES
        .iter()
        .zip(per_frame)
        .map(|(name, (ms, _))| format!("{name} {ms:.2} ms"))
        .collect();
    let lists: Vec<String> = NAMES
        .iter()
        .zip(per_frame)
        .map(|(name, (_, n))| format!("{name} {n:.1}"))
        .collect();
    format!(
        "the layer's own lists on the card per frame: {} (lists per frame: {}; VICTORY_OWN_STAMPS=1)",
        times.join(", "),
        lists.join(", ")
    )
}

/// For the frame line.
pub(super) fn line(frames: f64) {
    if !on() {
        return;
    }
    if let Some(Some(s)) = STAMPS.get() {
        read(s);
    }
    let per_frame: [(f64, f64); KINDS] = std::array::from_fn(|k| {
        let lists = TAKEN[k][0].swap(0, Ordering::Relaxed) as f64 / frames;
        let ms = TAKEN[k][1].swap(0, Ordering::Relaxed) as f64 / 1e3 / frames;
        (ms, lists)
    });
    tracing::info!("{}", text(&per_frame));
}

#[cfg(test)]
mod tests {
    use super::{text, took_us};

    /// A pair the card has not written (cleared, or only the start) counts
    /// nothing; one written counts the time between.
    #[test]
    fn a_pair_counts_once_the_card_wrote_both() {
        assert_eq!(took_us(0, 0, 1000.0), None);
        assert_eq!(took_us(5000, 0, 1000.0), None);
        assert_eq!(took_us(5000, 7500, 1000.0), Some(2500));
        assert_eq!(took_us(5000, 5000, 1000.0), Some(0));
    }

    /// The line begins as the reports look for it, a kind and its time each.
    #[test]
    fn the_line_names_each_kind_with_its_time() {
        let line = text(&[(1.234, 1.0), (0.5, 1.0), (2.0, 40.0), (0.25, 1.0)]);
        assert!(line.starts_with(
            "the layer's own lists on the card per frame: sends 1.23 ms, compares 0.50 ms, preludes 2.00 ms, present 0.25 ms"
        ));
        assert!(line.contains("preludes 40.0"));
    }
}
