//! Placement by table (`VICTORY_PLACE=<table file>`): the decision. Pure: requests, contradictions and frees
//! in; what is placed, what falls back and why, and the log's lines out. The layer's side is
//! `victory_gpu::re_place`; the study and what is blocked are in `notes/PLACE-PLAN.md`.
//!
//! **What is placed.** Memory whose context key the table puts in class 2 (the processor writes it, the card
//! reads it, the processor does not read it, nothing is mapped into it), if no contradiction of the key was
//! seen in this run and the address is the system's to choose ([`Shape::Fresh`]). Then the [`Card`] is asked,
//! and only while a fifth of its budget stays free ([`room_for`], the windows' guard); the address it gives
//! must lie in the bounds the title's call set ([`fits`]). Everything else stays on today's path, with the
//! reason ([`Why`]).
//!
//! **Class 3 is never placed** ([`Why::Remapped`]): its bytes are pages of the title's section shown by
//! views, and a view cannot show card memory.
//!
//! **A contradiction** (check mode's, [`crate::check`], or one the layer sees itself) of a key of class 2 or
//! 3 puts the key on today's path from then on ([`Placer::contradicted`]). What is placed already stays where
//! it is: its address cannot be given other memory.
//!
//! **The log.** [`Placer::place`] and [`Placer::contradicted`] return the line to log, if one is due: a key's
//! first placement, with its bytes; every reason a key of class 2 or 3 falls back, the first time and at each
//! power of two after, with the count and the bytes so far; every key's first contradiction. Keys of other
//! classes and keys the table lacks are not placement's and get no line.

use std::collections::{BTreeMap, HashMap};

use crate::attribution::{Keyer, Of, is_mapping};
use crate::check::Rule;
use crate::classify::Class;
use crate::table::Table;
use crate::{ContextKey, Entry};

/// Who chooses the address of what is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// The system: any address from `lowest` whose last byte is at most `highest`, a multiple of `alignment`
    /// (0: any).
    Fresh {
        lowest: u64,
        highest: u64,
        alignment: u64,
    },
    /// The title: a commit at a base it gives, memory inside another area.
    TitleAddress,
    /// A reservation: its bytes come later, as commits at the title's addresses or as pages mapped in.
    Reservation,
}

/// One allocation of the title's, as the hook sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub key: ContextKey,
    pub entry: Entry,
    pub size: u64,
    pub shape: Shape,
}

/// Why memory stays on today's path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// No title frame at the entry point: key 0 is in no table.
    NoKey,
    NotInTable,
    /// The table's class is not one this placement places (1, 4, 5, 6).
    Class(Class),
    /// Class 3: pages are mapped into it.
    Remapped,
    /// The key contradicted its class in this run: the first rule it broke.
    Contradicted(Rule),
    TitleAddress,
    Reservation,
    /// There is no device yet: card memory cannot be had this early in the run.
    NoDevice,
    /// A fifth of the card's budget would not stay free, or the budget is not known.
    Budget,
    /// The card has no way to give memory the title can be handed.
    NoWay,
    /// The card refused (no resizable BAR, no memory).
    Refused,
    /// Card memory is mapped at this address, outside the bounds the title's call set.
    Address(u64),
}

impl Why {
    /// A number for each reason, whatever it carries: what a key's fallbacks are counted by.
    fn kind(self) -> u8 {
        match self {
            Why::NoKey => 0,
            Why::NotInTable => 1,
            Why::Class(_) => 2,
            Why::Remapped => 3,
            Why::Contradicted(_) => 4,
            Why::TitleAddress => 5,
            Why::Reservation => 6,
            Why::Budget => 7,
            Why::NoWay => 8,
            Why::Refused => 9,
            Why::Address(_) => 10,
            Why::NoDevice => 11,
        }
    }

    /// The reason, for the log.
    pub fn say(self) -> String {
        match self {
            Why::NoKey => "no title frame at the entry point".into(),
            Why::NotInTable => "the key is not in the table".into(),
            Why::Class(class) => format!("class {} ({}) is not placed", class as u8, class.name()),
            Why::Remapped => "pages are mapped into it (class 3), and a view cannot show card memory".into(),
            Why::Contradicted(rule) => format!("the key contradicted its class in this run ({})", rule.name()),
            Why::TitleAddress => "the title chose its address".into(),
            Why::Reservation => {
                "a reservation: its bytes are later commits at the title's addresses, or pages mapped in".into()
            }
            Why::NoDevice => "there is no device yet: card memory cannot be had this early in the run".into(),
            Why::Budget => "a fifth of the card's budget would not stay free (or the budget is not known)".into(),
            Why::NoWay => "the layer has no proven way yet to hand the title card memory (notes/PLACE-PLAN.md)".into(),
            Why::Refused => "the card gave no memory the processor maps".into(),
            Why::Address(at) => format!("card memory is mapped at {at:#x}, outside the addresses the title's call allows"),
        }
    }
}

/// What [`Placer::decide`] says of a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The card is to be asked.
    Place,
    /// Today's path.
    Old(Why),
}

/// Where card memory the processor maps comes from.
pub trait Card {
    /// The card's budget and what is used of it, in bytes, if known; or why the card cannot be asked now
    /// ([`Why::NoDevice`]).
    fn room(&mut self) -> Result<Option<(u64, u64)>, Why>;
    /// Memory for `request`: its address, or why there is none.
    fn give(&mut self, request: &Request) -> Result<u64, Why>;
    /// What [`Card::give`] gave at `address` is not used after all.
    fn take_back(&mut self, address: u64, size: u64);
}

/// Whether `size` more bytes leave a fifth of the card's budget free: `room` is the budget and what is used.
/// A budget that is not known leaves room for nothing.
pub fn room_for(room: Option<(u64, u64)>, size: u64) -> bool {
    room.is_some_and(|(budget, used)| {
        used.checked_add(size)
            .is_some_and(|after| after <= budget / 10 * 8)
    })
}

/// Whether `size` bytes at `address` lie in what `shape` allows: never for a shape that is not the system's
/// choice, nor at address 0.
pub fn fits(address: u64, size: u64, shape: Shape) -> bool {
    let Shape::Fresh {
        lowest,
        highest,
        alignment,
    } = shape
    else {
        return false;
    };
    address != 0
        && address >= lowest
        && address
            .checked_add(size.max(1) - 1)
            .is_some_and(|last| last <= highest)
        && (alignment == 0 || address.is_multiple_of(alignment))
}

/// The key of a chunk made at `entry` with `chain` (the hash of the title's chain there, 0: none) that is
/// `of`, as [`Keyer::key`] gives it, where that needs no other chunk: a virtual allocation, a heap, anything
/// with a chain of its own. `None` where the key is made from the outermost chunk it lies in (a resource of
/// the layer's or without a chain, a mapping without one): only the recorder's address map knows that.
pub fn key_at_allocation(entry: Entry, chain: ContextKey, of: Of) -> Option<ContextKey> {
    match of {
        Of::Resource { ours, .. }
            if matches!(entry, Entry::Committed | Entry::Placed) && (ours || chain.0 == 0) =>
        {
            None
        }
        Of::Mapping { .. } if is_mapping(entry) && chain.0 == 0 => None,
        _ => Some(Keyer::default().key(entry, chain, 0, of)),
    }
}

/// What stands between areas made at `entry` and card memory, whatever their class: for the lines a run
/// begins with.
pub fn entry_note(entry: Entry) -> &'static str {
    match entry {
        Entry::VirtualAlloc => {
            "a candidate where the system chooses the address (no base, committed); not a commit at the title's \
             base, nor a reservation"
        }
        Entry::Heap => "a candidate: the layer chooses a heap's address",
        Entry::Committed | Entry::Placed | Entry::StorageDestination => {
            "its memory is the title's allocator's or lies in another area: with that area, or not at all"
        }
        Entry::PhysicalPages
        | Entry::Map
        | Entry::ScatterMap
        | Entry::Alias
        | Entry::PageMappingCopy => {
            "pages of the title's section and their views: a view cannot show card memory"
        }
        Entry::Reader => "not memory",
    }
}

/// What the placer leaves out (the model test's deliberately broken variants).
#[derive(Clone, Copy, Debug, Default)]
pub struct Faults {
    /// A contradicted key is placed all the same.
    pub ignore_contradictions: bool,
    /// The card is asked whatever is free of its budget.
    pub ignore_budget: bool,
    /// Class 3 is placed as class 2 is.
    pub place_remapped: bool,
    /// The address the card gives is not checked against the request's bounds.
    pub trust_address: bool,
    /// Freed bytes stay in the books.
    pub keep_freed: bool,
}

/// One key's books.
#[derive(Clone, Debug, Default)]
struct Book {
    /// The first rule the key broke in this run.
    contradicted: Option<Rule>,
    /// Times placed, bytes placed in all, bytes placed and not freed.
    placed: u64,
    placed_bytes: u64,
    alive: u64,
    /// By [`Why::kind`]: times and bytes that fell back.
    fallbacks: BTreeMap<u8, (u64, u64)>,
}

/// The run's placement: the table's classes and every key's books.
pub struct Placer {
    classes: HashMap<u64, Class>,
    books: BTreeMap<u64, Book>,
    faults: Faults,
}

impl Placer {
    pub fn new(table: &Table) -> Placer {
        Placer::with(table, Faults::default())
    }

    /// [`Placer::new`] with `faults`.
    pub fn with(table: &Table, faults: Faults) -> Placer {
        Placer {
            classes: table
                .keys
                .iter()
                .map(|row| (row.key().0, row.class()))
                .collect(),
            books: BTreeMap::new(),
            faults,
        }
    }

    /// The table's class of `key` (Unknown: not in it).
    pub fn class(&self, key: ContextKey) -> Class {
        self.classes.get(&key.0).copied().unwrap_or(Class::Unknown)
    }

    /// Whether the table gives `key` a class placement is about (2 or 3).
    fn ours(&self, key: ContextKey) -> bool {
        matches!(
            self.class(key),
            Class::CpuWritesCardReads | Class::CpuWritesCardReadsRemapped
        )
    }

    /// Whether `request` is to be placed, before the card is asked: by its key's class, the run's
    /// contradictions and who chooses the address.
    pub fn decide(&self, request: &Request) -> Decision {
        let key = request.key;
        if key.0 == 0 {
            return Decision::Old(Why::NoKey);
        }
        match self.class(key) {
            Class::Unknown => return Decision::Old(Why::NotInTable),
            Class::CpuWritesCardReads => {}
            Class::CpuWritesCardReadsRemapped if self.faults.place_remapped => {}
            Class::CpuWritesCardReadsRemapped => return Decision::Old(Why::Remapped),
            class => return Decision::Old(Why::Class(class)),
        }
        if let Some(rule) = self.books.get(&key.0).and_then(|b| b.contradicted)
            && !self.faults.ignore_contradictions
        {
            return Decision::Old(Why::Contradicted(rule));
        }
        match request.shape {
            Shape::Fresh { .. } => Decision::Place,
            Shape::TitleAddress => Decision::Old(Why::TitleAddress),
            Shape::Reservation => Decision::Old(Why::Reservation),
        }
    }

    /// Places `request` if it is to be placed and `card` gives memory for it: the address of the memory, or
    /// why it stays on today's path; and the line to log, if one is due.
    pub fn place(
        &mut self,
        request: &Request,
        card: &mut dyn Card,
    ) -> (Result<u64, Why>, Option<String>) {
        let outcome = match self.decide(request) {
            Decision::Old(why) => Err(why),
            Decision::Place => match card.room() {
                Err(why) => Err(why),
                Ok(room) if !self.faults.ignore_budget && !room_for(room, request.size) => {
                    Err(Why::Budget)
                }
                Ok(_) => card.give(request).and_then(|address| {
                    if self.faults.trust_address || fits(address, request.size, request.shape) {
                        Ok(address)
                    } else {
                        card.take_back(address, request.size);
                        Err(Why::Address(address))
                    }
                }),
            },
        };
        let line = self.note(request, outcome);
        (outcome, line)
    }

    /// Writes `outcome` of `request` into the key's books: the line to log, if one is due.
    fn note(&mut self, request: &Request, outcome: Result<u64, Why>) -> Option<String> {
        if !self.ours(request.key) {
            return None;
        }
        let class = self.class(request.key) as u8;
        let book = self.books.entry(request.key.0).or_default();
        let (key, entry, size) = (request.key.0, request.entry as u16, request.size);
        match outcome {
            Ok(address) => {
                book.placed += 1;
                book.placed_bytes += size;
                book.alive += size;
                (book.placed == 1).then(|| {
                    format!(
                        "placement: key {key:016x} (entry {entry}, class {class}): placed, {size} bytes at \
                         {address:#x} in card memory the processor maps; not watched, refreshed or sent"
                    )
                })
            }
            Err(why) => {
                let (times, bytes) = book.fallbacks.entry(why.kind()).or_default();
                *times += 1;
                *bytes += size;
                times.is_power_of_two().then(|| {
                    format!(
                        "placement: key {key:016x} (entry {entry}, class {class}): not placed, {size} bytes \
                         stay on today's path: {}; {times} times, {bytes} bytes so far",
                        why.say()
                    )
                })
            }
        }
    }

    /// `size` bytes placed for `key` were freed.
    pub fn freed(&mut self, key: ContextKey, size: u64) {
        if self.faults.keep_freed {
            return;
        }
        if let Some(book) = self.books.get_mut(&key.0) {
            book.alive = book.alive.saturating_sub(size);
        }
    }

    /// `key` broke `rule` of its class in this run. A key of class 2 or 3 stays on today's path from now on:
    /// the line to log, the first time. Other keys are not placement's.
    pub fn contradicted(&mut self, key: ContextKey, rule: Rule) -> Option<String> {
        if !self.ours(key) {
            return None;
        }
        let class = self.class(key) as u8;
        let book = self.books.entry(key.0).or_default();
        if book.contradicted.is_some() {
            return None;
        }
        book.contradicted = Some(rule);
        Some(format!(
            "placement: key {:016x} (class {class}) contradicts its class: {}; from here on it stays on today's \
             path ({} bytes placed before stay where they are)",
            key.0,
            rule.name(),
            book.alive
        ))
    }

    /// Bytes placed for `key` and not freed.
    pub fn alive(&self, key: ContextKey) -> u64 {
        self.books.get(&key.0).map_or(0, |b| b.alive)
    }

    /// Bytes placed and not freed, of every key.
    pub fn alive_total(&self) -> u64 {
        self.books.values().map(|b| b.alive).sum()
    }

    /// Times and bytes placed since the start, of every key.
    pub fn placed_total(&self) -> (u64, u64) {
        self.books.values().fold((0, 0), |(n, bytes), b| {
            (n + b.placed, bytes + b.placed_bytes)
        })
    }
}

/// The lines a placed run begins with: how many areas `table` puts in class 2 and 3, and for each entry point
/// they are made at, how many and what stands between such areas and card memory ([`entry_note`]).
pub fn census(table: &Table) -> Vec<String> {
    let mut by_entry: BTreeMap<u16, [u32; 2]> = BTreeMap::new();
    for row in &table.keys {
        let column = match row.class() {
            Class::CpuWritesCardReads => 0,
            Class::CpuWritesCardReadsRemapped => 1,
            _ => continue,
        };
        by_entry.entry(row.entry).or_default()[column] += 1;
    }
    let total = |column: usize| by_entry.values().map(|n| n[column]).sum::<u32>();
    let mut lines = vec![format!(
        "placement: the table holds {} areas; {} are class 2 (placed where the layer can), {} class 3 (never \
         placed: pages are mapped into them)",
        table.keys.len(),
        total(0),
        total(1)
    )];
    for (entry, [two, three]) in by_entry {
        let note =
            Entry::from_raw(entry).map_or("an entry point this build does not know", entry_note);
        lines.push(format!(
            "placement: entry {entry}: {two} areas of class 2, {three} of class 3: {note}"
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::Verdicts;
    use crate::classify::tests::Rng;

    /// A table that gives each `(key, class)` at `entry`.
    fn table(classes: &[(u64, Class, Entry)]) -> Table {
        let mut table = Table::from_verdicts(&[0; 16], &Verdicts::default());
        for &(key, class, entry) in classes {
            table.keys.push(crate::table::Row {
                id: format!("{key:016x}"),
                entry: entry as u16,
                kind: 0,
                size_class: 12,
                class: class as u8,
                evidence: crate::table::Counts::default(),
            });
        }
        table
    }

    const ANYWHERE: Shape = Shape::Fresh {
        lowest: 0,
        highest: u64::MAX,
        alignment: 0,
    };

    fn request(key: u64, size: u64, shape: Shape) -> Request {
        Request {
            key: ContextKey(key),
            entry: Entry::VirtualAlloc,
            size,
            shape,
        }
    }

    /// A card of the tests' own: a budget, what others use of it, what it gave and has not been freed, and
    /// what it answers next.
    struct TestCard {
        budget: Option<u64>,
        others: u64,
        given: BTreeMap<u64, u64>,
        next: Result<u64, Why>,
        asked: u32,
        no_device: bool,
    }

    impl TestCard {
        fn new(budget: u64) -> TestCard {
            TestCard {
                budget: Some(budget),
                others: 0,
                given: BTreeMap::new(),
                next: Ok(0x10_0000),
                asked: 0,
                no_device: false,
            }
        }

        fn outstanding(&self) -> u64 {
            self.given.values().sum()
        }
    }

    impl Card for TestCard {
        fn room(&mut self) -> Result<Option<(u64, u64)>, Why> {
            if self.no_device {
                return Err(Why::NoDevice);
            }
            Ok(self.budget.map(|b| (b, self.others + self.outstanding())))
        }

        fn give(&mut self, request: &Request) -> Result<u64, Why> {
            self.asked += 1;
            let address = self.next?;
            self.given.insert(address, request.size);
            Ok(address)
        }

        fn take_back(&mut self, address: u64, size: u64) {
            assert_eq!(
                self.given.remove(&address),
                Some(size),
                "taken back what was not given"
            );
        }
    }

    /// What is placed: a key of class 2 the system chooses the address of. Every other class, a key not in
    /// the table, key 0, the title's address and a reservation stay, each with its reason.
    #[test]
    fn only_class_two_at_an_address_of_the_systems_is_placed() {
        use Class::*;
        let all = [
            CardOnly,
            CpuWritesCardReads,
            CpuWritesCardReadsRemapped,
            ShaderWritesCpuReads,
            NotReadByCard,
            Mixed,
        ];
        let rows: Vec<(u64, Class, Entry)> = all
            .iter()
            .map(|&c| (c as u64, c, Entry::VirtualAlloc))
            .collect();
        let placer = Placer::new(&table(&rows));
        for class in all {
            let expected = match class {
                CpuWritesCardReads => Decision::Place,
                CpuWritesCardReadsRemapped => Decision::Old(Why::Remapped),
                other => Decision::Old(Why::Class(other)),
            };
            assert_eq!(
                placer.decide(&request(class as u64, 4096, ANYWHERE)),
                expected,
                "{class:?}"
            );
        }
        assert_eq!(
            placer.decide(&request(0, 4096, ANYWHERE)),
            Decision::Old(Why::NoKey)
        );
        assert_eq!(
            placer.decide(&request(99, 4096, ANYWHERE)),
            Decision::Old(Why::NotInTable)
        );
        assert_eq!(
            placer.decide(&request(2, 4096, Shape::TitleAddress)),
            Decision::Old(Why::TitleAddress)
        );
        assert_eq!(
            placer.decide(&request(2, 4096, Shape::Reservation)),
            Decision::Old(Why::Reservation)
        );
        // The shape is looked at last: a class that is not placed says so, whatever the shape.
        assert_eq!(
            placer.decide(&request(3, 4096, Shape::Reservation)),
            Decision::Old(Why::Remapped)
        );
    }

    /// The budget guard is the windows': a fifth of the budget stays free; a budget not known leaves no room.
    #[test]
    fn a_fifth_of_the_budget_stays_free() {
        let budget = 10_000;
        assert!(room_for(Some((budget, 0)), 8000));
        assert!(!room_for(Some((budget, 0)), 8001));
        assert!(room_for(Some((budget, 7000)), 1000));
        assert!(!room_for(Some((budget, 7001)), 1000));
        assert!(!room_for(Some((budget, 9000)), 0), "over the line already");
        assert!(!room_for(None, 1));
        assert!(!room_for(Some((budget, u64::MAX)), 1), "no overflow");
        // As `shadow.rs` writes it for the windows: `used + size > budget / 10 * 8` is no room.
        for (used, size) in [(0u64, 1u64), (7999, 1), (8000, 1), (4096, 4096), (1, 7999)] {
            assert_eq!(
                room_for(Some((budget, used)), size),
                used + size <= budget / 10 * 8
            );
        }
    }

    /// The bounds of the title's call: the first byte from the lowest, the last at most the highest, the
    /// alignment kept; nothing fits a shape that is not the system's choice.
    #[test]
    fn an_address_fits_only_inside_the_calls_bounds() {
        let shape = Shape::Fresh {
            lowest: 1 << 32,
            highest: (1 << 40) - 1,
            alignment: 1 << 21,
        };
        assert!(fits(1 << 32, 1 << 21, shape));
        assert!(
            !fits((1 << 32) - (1 << 21), 1 << 21, shape),
            "below the lowest"
        );
        assert!(
            fits((1 << 40) - (1 << 21), 1 << 21, shape),
            "its last byte is the highest"
        );
        assert!(
            !fits((1 << 40) - (1 << 21), (1 << 21) + 1, shape),
            "one byte over"
        );
        assert!(!fits((1 << 32) + 4096, 4096, shape), "not aligned");
        assert!(
            !fits(0x7f00_0000_0000, 4096, shape),
            "where a host mmap lands"
        );
        assert!(!fits(0, 4096, ANYWHERE));
        assert!(fits(4096, 0, ANYWHERE));
        assert!(!fits(u64::MAX, 2, ANYWHERE), "no overflow");
        assert!(!fits(1 << 32, 4096, Shape::TitleAddress));
        assert!(!fits(1 << 32, 4096, Shape::Reservation));
    }

    /// One run by hand: what is placed and its books, the fallbacks at the budget's edge and at a bad
    /// address (which the card takes back), the contradiction that ends a key's placing, and the lines.
    #[test]
    fn a_run_places_falls_back_and_says_so_once_a_key() {
        let mut placer = Placer::new(&table(&[
            (0xA, Class::CpuWritesCardReads, Entry::VirtualAlloc),
            (0xB, Class::CpuWritesCardReadsRemapped, Entry::VirtualAlloc),
            (0xC, Class::Mixed, Entry::Heap),
        ]));
        let mut card = TestCard::new(10_000);
        // Placed: the first time says so, the second does not.
        let (out, line) = placer.place(&request(0xA, 3000, ANYWHERE), &mut card);
        assert_eq!(out, Ok(0x10_0000));
        assert_eq!(
            line.as_deref(),
            Some(
                "placement: key 000000000000000a (entry 1, class 2): placed, 3000 bytes at 0x100000 in card \
                 memory the processor maps; not watched, refreshed or sent"
            )
        );
        card.next = Ok(0x20_0000);
        assert_eq!(
            placer.place(&request(0xA, 3000, ANYWHERE), &mut card),
            (Ok(0x20_0000), None)
        );
        assert_eq!(
            (placer.alive(ContextKey(0xA)), placer.placed_total()),
            (6000, (2, 6000))
        );
        // The budget's edge: 6000 used, 2001 more would pass four fifths. The card is not asked.
        let asked = card.asked;
        let (out, line) = placer.place(&request(0xA, 2001, ANYWHERE), &mut card);
        assert_eq!((out, card.asked), (Err(Why::Budget), asked));
        assert_eq!(
            line.as_deref(),
            Some(
                "placement: key 000000000000000a (entry 1, class 2): not placed, 2001 bytes stay on today's \
                 path: a fifth of the card's budget would not stay free (or the budget is not known); 1 times, \
                 2001 bytes so far"
            )
        );
        // The second and the fourth such fallback are said (powers of two), the third is not.
        let lines: Vec<bool> = (0..3)
            .map(|_| {
                placer
                    .place(&request(0xA, 2001, ANYWHERE), &mut card)
                    .1
                    .is_some()
            })
            .collect();
        assert_eq!(lines, [true, false, true]);
        // An address outside the call's bounds: taken back, not placed, another reason with its own count.
        let low = Shape::Fresh {
            lowest: 0,
            highest: u32::MAX as u64,
            alignment: 0,
        };
        card.next = Ok(0x7f00_0000_0000);
        let (out, line) = placer.place(&request(0xA, 100, low), &mut card);
        assert_eq!(out, Err(Why::Address(0x7f00_0000_0000)));
        assert!(line.unwrap().contains("mapped at 0x7f0000000000, outside the addresses the title's call allows; 1 times, 100 bytes"));
        assert_eq!(card.outstanding(), 6000, "the card has it back");
        // A free gives the bytes back: there is room again.
        card.given.remove(&0x10_0000);
        placer.freed(ContextKey(0xA), 3000);
        assert_eq!(placer.alive_total(), 3000);
        card.next = Ok(0x30_0000);
        assert_eq!(
            placer.place(&request(0xA, 2001, ANYWHERE), &mut card).0,
            Ok(0x30_0000)
        );
        // Class 3 and what the card cannot give: each said; a class that is not placement's: no line.
        let (out, line) = placer.place(&request(0xB, 64, ANYWHERE), &mut card);
        assert_eq!(out, Err(Why::Remapped));
        assert!(line.unwrap().contains("(entry 1, class 3): not placed, 64 bytes stay on today's path: pages are mapped into it"));
        assert_eq!(
            placer.place(&request(0xC, 64, ANYWHERE), &mut card),
            (Err(Why::Class(Class::Mixed)), None)
        );
        assert_eq!(
            placer.place(&request(0xD, 64, ANYWHERE), &mut card),
            (Err(Why::NotInTable), None)
        );
        card.next = Err(Why::NoWay);
        let (out, line) = placer.place(&request(0xA, 64, ANYWHERE), &mut card);
        assert_eq!(out, Err(Why::NoWay));
        assert!(line.unwrap().contains("no proven way yet"));
        // Before there is a device the card cannot be asked at all: its own reason, and no ask.
        (card.no_device, card.next) = (true, Ok(0x50_0000));
        let asked = card.asked;
        let (out, line) = placer.place(&request(0xA, 64, ANYWHERE), &mut card);
        assert_eq!((out, card.asked), (Err(Why::NoDevice), asked));
        assert!(line.unwrap().contains("there is no device yet"));
        card.no_device = false;
        // A contradiction: said once; the key is not placed again, and the card is not asked for it.
        card.next = Ok(0x40_0000);
        let line = placer
            .contradicted(ContextKey(0xA), Rule::NoCpuRead)
            .unwrap();
        assert_eq!(
            line,
            "placement: key 000000000000000a (class 2) contradicts its class: the processor read it; from here \
             on it stays on today's path (5001 bytes placed before stay where they are)"
        );
        assert_eq!(
            placer.contradicted(ContextKey(0xA), Rule::NoShaderWrite),
            None
        );
        let asked = card.asked;
        let (out, line) = placer.place(&request(0xA, 64, ANYWHERE), &mut card);
        assert_eq!(
            (out, card.asked),
            (Err(Why::Contradicted(Rule::NoCpuRead)), asked)
        );
        assert!(
            line.unwrap()
                .contains("the key contradicted its class in this run (the processor read it)")
        );
        // A contradiction of a key that is not class 2 or 3 is not placement's.
        assert_eq!(placer.contradicted(ContextKey(0xC), Rule::NoCpuWrite), None);
        assert_eq!(
            placer.contradicted(ContextKey(0xD), Rule::KeyNotInTable),
            None
        );
        assert!(
            placer
                .contradicted(ContextKey(0xB), Rule::NoShaderWrite)
                .is_some()
        );
    }

    /// The model: random requests, contradictions and frees against a card of random answers. What the
    /// placer does is what an oracle written apart says, step by step, and the invariants hold: nothing is
    /// placed that is not class 2 at an address of the system's inside its bounds, uncontradicted, with a
    /// fifth of the budget free after it; the books' bytes alive are the card's bytes outstanding.
    /// `None`: no difference in the seed's run.
    fn model(seed: u64, faults: Faults) -> Option<String> {
        use Class::*;
        let mut rng = Rng(seed | 1);
        let classes = [
            CardOnly,
            CpuWritesCardReads,
            CpuWritesCardReads,
            CpuWritesCardReads,
            CpuWritesCardReadsRemapped,
            ShaderWritesCpuReads,
            NotReadByCard,
            Mixed,
        ];
        // Keys 1 to 8 with those classes; 0 and 9 are in no table.
        let rows: Vec<(u64, Class, Entry)> = classes
            .iter()
            .enumerate()
            .map(|(i, &c)| (i as u64 + 1, c, Entry::VirtualAlloc))
            .collect();
        let mut placer = Placer::with(&table(&rows), faults);
        let budget = 1 << 20;
        let mut card = TestCard::new(budget);
        // The oracle's state: the first rule each key broke, and what is placed (address: key, size).
        let mut broken: HashMap<u64, Rule> = HashMap::new();
        let mut placed: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
        let mut next_address = 0x1_0000_0000u64;
        for step in 0..400 {
            match rng.below(10) {
                0 => {
                    let key = rng.below(10);
                    let rule = [Rule::NoCpuRead, Rule::NoShaderWrite, Rule::NoRemap]
                        [rng.below(3) as usize];
                    let said = placer.contradicted(ContextKey(key), rule).is_some();
                    let class = rows.iter().find(|r| r.0 == key).map(|r| r.1);
                    let ours =
                        matches!(class, Some(CpuWritesCardReads | CpuWritesCardReadsRemapped));
                    let first = ours && !broken.contains_key(&key);
                    if first {
                        broken.insert(key, rule);
                    }
                    if said != first {
                        return Some(format!(
                            "step {step}: a contradiction of key {key} said {said}, expected {first}"
                        ));
                    }
                }
                1 | 2 => {
                    if let Some((&address, &(key, size))) = placed
                        .iter()
                        .nth(rng.below(placed.len().max(1) as u64) as usize)
                    {
                        placed.remove(&address);
                        card.given.remove(&address);
                        placer.freed(ContextKey(key), size);
                    }
                }
                3 => {
                    card.others = rng.below(budget);
                    card.no_device = rng.below(6) == 0;
                }
                _ => {
                    let key = rng.below(10);
                    let size = 1 + rng.below(budget / 4);
                    let shape = match rng.below(8) {
                        0 => Shape::TitleAddress,
                        1 => Shape::Reservation,
                        _ => Shape::Fresh {
                            lowest: 1 << 32,
                            highest: (1 << 40) - 1,
                            alignment: 1 << 16,
                        },
                    };
                    let request = request(key, size, shape);
                    // What the card would answer if asked: a good address, one out of bounds, or none.
                    next_address += 1 << 24;
                    card.next = match rng.below(6) {
                        0 => Ok(next_address + (1 << 40)),
                        1 => Ok(next_address + 4096),
                        2 => Err(Why::Refused),
                        _ => Ok(next_address),
                    };
                    let used = card.others + card.outstanding();
                    let class = rows.iter().find(|r| r.0 == key).map(|r| r.1);
                    let expected = if key == 0 {
                        Err(Why::NoKey)
                    } else {
                        match class {
                            None => Err(Why::NotInTable),
                            Some(CpuWritesCardReadsRemapped) => Err(Why::Remapped),
                            Some(c) if c != CpuWritesCardReads => Err(Why::Class(c)),
                            Some(_) => match (broken.get(&key), shape) {
                                (Some(&rule), _) => Err(Why::Contradicted(rule)),
                                (None, Shape::TitleAddress) => Err(Why::TitleAddress),
                                (None, Shape::Reservation) => Err(Why::Reservation),
                                (
                                    None,
                                    Shape::Fresh {
                                        lowest,
                                        highest,
                                        alignment,
                                    },
                                ) => {
                                    if card.no_device {
                                        Err(Why::NoDevice)
                                    } else if used + size > budget / 10 * 8 {
                                        Err(Why::Budget)
                                    } else {
                                        match card.next {
                                            Err(why) => Err(why),
                                            Ok(a)
                                                if a < lowest
                                                    || a + size - 1 > highest
                                                    || !a.is_multiple_of(alignment) =>
                                            {
                                                Err(Why::Address(a))
                                            }
                                            Ok(a) => Ok(a),
                                        }
                                    }
                                }
                            },
                        }
                    };
                    let (got, _) = placer.place(&request, &mut card);
                    if got != expected {
                        return Some(format!(
                            "step {step}: {request:?} gave {got:?}, expected {expected:?}"
                        ));
                    }
                    if let Ok(address) = got {
                        placed.insert(address, (key, size));
                        if card.others + card.outstanding() > budget / 10 * 8 {
                            return Some(format!(
                                "step {step}: placed past four fifths of the budget"
                            ));
                        }
                    }
                }
            }
            let alive: u64 = placed.values().map(|p| p.1).sum();
            if placer.alive_total() != alive || card.outstanding() != alive {
                return Some(format!(
                    "step {step}: {} bytes alive in the books, {} outstanding on the card, {alive} placed",
                    placer.alive_total(),
                    card.outstanding()
                ));
            }
        }
        None
    }

    #[test]
    fn the_placer_does_what_the_oracle_says() {
        for seed in 1..=300 {
            assert_eq!(model(seed, Faults::default()), None, "seed {seed}");
        }
    }

    /// Each broken variant is found by the model: a placer that places a contradicted key, one that asks the
    /// card past the budget's line, one that places class 3, one that takes any address, one that keeps
    /// freed bytes in its books.
    #[test]
    fn broken_placers_fail_the_model() {
        let variants = [
            (
                "contradictions ignored",
                Faults {
                    ignore_contradictions: true,
                    ..Faults::default()
                },
            ),
            (
                "the budget ignored",
                Faults {
                    ignore_budget: true,
                    ..Faults::default()
                },
            ),
            (
                "class 3 placed",
                Faults {
                    place_remapped: true,
                    ..Faults::default()
                },
            ),
            (
                "the address trusted",
                Faults {
                    trust_address: true,
                    ..Faults::default()
                },
            ),
            (
                "freed bytes kept",
                Faults {
                    keep_freed: true,
                    ..Faults::default()
                },
            ),
        ];
        for (name, faults) in variants {
            let found = (1..=300)
                .filter(|&seed| model(seed, faults).is_some())
                .count();
            assert!(found >= 150, "{name}: found in {found} of 300 seeds only");
        }
    }

    /// The key at allocation is the recorder's rule where that needs no other chunk, and `None` exactly
    /// where the rule's answer changes with the chunk the area lies in.
    #[test]
    fn the_key_at_allocation_is_the_keyers_or_none() {
        let entries = [
            Entry::VirtualAlloc,
            Entry::PhysicalPages,
            Entry::Map,
            Entry::ScatterMap,
            Entry::Alias,
            Entry::PageMappingCopy,
            Entry::Heap,
            Entry::Committed,
            Entry::Placed,
            Entry::StorageDestination,
        ];
        let ofs = [
            Of::Allocation {
                kind: 0x3000,
                flags: 3,
                protection: 0x404,
            },
            Of::Resource {
                dimension: 1,
                format: 0,
                flags: 4,
                ours: false,
            },
            Of::Resource {
                dimension: 3,
                format: 28,
                flags: 0,
                ours: true,
            },
            Of::Mapping {
                source: ContextKey(0x51),
            },
            Of::Other,
        ];
        // Two recorders that differ only in what chunk 7 lies in.
        let (mut alone, mut inside) = (Keyer::default(), Keyer::default());
        alone.made(7, 0, ContextKey(0x70));
        inside.made(3, 0, ContextKey(0x30));
        inside.made(7, 3, ContextKey(0x70));
        let (mut some, mut none) = (0, 0);
        for entry in entries {
            for of in ofs {
                for chain in [ContextKey(0), ContextKey(0xC4A1)] {
                    let (a, b) = (
                        alone.key(entry, chain, 7, of),
                        inside.key(entry, chain, 7, of),
                    );
                    match key_at_allocation(entry, chain, of) {
                        Some(key) => {
                            assert_eq!((a, b), (key, key), "{entry:?} {of:?} {chain:?}");
                            some += 1;
                        }
                        None => {
                            assert_ne!(
                                a, b,
                                "{entry:?} {of:?} {chain:?}: the key needs no other chunk"
                            );
                            none += 1;
                        }
                    }
                }
            }
        }
        assert!(some > 0 && none > 0);
        // The two the hooks use: a virtual allocation folds in what was asked; a heap's is its chain's.
        let of = Of::Allocation {
            kind: 0x3000,
            flags: 3,
            protection: 0x404,
        };
        assert_eq!(
            key_at_allocation(Entry::VirtualAlloc, ContextKey(5), of),
            Some(crate::attribution::shaped_key(
                ContextKey(5),
                0x3000,
                3,
                0x404
            ))
        );
        assert_eq!(
            key_at_allocation(Entry::Heap, ContextKey(5), Of::Other),
            Some(ContextKey(5))
        );
        assert_eq!(
            key_at_allocation(Entry::Heap, ContextKey(0), Of::Other),
            Some(ContextKey(0))
        );
    }

    /// The lines a run begins with count the table's class 2 and class 3 areas by entry point.
    #[test]
    fn the_census_counts_the_tables_areas_by_entry() {
        let table = table(&[
            (1, Class::CpuWritesCardReads, Entry::VirtualAlloc),
            (2, Class::CpuWritesCardReads, Entry::VirtualAlloc),
            (3, Class::CpuWritesCardReadsRemapped, Entry::VirtualAlloc),
            (4, Class::CpuWritesCardReads, Entry::Placed),
            (5, Class::Mixed, Entry::Heap),
        ]);
        let lines = census(&table);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].starts_with("placement: the table holds 5 areas; 3 are class 2"));
        assert!(lines[0].contains("1 class 3"));
        assert!(
            lines[1]
                .starts_with("placement: entry 1: 2 areas of class 2, 1 of class 3: a candidate")
        );
        assert!(lines[2].starts_with(
            "placement: entry 9: 1 areas of class 2, 0 of class 3: its memory is the title's"
        ));
        assert_eq!(
            census(&Table::from_verdicts(&[0; 16], &Verdicts::default())).len(),
            1
        );
    }
}
