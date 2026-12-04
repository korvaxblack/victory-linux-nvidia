//! The report's sections (§3): the end-state gap, the three ledgers, then the sixteen remaining sections. Each
//! table names the records it is built from, and says what is absent instead of showing zeros.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::data::{Data, PLACES, entry_name};
use super::doc::{Basis, Cell, Section, Table, bytes, ms};
use super::ledger::{self, CardView, Gap, Gpu, Link, MECHANISMS, Memory, Processor, Step};
use crate::attribution::Part;
use crate::classify::Class;
use crate::{ContextKey, CopyPlace, Phase, Record, StorageEvent, TextureEvent};

/// The most rows a per-area table shows; the rest are summed in a last row.
const MOST_ROWS: usize = 200;

fn class_cell(class: Class) -> Cell {
    Cell {
        text: format!("{} ({})", class as u8, class.name()),
        sort: Some(f64::from(class as u8)),
        basis: None,
    }
}

/// A chunk's kind: the console's bits as passed (an allocation's type, a resource's dimension), in hex so the
/// bits read off (0x1000 commits, 0x2000 reserves).
fn kind_cell(kind: u32) -> Cell {
    Cell {
        text: format!("{kind:#x}"),
        sort: Some(f64::from(kind)),
        basis: None,
    }
}

fn yes_no(yes: bool) -> Cell {
    Cell::text(if yes { "yes" } else { "no" })
}

/// The `p`-th percentile (nearest rank) of sorted values.
fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

pub fn gap(
    data: &Data,
    gap: &Gap,
    memory: &Memory,
    processor: &Processor,
    steps: &[Step],
) -> Section {
    let mut section = Section::new("The end-state gap");
    section.text(
        "The end state: the title fits the card at low VRAM and the processor does only the title's own work, \
         every byte stored once, where it is used. This table is today against that state; the ledgers below \
         are where each figure comes from.",
    );
    let has_memory = !memory.rows.is_empty();
    let has_access = data.any(|r| matches!(r, Record::Access(_)));
    let has_time = processor.total() > 0 || !processor.threads.is_empty();
    // A step is listed against a resource only if it is a candidate and frees that resource; those that make
    // another resource worse come after those that make none worse, and say so.
    let top = |amount: &dyn Fn(&Step) -> f64| -> Cell {
        let mut ranked: Vec<&Step> = steps
            .iter()
            .filter(|s| s.candidate() && amount(s) > 0.0)
            .collect();
        ranked.sort_by(|a, b| {
            b.worse
                .is_empty()
                .cmp(&a.worse.is_empty())
                .then(amount(b).total_cmp(&amount(a)))
        });
        if ranked.is_empty() {
            return Cell::text("none the records support");
        }
        let listed: Vec<String> = ranked
            .iter()
            .take(3)
            .enumerate()
            .map(|(i, s)| {
                if s.worse.is_empty() {
                    format!("{}. {}", i + 1, s.what)
                } else {
                    format!("{}. {} (but {})", i + 1, s.what, s.worse)
                }
            })
            .collect();
        Cell::text(listed.join("; "))
    };
    let mut table = Table::new(
        "Today against the stored-once target",
        &format!(
            "the memory ledger (Chunk, HostCopy), the processor ledger (Access, Thread), Access sums; {}; a frame: one of the {}",
            data.sessions(),
            data.per_words()
        ),
        &[
            "Resource",
            "Today",
            "Stored-once target",
            "Gap",
            "The ranked steps that close it",
        ],
        "no session was given",
    );
    let absent = |what: &str| {
        vec![
            Cell::text(format!("absent: {what}")),
            Cell::text("absent"),
            Cell::text("absent"),
        ]
    };
    // (Card memory today is the host copies' sizes as recorded; PC memory today adds the bytes the title's
    // chunks hold themselves, which is a reading of the Chunk and Map records: derived.)
    let memory_row = |name: &str, (today, target): (u64, u64), basis: Basis, steps: Cell| {
        let mut row = vec![Cell::text(name)];
        if has_memory {
            row.push(Cell::bytes(today.into()).on(basis));
            row.push(Cell::bytes(target.into()).on(Basis::Derived));
            row.push(Cell::bytes(i128::from(today) - i128::from(target)).on(Basis::Derived));
        } else {
            row.extend(absent("no Chunk or HostCopy records"));
        }
        row.push(steps);
        row
    };
    if !data.inputs.sessions.is_empty() {
        table.row(memory_row(
            "Card memory",
            gap.card,
            Basis::Measured,
            top(&|s| s.card as f64),
        ));
        table.row(memory_row(
            "PC memory",
            gap.pc,
            Basis::Derived,
            top(&|s| s.pc as f64),
        ));
        let mut row = vec![Cell::text(if gap.cpu_from_threads {
            "Processor time a frame (every thread group, over the frames each Thread row spans)"
        } else {
            "Processor time a frame (our mechanisms only: no Thread records)"
        })];
        if has_time {
            row.push(Cell::ms(gap.cpu.0).on(Basis::Measured));
            row.push(Cell::ms(gap.cpu.1).on(Basis::Derived));
            row.push(Cell::ms(gap.cpu.0 - gap.cpu.1).on(Basis::Derived));
        } else {
            row.extend(absent("no Access times and no Thread records"));
        }
        row.push(top(&|s| s.nanos.iter().sum::<u64>() as f64));
        table.row(row);
        let mut row = vec![Cell::text("Link bytes a frame, each way")];
        if has_access {
            // (Bytes back: where a session's recorder counted them; see the paragraph under the table. Today's
            // count leaves out what shaders write straight into copies held in PC memory, so it is a floor.)
            let each = |up: f64, back: Option<f64>, unknown: &str, floor: bool| Cell {
                text: format!(
                    "{} to the card; back: {}",
                    bytes(up as i128),
                    back.map_or(unknown.to_owned(), |b| {
                        format!("{}{}", if floor { "at least " } else { "" }, bytes(b as i128))
                    })
                ),
                sort: Some(up + back.unwrap_or(0.0)),
                basis: None,
            };
            let back = gap.back;
            row.push(each(gap.up.0, back.map(|b| b.0), "not recorded", true).on(Basis::Measured));
            row.push(each(gap.up.1, back.map(|b| b.1), "not recorded", false).on(Basis::Derived));
            row.push(
                each(gap.up.0 - gap.up.1, back.map(|b| b.0 - b.1), "not known", false).on(Basis::Derived),
            );
        } else {
            row.extend(absent("no Access records"));
        }
        // (Bytes a frame, both ways; the bytes back are over the frames of the sessions that counted them.)
        let per = data.per_frame();
        let back_frames = data.link_back.as_ref().map_or(1.0, |l| l.frames.max(1) as f64);
        row.push(top(&|s| {
            s.link_up as f64 / per + s.link_back as f64 / back_frames
        }));
        table.row(row);
    }
    section.table(table);
    section.text(format!(
        "(m): measured, read off the records. (d): derived from them by the rules each section states. Every \
         figure rests on {}. A figure \"a frame\" is a sum over the {}, divided by their number: the records \
         of other frames (loading screens, menus, the title screen) are in no per-frame figure. The \
         processor's target is the title's own work plus the layer's floor (translation of its list calls, \
         sends of the writes it really makes). The link's target is the bytes the title's processor newly \
         wrote and the card read, once.",
        data.sessions(),
        data.per_words()
    ));
    if has_access {
        let span = format!(
            "What a landing records is the span the submissions declared for shader writes: {} a frame for \
             copies in the card's memory (m), of which {} is in areas the title was seen to consume (d). The \
             card compares that span itself, and only the pieces its compare flags are fetched. So the span \
             is shown as a span (section 9), and is in no link figure and no score.",
            bytes(gap.span_back.0 as i128),
            bytes(gap.span_back.1 as i128)
        );
        match &data.link_back {
            None => section.text(format!(
                "Bytes back over the link are not recorded in these sessions. {span} A session recorded by a \
                 diagnostics build that counts the link back (ReadBack records of the kind link back) gives \
                 the figure: these recordings were made before the recorder counted it."
            )),
            Some(counted) => section.text(format!(
                "Bytes back over the link (m): what the layer copied from the card's memory into PC memory, \
                 by chunk and frame (ReadBack records of the kind link back), over the {} frames of the {} of \
                 {} sessions whose recorder counted them{}. In it: the pieces of copies in the card's memory \
                 that a landing fetched, textures and targets read back for the title, and compares read \
                 through a BAR window. Not in it: what shaders write straight into copies the layer holds in \
                 PC memory (the card writes there itself; no copy of ours moves them), and the compare's own \
                 results. Its target: the bytes of areas the title was seen to consume, of areas with no \
                 placement, and those that lie in no chunk. {span}",
                counted.frames,
                counted.sessions,
                data.inputs.sessions.len(),
                if counted.sessions < data.inputs.sessions.len() {
                    " (the other sessions were recorded before the recorder counted them: \"not recorded\" \
                     for those, and they are in no link-back figure)"
                } else {
                    ""
                }
            )),
        }
    }
    let mut table = Table::new(
        "The first steps, and the evidence still missing before each is safe",
        "section 15 (the classifier, the ledgers)",
        &[
            "Step",
            "Freed: its shares of what all candidate steps free, summed over the four resources (d)",
            "Makes worse (d)",
            "Still unproved",
        ],
        "no step: the records give no area a class and no producer a clean clamp record",
    );
    for step in steps.iter().filter(|s| s.candidate()).take(10) {
        table.row(vec![
            Cell::text(&step.what),
            Cell::ratio(Some(step.score)),
            Cell::text(if step.worse.is_empty() { "nothing" } else { &step.worse }),
            Cell::text(&step.unproved),
        ]);
    }
    section.table(table);
    section
}

pub fn memory(data: &Data, memory: &Memory, views: &[CardView; 2]) -> Section {
    let mut section = Section::new("The memory ledger");
    if memory.rows.is_empty() {
        section.absent(
            "No Chunk or HostCopy records in these sessions: the ledger needs a session recorded with \
             VICTORY_RE_MEM=1.",
        );
        return section;
    }
    let reference = &data.inputs.sessions[data.snapshot.session];
    let (budget_name, budget) = ledger::console_budget(data);
    section.text(format!(
        "Taken at frame {} of {}: the frame at whose end the session with the highest peak holds the most \
         bytes (the bytes the title's chunks hold themselves, plus host copies). On the console one budget \
         holds what the PC splits into PC memory and card memory: {} ({}).",
        data.snapshot.frame,
        reference.name,
        budget_name,
        bytes(budget.into())
    ));
    section.text(
        "Stored-once target, by the area's class: classes 1 to 3 once, on the card; class 5 once, in PC memory; \
         class 4 on the card with a read-back window in PC memory (the largest span handed back to it in one \
         frame); mixed and unknown areas, the key 0, host-only objects and areas the card uses only through \
         other areas as today.",
    );
    section.text(
        "Own bytes: the memory a chunk holds itself, counted once. Physical pages hold their size. A virtual \
         allocation holds its size if the title asked for it committed and maps no pages into it; one that is \
         only reserved, or that pages are mapped into, holds none (its range is address space: the bytes it \
         shows are the pages', in their own row). A heap or a resource holds its size if it lies in no other \
         chunk and no pages are mapped into it; inside another chunk it adds nothing (the bytes are that \
         chunk's row). PC memory today is the own bytes plus the host copies in PC memory. The address span \
         is the lengths of the live instances' ranges, summed: instances overlap and nest, so it is not \
         memory and is in no total.",
    );
    section.text(
        "Own bytes are committed or allocated memory, not memory in use: no record says which of a chunk's \
         pages the title touched (a count of resident pages per chunk, sampled from the process's working \
         set, would). Nor do the records say which pages a range shows at a moment (Map records are merged \
         by frame), so a range that is partly committed memory and partly mapped pages counts as mapped, and \
         the target leaves pages where their own row puts them: where the card uses a range, its card copies \
         stay in the target beside the pages, which makes the target an upper bound.",
    );
    // Which places any HostCopy record names: a place none names is either empty or not recorded, and the
    // records cannot say which.
    let mut named = BTreeSet::new();
    for (_, record) in data.records() {
        if let Record::HostCopy { place, .. } = *record {
            named.insert(place as u8);
        }
    }
    let unnamed: Vec<&str> = PLACES
        .iter()
        .filter(|p| !named.contains(&(**p as u8)))
        .map(|p| ledger::place_name(*p))
        .collect();
    if !unnamed.is_empty() {
        let driver = data
            .inputs
            .framelog
            .as_ref()
            .and_then(|log| log.max("vram_used_mb"))
            .map(|mb| {
                format!(
                    " The driver's own figure for the whole process (the framelog's vram_used_mb) reaches {}; \
                     the copies recorded here are {} of it.",
                    bytes(i128::from(mb as u64) << 20),
                    bytes(memory.card_today.into())
                )
            })
            .unwrap_or_default();
        section.text(format!(
            "Card memory today is what the HostCopy records name, and no more. No HostCopy record of these \
             sessions names these places: {}. Either the layer holds nothing there or it does not record what \
             it holds (the hooks record a refresh copy as it is first seen: its CPU side or BAR window, and \
             its card copy). So card memory today, the card views and \"fits\" are a lower bound: what the \
             layer holds on the card outside the recorded places is in none of them.{driver}",
            unnamed.join("; ")
        ));
    }
    let mut table = Table::new(
        "Copies of each byte, by area",
        &format!(
            "Chunk, ChunkEnd, HostCopy; the class from the classifier (Access, View, Map, ReadFault, AccessSample); {}",
            data.sessions()
        ),
        &[
            "Area",
            "Entry",
            "Kind",
            "Size class",
            "Class (d)",
            "Own bytes, committed (d)",
            "Address span of live instances (m)",
            "CPU side (m)",
            "Staging (m)",
            "Snapshots (m)",
            "Read-back buffers (m)",
            "Card copy (m)",
            "BAR window (m)",
            "Host texture (m)",
            "Pool piece (m)",
            "Expanded formats (d)",
            "Targets, own memory (m)",
            "Targets, shared pages (m)",
            "Twins (m)",
            "Upload and scratch (m)",
            "Copies (d)",
            "Stored-once target (d)",
            "Saving, PC memory (d)",
            "Saving, card (d)",
        ],
        "no area holds memory at the reference frame",
    );
    let place = |row: &ledger::MemRow, p: CopyPlace| Cell::bytes(row.held.place[p as usize].into());
    for row in memory.rows.iter().take(MOST_ROWS) {
        let evidence = data.verdict(row.area).map(|v| &v.evidence);
        table.row(vec![
            Cell::text(data.name(row.area)),
            Cell::text(evidence.map_or("-", |e| entry_name(e.entry))),
            evidence.map_or(Cell::text("-"), |e| kind_cell(e.kind)),
            evidence.map_or(Cell::text("-"), |e| Cell::count(e.size_class().into())),
            class_cell(row.class),
            Cell::bytes(row.held.own.into()),
            Cell::bytes(row.held.span.into()),
            place(row, CopyPlace::CpuSide),
            place(row, CopyPlace::Staging),
            place(row, CopyPlace::Snapshot),
            place(row, CopyPlace::ReadBackBuffer),
            place(row, CopyPlace::CardCopy),
            place(row, CopyPlace::BarWindow),
            place(row, CopyPlace::HostTexture),
            place(row, CopyPlace::PoolPiece),
            Cell::bytes(row.held.expanded.into()),
            place(row, CopyPlace::TargetOwnMemory),
            place(row, CopyPlace::TargetSharedPages),
            place(row, CopyPlace::Twin),
            place(row, CopyPlace::UploadScratch),
            Cell::ratio(row.copies()),
            Cell::text(row.target_place()),
            Cell::bytes(i128::from(row.pc_today) - i128::from(row.pc_target)),
            Cell::bytes(i128::from(row.card_today) - i128::from(row.card_target)),
        ]);
    }
    section.table(table);
    if memory.rows.len() > MOST_ROWS {
        let rest = &memory.rows[MOST_ROWS..];
        section.text(format!(
            "{} further areas are not listed; they hold {} in PC memory and {} on the card, and are in the totals.",
            rest.len(),
            bytes(rest.iter().map(|r| i128::from(r.pc_today)).sum()),
            bytes(rest.iter().map(|r| i128::from(r.card_today)).sum())
        ));
    }
    let mut totals = Table::new(
        "Totals, against the console's budget line",
        "the table above; the budget line is a public figure (a constant in victory-re, with its sources)",
        &[
            "Memory",
            "Today",
            "Stored-once target (d)",
            "Saving (d)",
            "Budget line",
            "Today against it (d)",
            "Target against it (d)",
        ],
        "",
    );
    let both = (
        memory.pc_today + memory.card_today,
        memory.pc_target + memory.card_target,
    );
    for (name, today, target, basis) in [
        (
            "PC memory: own bytes and copies",
            memory.pc_today,
            memory.pc_target,
            Basis::Derived,
        ),
        (
            "Card memory",
            memory.card_today,
            memory.card_target,
            Basis::Measured,
        ),
        (
            "Both (the console's one budget)",
            both.0,
            both.1,
            Basis::Derived,
        ),
    ] {
        let against = |held: u64| {
            let over = i128::from(held) - i128::from(budget);
            let text = if over > 0 {
                format!("{} over", bytes(over))
            } else {
                format!("{} under", bytes(-over))
            };
            Cell {
                text,
                sort: Some(over as f64),
                basis: None,
            }
        };
        totals.row(vec![
            Cell::text(name),
            Cell::bytes(today.into()).on(basis),
            Cell::bytes(target.into()),
            Cell::bytes(i128::from(today) - i128::from(target)),
            Cell::bytes(budget.into()),
            against(today),
            against(target),
        ]);
    }
    section.table(totals);
    // What of the target is today's figure carried over, for want of a placement.
    let kept = |held: &dyn Fn(&ledger::MemRow) -> u64| -> u64 {
        memory
            .rows
            .iter()
            .filter(|r| {
                r.through || matches!(r.class, Class::Mixed | Class::Unknown) || r.area.is_none()
            })
            .map(held)
            .sum()
    };
    section.text(format!(
        "Of the stored-once target, {} of PC memory and {} of card memory are today's figures carried over: \
         areas with no placement (mixed and unknown areas, the key 0, host-only objects, areas the card uses \
         only through others). They are not stored once yet; a class for them would lower the target.",
        bytes(kept(&|r| r.pc_target).into()),
        bytes(kept(&|r| r.card_target).into())
    ));
    let mut cards = Table::new(
        "Two cards",
        "HostCopy (card places); budgets: the framelog's vram_budget_mb where a framelog was given, else the card's nominal size",
        &[
            "View",
            "Budget",
            "Card memory today (m)",
            "Fits today (d)",
            "Stored-once target (d)",
            "Fits at the target (d)",
            "Held without the card being seen to use it (d)",
        ],
        "",
    );
    for view in views {
        let fits = |held: u64| {
            let over = i128::from(held) - i128::from(view.budget);
            Cell::text(if over > 0 {
                format!("no: {} over", bytes(over))
            } else {
                format!("yes: {} to spare", bytes(-over))
            })
        };
        cards.row(vec![
            Cell::text(view.name),
            Cell::bytes(view.budget.into()).on(if view.measured {
                Basis::Measured
            } else {
                Basis::Derived
            }),
            Cell::bytes(view.today.into()),
            fits(view.today),
            Cell::bytes(view.target.into()),
            fits(view.target),
            Cell::bytes(view.unused().into()),
        ]);
    }
    section.table(cards);
    for view in views {
        let order = if view.name == ledger::CARD_VIEWS[1].0 {
            "what holds card memory without the card using it first (class 5, and card copies with no card read)"
        } else {
            "largest first"
        };
        let mut table = Table::new(
            &format!("What holds card memory today, {}: {order}", view.name),
            "HostCopy (card places), Access and View (whether the card uses the area)",
            &[
                "Area",
                "Class (d)",
                "Card memory (m)",
                "The card was seen to use it (d)",
                "Fits (d)",
            ],
            "nothing holds card memory at the reference frame",
        );
        for holder in view.holders.iter().take(50) {
            table.row(vec![
                Cell::text(data.name(holder.area)),
                class_cell(holder.class),
                Cell::bytes(holder.card.into()),
                yes_no(holder.used),
                yes_no(holder.fits),
            ]);
        }
        section.table(table);
    }
    section.text(
        "Fits: room is given first to what the card uses, largest first, then to the rest; an area that does \
         not fit is what would have to leave the card, or shrink, on that card.",
    );
    section
}

/// How a profiler frame's module is counted.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Module {
    Ours,
    System,
    Other,
}

fn module_of(frame: &str) -> Module {
    const SYSTEM: [&str; 22] = [
        "ntdll",
        "kernel",
        "win32u",
        "user32",
        "gdi32",
        "wine",
        "vkd3d",
        "d3d1",
        "dxgi",
        "nv",
        "ucrtbase",
        "msvc",
        "vcruntime",
        "combase",
        "ole",
        "advapi32",
        "sechost",
        "rpcrt4",
        "ws2_32",
        "libvkd3d",
        "dxcore",
        "?",
    ];
    let module = frame.split('+').next().unwrap_or("").to_ascii_lowercase();
    if module.starts_with("victory") {
        Module::Ours
    } else if SYSTEM.iter().any(|s| module.starts_with(s)) {
        Module::System
    } else {
        Module::Other
    }
}

pub fn processor(data: &Data, processor: &Processor, steps: &[Step]) -> Section {
    let mut section = Section::new("The processor ledger");
    let frames = data.per_frame();
    let mut threads = Table::new(
        "Title against layer, by thread group",
        "Thread records (the sampler's side file, from /proc/<pid>/task/*/stat and schedstat)",
        &[
            "Thread group",
            "Processor time a frame (m)",
            "Run-queue wait a frame (m)",
            "Frames spanned (m)",
        ],
        "no Thread records: give the thread sampler's side file (--threads)",
    );
    for (&group, &(cpu, wait, spanned)) in &processor.threads {
        let n = spanned.max(1) as f64;
        threads.row(vec![
            Cell::text(ledger::group_name(group)),
            Cell::ms(cpu as f64 / n),
            Cell::ms(wait as f64 / n),
            Cell::count(spanned),
        ]);
    }
    section.table(threads);
    let mut shares = Table::new(
        "Where the sampled threads' time is",
        "the sampling profiler's stacks (VICTORY_PROFILE), counted by the module of the innermost frame",
        &["Innermost frame in", "Samples (m)", "Share (d)"],
        "no profile was given (--profile): the share of title threads' samples in title code, in our code and in the kernel and Wine is not known",
    );
    if let Some(profile) = &data.inputs.profile {
        let mut by: BTreeMap<Module, u64> = BTreeMap::new();
        for (_, count, frames) in &profile.stacks {
            *by.entry(frames.first().map_or(Module::System, |f| module_of(f)))
                .or_default() += count;
        }
        let all: u64 = by.values().sum();
        for (module, name) in [
            (
                Module::Other,
                "the title's code (and modules that are neither ours nor the system's)",
            ),
            (Module::Ours, "our code"),
            (Module::System, "the kernel, Wine and system libraries"),
        ] {
            let n = by.get(&module).copied().unwrap_or(0);
            if all > 0 {
                shares.row(vec![
                    Cell::text(name),
                    Cell::count(n),
                    Cell::ratio(Some(n as f64 / all as f64)),
                ]);
            }
        }
    }
    section.table(shares);
    let mut mechanisms = Table::new(
        "Our layer by mechanism",
        &format!(
            "Access time fields over the {}; the framelog's split where a framelog was given",
            data.per_words()
        ),
        &[
            "Mechanism",
            "Time a frame",
            "Share of the recorded mechanisms (d)",
            "Removed by the recommended placements, a frame (d)",
            "From",
        ],
        "no Access records and no framelog: the layer's time by mechanism is not known",
    );
    if processor.total() > 0 {
        for (i, name) in MECHANISMS.iter().enumerate() {
            let discovery = if i < 2 { " (discovery)" } else { "" };
            mechanisms.row(vec![
                Cell::text(format!("{name}{discovery}")),
                Cell::ms(processor.mechanisms[i] as f64 / frames).on(Basis::Measured),
                Cell::ratio(Some(
                    processor.mechanisms[i] as f64 / processor.total() as f64,
                )),
                Cell::ms(processor.removable[i] as f64 / frames),
                Cell::text("Access"),
            ]);
        }
    }
    if let Some(log) = &data.inputs.framelog {
        for (column, what) in [
            ("ask_ms", "asking, as the framelog splits it"),
            ("refresh_ms", "refresh copies, as the framelog splits it"),
            ("card_copies_ms", "card copies"),
            ("heaps_ms", "descriptor mirroring"),
            ("thin_ms", "list translation"),
            ("texture_ms", "texture detile and hashing"),
        ] {
            if let Some(mean) = log.a_frame(column) {
                mechanisms.row(vec![
                    Cell::text(what),
                    Cell {
                        text: format!("{mean:.3} ms a frame"),
                        sort: Some(mean * 1e6),
                        basis: Some(Basis::Measured),
                    },
                    Cell::text("-"),
                    Cell::text("-"),
                    Cell::text(format!(
                        "framelog column {column} (per frame in each window): {}",
                        log.frame_rows_words()
                    )),
                ]);
            }
        }
    }
    section.table(mechanisms);
    section.text(
        "Not recorded by any record or framelog column: storage decompression. Descriptor mirroring, list \
         translation and texture work appear only with a framelog. A framelog is one run's: its frames are \
         not the sessions' frames, and its columns are the meter's, per frame over each window of about a \
         second.",
    );
    let mut areas = Table::new(
        "Our layer by memory area",
        &format!(
            "Access, summed by the chunk's key over the {}",
            data.per_words()
        ),
        &[
            "Area",
            "Class (d)",
            "Asking a frame (m)",
            "Guarding a frame (m)",
            "Refresh copies a frame (m)",
            "Sends a frame (m)",
            "Snapshots and compares a frame (m)",
            "Fetches and landing a frame (m)",
            "All a frame (d)",
            "Bytes asked a frame (m)",
            "Bytes moved a frame (m)",
            "Asked over moved (d)",
        ],
        "no Access record carries a time",
    );
    let spent = |key: &ContextKey| data.amount(*key).nanos.iter().sum::<u64>();
    let mut ranked: Vec<(&ContextKey, &crate::classify::Verdict)> = data
        .verdicts
        .keys
        .iter()
        .filter(|(k, _)| spent(k) > 0)
        .collect();
    ranked.sort_by_key(|(k, _)| (std::cmp::Reverse(spent(k)), **k));
    for (key, v) in ranked.into_iter().take(MOST_ROWS) {
        let e = data.amount(*key);
        let moved = e.gpu_read_copied + e.sent;
        let mut row = vec![Cell::text(data.name(Some(*key))), class_cell(v.class)];
        row.extend(e.nanos.iter().map(|&ns| Cell::ms(ns as f64 / frames)));
        row.push(Cell::ms(e.nanos.iter().sum::<u64>() as f64 / frames));
        row.push(Cell::bytes((e.gpu_read_asked as f64 / frames) as i128));
        row.push(Cell::bytes((moved as f64 / frames) as i128));
        row.push(Cell::ratio(
            (moved > 0).then(|| e.gpu_read_asked as f64 / moved as f64),
        ));
        areas.row(row);
    }
    section.table(areas);
    let mut removes = Table::new(
        "What each recommendation removes",
        "the two tables above and the classifier: the mechanism time, per area, that stops existing under that placement",
        &[
            "Step",
            "Asking a frame (d)",
            "Guarding a frame (d)",
            "Refresh copies a frame (d)",
            "Sends a frame (d)",
            "Snapshots and compares a frame (d)",
            "Fetches and landing a frame (d)",
            "All a frame (d)",
        ],
        "no step removes recorded mechanism time",
    );
    for step in steps
        .iter()
        .filter(|s| s.candidate() && s.nanos.iter().sum::<u64>() > 0)
        .take(MOST_ROWS)
    {
        let mut row = vec![Cell::text(&step.what)];
        row.extend(step.nanos.iter().map(|&ns| Cell::ms(ns as f64 / frames)));
        row.push(Cell::ms(step.nanos.iter().sum::<u64>() as f64 / frames));
        removes.row(row);
    }
    section.table(removes);
    if processor.total() > 0 {
        section.text(format!(
            "The floor: the title's own work, the translation of its list calls, and the writes it really \
             makes. Of the {} a frame the recorded mechanisms take, the recommended placements remove {}; {} \
             stays.",
            ms(processor.total() as f64 / frames),
            ms(processor.removable_total() as f64 / frames),
            ms((processor.total() - processor.removable_total()) as f64 / frames)
        ));
    } else {
        section.text("The floor: the title's own work, the translation of its list calls, and the writes it really makes.");
    }
    section
}

pub fn gpu(data: &Data, gpu: &Gpu) -> Section {
    let mut section = Section::new("The GPU ledger");
    let frames = gpu.frames.max(1) as f64;
    let mut asked = Table::new(
        "What the title asked for, by pass",
        &format!(
            "Command and Barrier (origin title), Pass, CommandTime; {} recorded frames",
            gpu.frames
        ),
        &[
            "Pass",
            "Recorded frames it is in (m)",
            "Draws a frame (m)",
            "Dispatches a frame (m)",
            "Copies a frame (m)",
            "Clears and resolves a frame (m)",
            "Its own barriers a frame (m)",
            "Card time a frame",
        ],
        "no Command records: a session recorded with VICTORY_RE_FRAME=1 gives them",
    );
    let pass_name = |name: u64| {
        if name == 0 {
            "(outside every pass)".to_owned()
        } else {
            format!("{name:016x}")
        }
    };
    for (name, p) in &gpu.passes {
        if p.draws + p.dispatches + p.copies + p.other + p.title_barriers == 0 {
            continue;
        }
        let n = p.frames.max(1) as f64;
        let a_frame = |count: u64| Cell {
            text: format!("{:.1}", count as f64 / n),
            sort: Some(count as f64 / n),
            basis: None,
        };
        asked.row(vec![
            Cell::text(pass_name(*name)),
            Cell::count(p.frames),
            a_frame(p.draws),
            a_frame(p.dispatches),
            a_frame(p.copies),
            a_frame(p.other),
            a_frame(p.title_barriers),
            if p.timed > 0 {
                Cell::ms(p.card_nanos as f64 / n).on(Basis::Measured)
            } else {
                Cell::text("not timed (no VICTORY_GPU_TIMING run)")
            },
        ]);
    }
    section.table(asked);
    let mut added = Table::new(
        "What we added",
        &format!(
            "OwnWork ({} frames with any), Barrier and Command (origin ours; {} recorded frames)",
            gpu.own_frames, gpu.frames
        ),
        &[
            "Our work",
            "Records (m)",
            "Pieces (m)",
            "Pieces a frame (d)",
            "Bytes (m)",
            "Card time",
            "How it can go",
        ],
        "no OwnWork records and no barrier or command of ours: a session recorded with VICTORY_RE_FRAME=1 gives them",
    );
    let own_frames = gpu.own_frames.max(1) as f64;
    let hazards = data.inputs.hazards.as_ref();
    let redundant: u64 = hazards.map_or(0, |h| {
        h.passes.iter().map(|p| u64::from(p.ours_redundant)).sum()
    });
    let sends = ledger::placed_share_of_sends(data);
    let producers = ledger::producers(data);
    let clean = producers
        .values()
        .filter(|p| p.known > 0 && p.changed == 0)
        .count();
    for (&kind, &(records, pieces, size, nanos, timed)) in &gpu.own {
        let (name, how) = ledger::own_work(kind);
        let evidence = match kind {
            1 => format!(
                "{how}: {clean} of {} producer programs (section 12)",
                producers.len()
            ),
            2 | 3 | 5 => match sends {
                Some(share) => format!(
                    "{how}: {:.0}% of sent bytes belong to such areas",
                    share * 100.0
                ),
                None => format!("{how}: no Access record says which areas are sent"),
            },
            8 | 9 => match hazards {
                Some(_) => format!("{how}: {redundant} of ours judged redundant"),
                None => format!("{how}: not judged in this report (victory re hazards)"),
            },
            _ => how.to_owned(),
        };
        added.row(vec![
            Cell::text(name),
            Cell::count(records),
            Cell::count(pieces),
            Cell {
                text: format!("{:.1}", pieces as f64 / own_frames),
                sort: Some(pieces as f64 / own_frames),
                basis: None,
            },
            Cell::bytes(size.into()),
            if timed > 0 {
                Cell::ms(nanos as f64).on(Basis::Measured)
            } else {
                Cell::text("not timed")
            },
            Cell::text(evidence),
        ]);
    }
    let barrier_names = [
        "transitions of ours",
        "UAV barriers of ours",
        "aliasing barriers of ours",
        "full waits of ours",
    ];
    for (&kind, &count) in &gpu.our_barriers {
        added.row(vec![
            Cell::text(format!(
                "{} (Barrier records)",
                barrier_names.get(usize::from(kind)).copied().unwrap_or("?")
            )),
            Cell::count(count),
            Cell::count(count),
            Cell {
                text: format!("{:.1}", count as f64 / frames),
                sort: Some(count as f64 / frames),
                basis: None,
            },
            Cell::text("-"),
            Cell::text("not timed"),
            Cell::text(match hazards {
                Some(_) => "by the hazard verdicts (section 11)".to_owned(),
                None => "by the hazard verdicts: not judged in this report (victory re hazards)"
                    .to_owned(),
            }),
        ]);
    }
    let our_commands: u64 = gpu.passes.iter().map(|(_, p)| p.ours).sum();
    if our_commands > 0 {
        added.row(vec![
            Cell::text("commands of ours (Command records)"),
            Cell::count(our_commands),
            Cell::count(our_commands),
            Cell {
                text: format!("{:.1}", our_commands as f64 / frames),
                sort: Some(our_commands as f64 / frames),
                basis: None,
            },
            Cell::text("-"),
            Cell::text("see the kinds above"),
            Cell::text("with the work they belong to"),
        ]);
    }
    section.table(added);
    section.text(
        "Which of ours can go is the last column: by a placement (sends, compares and alias copies for areas \
         of classes 1 to 3), by the hazard verdicts (redundant waits and transitions), by producer evidence \
         (clamps), by assets arriving on time (stand-ins). Prelude uploads are the floor.",
    );
    section
}

fn coverage(data: &Data) -> Section {
    let mut section = Section::new("1. Sessions and coverage");
    let mut table = Table::new(
        "The sessions this report rests on",
        "each file's header and Frame records; session.toml beside it for the spot and scene",
        &[
            "Session",
            "Build",
            "Console profile",
            "Build kind",
            "Spot",
            "Scene",
            "Frames (m)",
            "Load / play / cutscene (d)",
            "Records (m)",
            "Dropped by a full queue (m)",
            "Skipped (unknown to this reader) (m)",
            "Cut-short tail (m)",
        ],
        "no session was given",
    );
    for session in &data.inputs.sessions {
        let file = &session.file;
        let mut phases = [0u64; 3];
        for record in &file.records {
            if let Record::Frame { phase, draws, .. } = *record {
                phases[session.phase(phase, draws) as usize] += 1;
            }
        }
        let h = &file.header;
        let build = if h.build == [0; 16] {
            "not recorded".to_owned()
        } else {
            h.build_hex()
        };
        let mut kind = vec![if h.flags & crate::format::FLAG_DIAGNOSTICS != 0 {
            "diagnostics"
        } else {
            "not marked diagnostics"
        }];
        if h.flags & crate::format::FLAG_WINE != 0 {
            kind.push("Wine");
        }
        let or_dash = |s: &str| {
            if s.is_empty() {
                "-".to_owned()
            } else {
                s.to_owned()
            }
        };
        table.row(vec![
            Cell::text(&session.name),
            Cell::text(build),
            Cell::text(if h.profile == crate::format::PROFILE_SERIES_S {
                "smaller console"
            } else {
                "larger console"
            }),
            Cell::text(kind.join(", ")),
            Cell::text(or_dash(&session.spot)),
            Cell::text(or_dash(&session.scene)),
            Cell::count(phases.iter().sum()),
            Cell::text(format!(
                "{} / {} / {}",
                phases[Phase::Load as usize],
                phases[Phase::Play as usize],
                phases[Phase::Cutscene as usize]
            )),
            Cell::count(file.records.len() as u64),
            Cell::count(file.dropped()),
            Cell::count(file.skipped),
            if file.truncated == 0 {
                Cell::text("none")
            } else {
                Cell::bytes(file.truncated.into())
            },
        ]);
    }
    section.table(table);
    let keyed = data
        .verdicts
        .keys
        .iter()
        .filter(|(k, v)| k.0 != 0 && v.evidence.instances > 0);
    let (mut all, mut everywhere) = (0, 0);
    for (_, v) in keyed {
        all += 1;
        everywhere += usize::from(v.evidence.sessions as usize == data.inputs.sessions.len());
    }
    let builds: BTreeSet<[u8; 16]> = data
        .inputs
        .sessions
        .iter()
        .map(|s| s.file.header.build)
        .collect();
    section.text(format!(
        "{all} keys were seen; {everywhere} of them in every session. A key is trusted by default when it is \
         seen in each of at least four sessions covering two world spots, one interior, one cutscene and one \
         loading transition.{}",
        if builds.len() > 1 { " The sessions are of different builds: keys are offsets of one build, so they do not compare across these." } else { "" }
    ));
    section
}

fn memory_map(data: &Data) -> Section {
    let mut section = Section::new("2. The memory map");
    #[derive(Default)]
    struct Area {
        lifetimes: Vec<u64>,
        live: u64,
        own: u64,
        mapped: u64,
        inside: u64,
        combined: u64,
        desc: BTreeMap<(u8, u16), u64>,
        chains: BTreeSet<Vec<u32>>,
    }
    let mut areas: BTreeMap<ContextKey, Area> = BTreeMap::new();
    for chunks in &data.chunks {
        for chunk in chunks.values() {
            let area = areas.entry(chunk.key).or_default();
            match chunk.end {
                Some(end) => area
                    .lifetimes
                    .push(u64::from(end.saturating_sub(chunk.frame))),
                None => area.live += 1,
            }
            area.own += chunk.own;
            area.mapped += u64::from(chunk.mapped);
            area.inside += u64::from(chunk.parent != 0);
            area.combined += u64::from(chunk.protection & super::data::WRITE_COMBINED != 0);
            area.chains
                .insert(chunk.chain[..usize::from(chunk.chain_len.min(6))].to_vec());
        }
    }
    for (s, record) in data.records() {
        if let Record::ResourceDesc {
            chunk,
            dimension,
            format,
            ..
        } = *record
            && let Some(key) = data.key_of(s, chunk.0)
        {
            *areas
                .entry(key)
                .or_default()
                .desc
                .entry((dimension, format))
                .or_default() += 1;
        }
    }
    let mut table = Table::new(
        "Every area",
        &format!("Chunk, ChunkEnd, Map, ResourceDesc; {}", data.sessions()),
        &[
            "Area",
            "Who allocates it (entry)",
            "Kind",
            "Size class",
            "Instances (m)",
            "Address span, all instances (m)",
            "Own bytes, all instances (d)",
            "Largest instance (m)",
            "Median lifetime, frames (m)",
            "Never ended (m)",
            "Inside another chunk (m)",
            "Ranges pages are mapped into (m)",
            "Asked write-combined (m)",
            "Remaps after creation (m)",
            "Most common resource (dimension, format)",
        ],
        "no Chunk records: a session recorded with VICTORY_RE_MEM=1 gives them",
    );
    let mut ranked: Vec<_> = data
        .verdicts
        .keys
        .iter()
        .filter(|(_, v)| v.evidence.instances > 0)
        .collect();
    ranked.sort_by_key(|(k, v)| (std::cmp::Reverse(v.evidence.bytes), **k));
    for (key, v) in ranked.iter().take(MOST_ROWS) {
        let e = &v.evidence;
        let area = areas.entry(**key).or_default();
        area.lifetimes.sort_unstable();
        let desc = area
            .desc
            .iter()
            .max_by_key(|(d, n)| (**n, std::cmp::Reverse(**d)));
        table.row(vec![
            Cell::text(data.name(Some(**key))),
            Cell::text(entry_name(e.entry)),
            kind_cell(e.kind),
            Cell::count(e.size_class().into()),
            Cell::count(e.instances.into()),
            Cell::bytes(e.bytes.into()),
            Cell::bytes(area.own.into()),
            Cell::bytes(e.max_size.into()),
            if area.lifetimes.is_empty() {
                Cell::text("-")
            } else {
                Cell::count(percentile(&area.lifetimes, 50.0))
            },
            Cell::count(area.live),
            Cell::count(area.inside),
            Cell::count(area.mapped),
            Cell::count(area.combined),
            Cell::count(e.remaps),
            Cell::text(desc.map_or("-".to_owned(), |((dimension, format), _)| {
                format!("{dimension}, {format}")
            })),
        ]);
    }
    section.table(table);
    section.text(
        "The address span is the lengths of every instance's range over every session, summed: instances of \
         one key overlap in time and in address, lie inside other chunks and show pages that are other \
         chunks', so it is not memory. Own bytes are what the instances hold themselves (the memory ledger \
         says how they are counted), also summed over every instance and session: a size of the allocations \
         made, not of what is held at one time. An instance pages are mapped into (or into a chunk inside \
         it) is a range that shows pages: it holds none of its own.",
    );
    // The keys made from what an area is.
    let mut what = Table::new(
        "Areas keyed by what they are",
        "Chunk, ResourceDesc (the allocation type, flags and protection of a virtual allocation; the dimension, \
         format and flags of a resource the layer made for a placed view; the outermost chunk each lies in)",
        &[
            "Area",
            "Keyed by",
            "The key its chunks shared before",
            "Lies in (the outermost chunk's area)",
            "Instances (m)",
            "Class (d)",
        ],
        "no chunk is keyed by what it is: every key is the hash of a chain of title offsets alone",
    );
    let mut keyed: Vec<_> = data.parts.iter().collect();
    keyed.sort_by_key(|(key, part)| {
        let instances = data.verdict(Some(**key)).map_or(0, |v| v.evidence.instances);
        (part.before(), std::cmp::Reverse(instances), **key)
    });
    for (key, part) in keyed.iter().take(MOST_ROWS) {
        let (by, within) = match **part {
            Part::Described { within, .. } => (
                "what the title's view says the resource is; made by the layer at the view's first use, on \
                 no allocation call of the title's",
                Some(within),
            ),
            Part::Shaped { .. } => ("the chain of title offsets and what the title asked for", None),
            Part::Mapped { within, .. } => ("where it maps and whose pages", Some(within)),
        };
        let before = part.before();
        what.row(vec![
            Cell::text(data.name(Some(**key))),
            Cell::text(by),
            Cell::text(if before.0 == 0 {
                "0000000000000000 (no title frame)".to_owned()
            } else {
                format!("{:016x}", before.0)
            }),
            Cell::text(match within {
                Some(ContextKey(0)) => "no chunk".to_owned(),
                Some(within) => data.name(Some(within)),
                None => "-".to_owned(),
            }),
            Cell::count(data.verdict(Some(**key)).map_or(0, |v| v.evidence.instances.into())),
            class_cell(data.class(Some(**key))),
        ]);
    }
    section.table(what);
    section.text(
        "A chain of title offsets names an allocation call. Where it cannot tell uses apart, the key is made \
         from what the area is instead, so each use is an area with a class of its own. A resource the layer \
         makes for a view the title placed at an address has no allocation call (the layer makes it at the \
         view's first use): it is keyed by its dimension, format and flags and by the area of the outermost \
         chunk its address lies in. A virtual allocation is keyed by its chain and by the allocation type, \
         flags and page protection the title asked for: one call site that reserves ranges and commits blocks \
         is one area for each. In a recording made before the recorder ended them, a resource of the layer's \
         is never ended: it goes on naming its address after the title has put other memory there, and the \
         time of buffer mechanisms (asking, guarding, refresh copies) counted for it is of refreshes of \
         buffer copies whose span covers its bytes.",
    );
    // How many distinct full chains share each key's chain cut to depths 1 to 5.
    let full: BTreeSet<(u16, Vec<u32>, ContextKey)> = data
        .verdicts
        .keys
        .iter()
        .filter_map(|(k, v)| {
            let chains = &areas.get(k)?.chains;
            (chains.len() == 1).then(|| {
                (
                    v.evidence.entry,
                    chains.first().cloned().unwrap_or_default(),
                    *k,
                )
            })
        })
        .filter(|(_, chain, _)| !chain.is_empty())
        .collect();
    let mut depths = Table::new(
        "How deep a chain a key needs",
        "Chunk (the chain of title offsets behind each key, at the run's VICTORY_RE_CHAIN_DEPTH)",
        &[
            "Area",
            "Chain length (m)",
            "Keys sharing its chain cut to depth 1 (d)",
            "Depth 2 (d)",
            "Depth 3 (d)",
            "Depth 4 (d)",
            "Depth 5 (d)",
            "Shallowest depth that still separates it (d)",
        ],
        "no chunk carries a chain (key 0 only, or no Chunk records)",
    );
    for (entry, chain, key) in full.iter().take(MOST_ROWS) {
        let sharing = |depth: usize| {
            let cut = &chain[..depth.min(chain.len())];
            full.iter()
                .filter(|(e, c, _)| e == entry && c.len() >= cut.len() && c[..cut.len()] == *cut)
                .count() as u64
        };
        let shallowest = (1..=chain.len())
            .find(|&d| sharing(d) == 1)
            .unwrap_or(chain.len());
        let mut row = vec![
            Cell::text(data.name(Some(*key))),
            Cell::count(chain.len() as u64),
        ];
        row.extend((1..=5).map(|d| Cell::count(sharing(d))));
        row.push(Cell::count(shallowest as u64));
        depths.row(row);
    }
    section.table(depths);
    section
}

fn classes(data: &Data) -> Section {
    let mut section = Section::new("3. What should live on the card");
    let mut table = Table::new(
        "Each area's class",
        &format!(
            "the classifier over Chunk, View, Access, Map, ReadFault, AccessSample; {}",
            data.sessions()
        ),
        &[
            "Area",
            "Class (d)",
            "What decided it (m)",
            "What would have to be true for a stronger class",
            "Sessions that hold it (m)",
            "Sessions agree alone (d)",
        ],
        "no Chunk records: nothing to classify",
    );
    let mut ranked: Vec<_> = data
        .verdicts
        .keys
        .iter()
        .filter(|(_, v)| v.evidence.instances > 0)
        .collect();
    ranked.sort_by_key(|(k, v)| (v.class, std::cmp::Reverse(v.evidence.bytes), **k));
    for (key, v) in ranked.into_iter().take(MOST_ROWS) {
        table.row(vec![
            Cell::text(data.name(Some(*key))),
            class_cell(v.class),
            Cell::text(if v.class == Class::NotReadByCard && data.through.contains(key) {
                format!(
                    "{}; but the card uses it through other areas (areas inside its chunks, or ranges that \
                     show its pages), which is where the layer records the access: no placement follows \
                     from this class",
                    v.evidence.reason()
                )
            } else {
                v.evidence.reason()
            }),
            Cell::text(v.evidence.stronger_if()),
            Cell::count(v.evidence.sessions.into()),
            yes_no(v.agree()),
        ]);
    }
    section.table(table);
    if !data.any(|r| matches!(r, Record::ReadFault { .. } | Record::AccessSample { .. })) {
        section.absent(
            "No ReadFault and no AccessSample records: nothing here has seen the processor read. Classes 1 to \
             3 rest on that absence until a read-watch session (VICTORY_RE_READ) or a perf mem join covers \
             the key.",
        );
    }
    // Keys a read-watch session gave back: our own layer (or the system) reads their memory, so the watch
    // could not tell the title's reads from ours.
    let mut unconfirmed: BTreeMap<ContextKey, (u64, BTreeSet<usize>, u32)> = BTreeMap::new();
    for (s, record) in data.records() {
        if let Record::ReadUnconfirmed { key, frame, .. } = *record {
            let u = unconfirmed.entry(key).or_insert((0, BTreeSet::new(), frame));
            u.0 += 1;
            u.1.insert(s);
            u.2 = u.2.min(frame);
        }
    }
    let mut table = Table::new(
        "Keys the read watch could not confirm",
        "ReadUnconfirmed (a read-watch session, VICTORY_RE_READ): code outside the title's image touched the \
         key's memory, so its chunk was given back unwatched",
        &[
            "Area",
            "Class (d)",
            "Chunks given back (m)",
            "Sessions (m)",
            "First frame (m)",
            "What that leaves open",
        ],
        "no ReadUnconfirmed record: no read-watch session gave a key back (or none of these sessions ran one)",
    );
    for (key, (chunks, sessions, frame)) in unconfirmed {
        let class = data.verdicts.class(key);
        table.row(vec![
            Cell::text(data.name(Some(key))),
            class_cell(class),
            Cell::count(chunks),
            Cell::count(sessions.len() as u64),
            Cell::count(frame.into()),
            Cell::text(match class {
                Class::CardOnly | Class::CpuWritesCardReads | Class::CpuWritesCardReadsRemapped => {
                    "its class rests on no processor read being seen, and the watch did not look: a session \
                     with VICTORY_RE_READ_FORCE=1 on this key, or a perf mem join, confirms it"
                }
                _ => "who of the title reads it: VICTORY_RE_READ_FORCE=1 on this key watches it all the same",
            }),
        ]);
    }
    section.table(table);
    section
}

fn card_could_do(data: &Data) -> Section {
    let mut section = Section::new("4. What the card could do that the processor does now");
    let frames = data.per_frame();
    if let Some(counted) = &data.link_back {
        section.text(format!(
            "Copied from the card's memory into PC memory over the link: {} a frame (m), over the {} frames \
             of the sessions whose recorder counted it ({} of them; ReadBack records of the kind link back). \
             The card-side alternative: a deferred read-back (class 4), only when the title reads.",
            bytes((counted.total as f64 / counted.frames.max(1) as f64) as i128),
            counted.frames,
            counted.sessions
        ));
    }
    let mut sums = [0u64; 5];
    let (mut span_card, mut landed_pc) = (0u64, 0u64);
    for key in data.verdicts.keys.keys() {
        let e = data.amount(*key);
        sums[0] += e.gpu_read_copied;
        sums[1] += e.sent;
        span_card += e.fetched;
        landed_pc += e.landed;
    }
    let mut clamps = 0u64;
    for (s, record) in data.records() {
        match *record {
            Record::Texture {
                event: TextureEvent::Detiled,
                frame,
                bytes,
                ..
            } if data.in_world(s, frame) => sums[3] += u64::from(bytes),
            Record::OwnWork {
                kind: crate::OwnWorkKind::Compare,
                frame,
                bytes,
                ..
            } if data.in_world(s, frame) => sums[4] += u64::from(bytes),
            Record::OwnWork {
                kind: crate::OwnWorkKind::ClampPass,
                frame,
                count,
                ..
            } if data.in_world(s, frame) => clamps += u64::from(count),
            _ => {}
        }
    }
    let mut table = Table::new(
        "Bytes the processor handles a frame, by mechanism",
        &format!(
            "Access, Texture (detiled), OwnWork (compares, clamps) over the {}",
            data.per_words()
        ),
        &[
            "Mechanism",
            "Bytes a frame (m)",
            "The card-side alternative in the tree",
        ],
        "no Access, Texture or OwnWork records",
    );
    let rows = [
        (
            "copied from title memory into our CPU-side copies (refresh)",
            sums[0],
            "none yet: a placement (classes 1 to 3) removes the copy",
        ),
        (
            "sent to card copies",
            sums[1],
            "none yet: a placement writes them into card memory once",
        ),
        (
            "handed back from copies in the card's memory: the declared span the card compares (not link \
             bytes: only the pieces it flags are fetched, and no record counts them)",
            span_card,
            "a deferred read-back (class 4): only when the title reads",
        ),
        (
            "landed from copies in PC memory: the declared span looked through (a relay landing), or the \
             bytes that differed (a landing in step)",
            landed_pc,
            "a deferred read-back (class 4): only when the title reads",
        ),
        (
            "detiled on the processor",
            sums[3],
            "VICTORY_GPU_DETILE: the detile runs as dispatches on the card",
        ),
        (
            "compared against snapshots",
            sums[4],
            "none yet: a placement removes the compare",
        ),
    ];
    for (what, total, alternative) in rows {
        if total > 0 {
            table.row(vec![
                Cell::text(what),
                Cell::bytes((total as f64 / frames) as i128),
                Cell::text(alternative),
            ]);
        }
    }
    if clamps > 0 {
        table.row(vec![
            Cell::text("indirect arguments clamped (passes, not bytes)"),
            Cell {
                text: format!("{:.1} passes", clamps as f64 / frames),
                sort: Some(clamps as f64 / frames),
                basis: None,
            },
            Cell::text(
                "the clamp is already a card pass; producer evidence removes it (section 12)",
            ),
        ]);
    }
    section.table(table);
    if let Some(log) = &data.inputs.framelog
        && let Some(texture) = log.a_frame("texture_ms")
    {
        section.text(format!("The framelog's texture_ms (detile and hashing) is {texture:.3} ms a frame: {}.", log.frame_rows_words()));
    } else {
        section.text(
            "Hashing is not in any record; with a framelog its texture_ms column carries it.",
        );
    }
    section
}

fn load_by_area(data: &Data) -> Section {
    let mut section = Section::new("5. Processor load by area");
    let frames = data.per_frame();
    let mut table = Table::new(
        "Discovery against bytes moved, by area",
        &format!(
            "Access over the {}; ranked by discovery time per byte actually moved",
            data.per_words()
        ),
        &[
            "Area",
            "Class (d)",
            "Askings a frame (m)",
            "Bytes asked a frame (m)",
            "Bytes copied a frame (m)",
            "Copied over asked (the filter's ratio) (d)",
            "Guard blocks a frame (m)",
            "Bytes sent a frame (m)",
            "Span handed back from card copies a frame (m)",
            "Discovery time a frame (m)",
            "All mechanisms a frame (d)",
            "Discovery nanoseconds per byte moved (d)",
        ],
        "no Access records: a session recorded with VICTORY_RE_MEM=1 gives them",
    );
    let mut ranked: Vec<(f64, &ContextKey, &crate::classify::Verdict)> = data
        .verdicts
        .keys
        .iter()
        .filter(|(k, _)| data.amount(**k).frames > 0)
        .map(|(k, v)| {
            let e = data.amount(*k);
            // (The span handed back is compared, not moved: it is not in the bytes moved.)
            let moved = e.gpu_read_copied + e.sent;
            let discovery = (e.nanos[0] + e.nanos[1]) as f64;
            (
                if moved > 0 {
                    discovery / moved as f64
                } else {
                    discovery * 1e9
                },
                k,
                v,
            )
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    let a_frame = |n: u64| Cell {
        text: format!("{:.2}", n as f64 / frames),
        sort: Some(n as f64 / frames),
        basis: None,
    };
    for (per_byte, key, v) in ranked.into_iter().take(MOST_ROWS) {
        let e = data.amount(*key);
        let moved = e.gpu_read_copied + e.sent;
        table.row(vec![
            Cell::text(data.name(Some(*key))),
            class_cell(v.class),
            a_frame(e.askings),
            Cell::bytes((e.gpu_read_asked as f64 / frames) as i128),
            Cell::bytes((e.gpu_read_copied as f64 / frames) as i128),
            Cell::ratio(
                (e.gpu_read_asked > 0).then(|| e.gpu_read_copied as f64 / e.gpu_read_asked as f64),
            ),
            a_frame(e.guard_blocks),
            Cell::bytes((e.sent as f64 / frames) as i128),
            Cell::bytes((e.fetched as f64 / frames) as i128),
            Cell::ms((e.nanos[0] + e.nanos[1]) as f64 / frames),
            Cell::ms(e.nanos.iter().sum::<u64>() as f64 / frames),
            if moved > 0 {
                Cell {
                    text: format!("{per_byte:.2}"),
                    sort: Some(per_byte),
                    basis: None,
                }
            } else {
                Cell {
                    text: "nothing moved".into(),
                    sort: Some(f64::MAX),
                    basis: None,
                }
            },
        ]);
    }
    section.table(table);
    section
}

fn frame_thread(data: &Data) -> Section {
    let mut section = Section::new("6. The title's own frame thread");
    let Some(profile) = &data.inputs.profile else {
        section.absent(
            "No profile was given (--profile, the output of a VICTORY_PROFILE run): the frame thread's busy \
             time, its top frames and the share it spends waiting on us are not known.",
        );
        return section;
    };
    // The thread with the most samples whose innermost frame is in neither our code nor the system's.
    let mut title_samples: BTreeMap<u64, u64> = BTreeMap::new();
    for (thread, count, frames) in &profile.stacks {
        if frames
            .first()
            .is_some_and(|f| module_of(f) == Module::Other)
        {
            *title_samples.entry(*thread).or_default() += count;
        }
    }
    let Some((&thread, _)) = title_samples
        .iter()
        .max_by_key(|(id, n)| (**n, std::cmp::Reverse(**id)))
    else {
        section.absent("The profile holds no sample whose innermost frame is in the title's code.");
        return section;
    };
    let stacks: Vec<_> = profile.stacks.iter().filter(|s| s.0 == thread).collect();
    let samples: u64 = stacks.iter().map(|s| s.1).sum();
    // Waiting on us: the innermost frame is the system's, and the first frame that is not is ours.
    let waiting: u64 = stacks
        .iter()
        .filter(|s| {
            s.2.first().is_some_and(|f| module_of(f) == Module::System)
                && s.2
                    .iter()
                    .map(|f| module_of(f))
                    .find(|m| *m != Module::System)
                    == Some(Module::Ours)
        })
        .map(|s| s.1)
        .sum();
    let cpu = profile.threads.iter().find(|t| t.0 == thread).map(|t| t.1);
    let faults = data
        .records()
        .filter(|(_, r)| matches!(r, Record::ReadFault { .. }))
        .count();
    section.text(format!(
        "Thread {thread}: the sampled thread with the most samples whose innermost frame is in the title's \
         code. Processor time in the profile's window: {}. Samples: {samples} (m). In a system call under our \
         code (a fence wait, a fault of ours): {waiting} samples, {:.1}% (d). Read-watch faults recorded in \
         these sessions: {faults} (m).",
        cpu.map_or("not in the profile".to_owned(), |c| format!("{c} ms (m)")),
        if samples > 0 { waiting as f64 * 100.0 / samples as f64 } else { 0.0 }
    ));
    let mut top: BTreeMap<String, u64> = BTreeMap::new();
    for stack in &stacks {
        if let Some(frame) = stack.2.first() {
            let offset = frame.split_once('+').map_or("", |f| f.1);
            let name = match module_of(frame) {
                Module::Other => format!("title+{offset}"),
                _ => frame.clone(),
            };
            *top.entry(name).or_default() += stack.1;
        }
    }
    let mut table = Table::new(
        "Its top frames",
        "the sampling profiler's stacks (VICTORY_PROFILE), innermost frame, as module+offset",
        &["Frame", "Samples (m)", "Share of the thread (d)"],
        "the thread has no stack",
    );
    let mut ranked: Vec<_> = top.into_iter().collect();
    ranked.sort_by_key(|(name, n)| (std::cmp::Reverse(*n), name.clone()));
    for (name, n) in ranked.into_iter().take(20) {
        table.row(vec![
            Cell::text(name),
            Cell::count(n),
            Cell::ratio(Some(n as f64 / samples.max(1) as f64)),
        ]);
    }
    section.table(table);
    section
}

fn card_bill(data: &Data, memory: &Memory, views: &[CardView; 2]) -> Section {
    let mut section = Section::new("7. Card memory: the bill for each placement");
    if memory.rows.is_empty() {
        section.absent("No Chunk or HostCopy records: the card's bill needs a session recorded with VICTORY_RE_MEM=1.");
        return section;
    }
    let mut by_class: BTreeMap<u8, (u64, u64, u64)> = BTreeMap::new();
    for row in &memory.rows {
        let c = by_class.entry(row.class as u8).or_default();
        *c = (c.0 + 1, c.1 + row.card_today, c.2 + row.card_target);
    }
    let mut table = Table::new(
        "Bytes on the card by class: today's placement and the recommended one",
        "the memory ledger (HostCopy, Chunk) and the classifier",
        &[
            "Class (d)",
            "Areas (m)",
            "On the card today (m)",
            "On the card as recommended (d)",
            "Difference (d)",
        ],
        "",
    );
    for (class, (areas, today, target)) in &by_class {
        table.row(vec![
            class_cell(Class::from_raw(*class).unwrap_or(Class::Unknown)),
            Cell::count(*areas),
            Cell::bytes((*today).into()),
            Cell::bytes((*target).into()),
            Cell::bytes(i128::from(*target) - i128::from(*today)),
        ]);
    }
    section.table(table);
    let mut fit = Table::new(
        "Against each card",
        "the memory ledger; budgets as section \"The memory ledger\" states them (the framelog's VRAM columns where given)",
        &[
            "View",
            "Budget",
            "Today (m)",
            "Over or under today (d)",
            "As recommended (d)",
            "Over or under as recommended (d)",
            "Areas that do not fit today (d)",
        ],
        "",
    );
    for view in views {
        let against = |held: u64| {
            let over = i128::from(held) - i128::from(view.budget);
            Cell {
                text: if over > 0 {
                    format!("{} over", bytes(over))
                } else {
                    format!("{} under", bytes(-over))
                },
                sort: Some(over as f64),
                basis: None,
            }
        };
        fit.row(vec![
            Cell::text(view.name),
            Cell::bytes(view.budget.into()).on(if view.measured {
                Basis::Measured
            } else {
                Basis::Derived
            }),
            Cell::bytes(view.today.into()),
            against(view.today),
            Cell::bytes(view.target.into()),
            against(view.target),
            Cell::count(view.holders.iter().filter(|h| !h.fits).count() as u64),
        ]);
    }
    section.table(fit);
    if let Some(log) = &data.inputs.framelog
        && let (Some(used), Some(budget)) = (log.max("vram_used_mb"), log.mean("vram_budget_mb"))
    {
        section.text(format!("The framelog's own columns: vram_used_mb at most {used:.0}, vram_budget_mb {budget:.0} (the driver's figures, {} rows).", log.rows));
    }
    let mut never = Table::new(
        "Areas that hold card memory but were never read by the card",
        "HostCopy (card places), and the absence of any Access card read or View for the key",
        &["Area", "Class (d)", "Card memory (m)"],
        "none: every area that holds card memory was seen to be used by the card",
    );
    for holder in views[1].holders.iter().filter(|h| !h.used).take(MOST_ROWS) {
        never.row(vec![
            Cell::text(data.name(holder.area)),
            class_cell(holder.class),
            Cell::bytes(holder.card.into()),
        ]);
    }
    section.table(never);
    section
}

fn assets(data: &Data) -> Section {
    let mut section = Section::new("8. Assets: storage to screen");
    // Per request: submitted and finished. Per chunk: the first of each texture event, and the last storage
    // finish that wrote into it.
    let mut requests: HashMap<(usize, u32), [Option<u64>; 2]> = HashMap::new();
    let mut finished: HashMap<(usize, u32), u64> = HashMap::new();
    let mut textures: BTreeMap<(usize, u32), [Option<u64>; 4]> = BTreeMap::new();
    // Per cause: for how long each slot that stopped showing the stand-in had shown it (ms).
    let mut stood_in: BTreeMap<u8, Vec<u64>> = BTreeMap::new();
    for (s, record) in data.records() {
        match *record {
            Record::StandIn { cause, shown_ms, .. } => {
                stood_in.entry(cause).or_default().push(u64::from(shown_ms));
            }
            Record::Storage {
                request,
                time_us,
                event,
                chunk,
                ..
            } => {
                requests.entry((s, request)).or_default()[event as usize].get_or_insert(time_us);
                if event == StorageEvent::Finished {
                    finished.entry((s, chunk.0)).or_insert(time_us);
                }
            }
            Record::Texture {
                chunk,
                time_us,
                event,
                ..
            } => {
                textures.entry((s, chunk.0)).or_default()[event as usize].get_or_insert(time_us);
            }
            _ => {}
        }
    }
    let mut hops: [(&str, Vec<u64>); 6] = [
        ("storage request submitted to finished", Vec::new()),
        ("storage finished to slot due", Vec::new()),
        ("slot due to detiled", Vec::new()),
        ("detiled to uploaded", Vec::new()),
        ("uploaded to shown", Vec::new()),
        ("slot due to shown (the whole way on our side)", Vec::new()),
    ];
    for times in requests.values() {
        if let [Some(submitted), Some(done)] = *times {
            hops[0].1.push(done.saturating_sub(submitted));
        }
    }
    for (chunk, t) in &textures {
        let [due, detiled, uploaded, shown] = *t;
        let mut hop = |i: usize, from: Option<u64>, to: Option<u64>| {
            if let (Some(from), Some(to)) = (from, to)
                && to >= from
            {
                hops[i].1.push(to - from);
            }
        };
        hop(1, finished.get(chunk).copied(), due);
        hop(2, due, detiled);
        hop(3, detiled, uploaded);
        hop(4, uploaded, shown);
        hop(5, due, shown);
    }
    let mut table = Table::new(
        "Delays from storage to screen",
        &format!(
            "Storage (per request) and Texture (per chunk, the first of each event); {} textures",
            textures.len()
        ),
        &[
            "Hop",
            "Seen (m)",
            "Median (m)",
            "95th percentile (m)",
            "Longest (m)",
        ],
        "no Storage and no Texture records: a session recorded with VICTORY_RE_MEM=1 gives them",
    );
    let mut worst: Option<(&str, u64)> = None;
    for (i, (name, delays)) in hops.iter_mut().enumerate() {
        if delays.is_empty() {
            continue;
        }
        delays.sort_unstable();
        let p95 = percentile(delays, 95.0);
        if i < 5 && worst.is_none_or(|w| p95 > w.1) {
            worst = Some((name, p95));
        }
        let us = |us: u64| Cell::ms(us as f64 * 1000.0);
        table.row(vec![
            Cell::text(*name),
            Cell::count(delays.len() as u64),
            us(percentile(delays, 50.0)),
            us(p95),
            us(*delays.last().unwrap_or(&0)),
        ]);
    }
    section.table(table);
    if let Some((name, p95)) = worst {
        section.text(format!(
            "The worst hop by its 95th percentile: {name} ({}).",
            ms(p95 as f64 * 1000.0)
        ));
    }
    section.table(stand_ins(stood_in));
    section
}

/// Why slots showed the grey stand-in and for how long, from the StandIn records by cause (the causes in the
/// order of their numbers).
fn stand_ins(stood_in: BTreeMap<u8, Vec<u64>>) -> Table {
    let mut table = Table::new(
        "Stand-ins by cause",
        &format!(
            "StandIn (one for each slot that stopped showing the grey stand-in: the cause it had at its end and \
             for how long it had shown it); {} stand-ins",
            stood_in.values().map(Vec::len).sum::<usize>()
        ),
        &[
            "Cause",
            "What it says of the slot",
            "Ended (m)",
            "Median shown (m)",
            "95th percentile (m)",
            "Longest (m)",
        ],
        "no StandIn records: a session recorded with VICTORY_RE_MEM=1 by a layer that writes them gives one for \
         each slot that stopped showing the stand-in",
    );
    for (cause, mut shown) in stood_in {
        shown.sort_unstable();
        let named = usize::from(cause).checked_sub(1).and_then(|i| crate::STAND_IN_CAUSES.get(i));
        let (name, says) = match named {
            Some(&(name, says)) => (name.to_string(), says),
            None => (format!("cause {cause}"), "a cause of a later recorder"),
        };
        let of = |ms: u64| Cell::ms(ms as f64 * 1e6);
        table.row(vec![
            Cell::text(name),
            Cell::text(says),
            Cell::count(shown.len() as u64),
            of(percentile(&shown, 50.0)),
            of(percentile(&shown, 95.0)),
            of(*shown.last().unwrap_or(&0)),
        ]);
    }
    table
}

fn read_backs(data: &Data) -> Section {
    let mut section = Section::new("9. Read-backs");
    let frames = data.per_frame();
    #[derive(Default)]
    struct Back {
        count: u64,
        /// Bytes by why: a relay landing's are the declared span, a landing in step's the bytes that differed.
        size: [u64; 3],
        pieces: u64,
        why: [u64; 3],
        delays: Vec<u64>,
    }
    let mut backs: BTreeMap<ContextKey, Back> = BTreeMap::new();
    // Each chunk's read faults, by time, to find the first read after each read-back.
    let mut reads: HashMap<(usize, u32), Vec<u64>> = HashMap::new();
    for (s, record) in data.records() {
        if let Record::ReadFault {
            chunk,
            time_us,
            write: false,
            ..
        } = *record
        {
            reads.entry((s, chunk.0)).or_default().push(time_us);
        }
    }
    reads.values_mut().for_each(|r| r.sort_unstable());
    for (s, record) in data.records() {
        if let Record::ReadBack {
            chunk,
            frame,
            time_us,
            bytes: size,
            pieces,
            why,
        } = *record
            && data.in_world(s, frame)
            // (A count of link bytes is not a landing: `Data::link_back` holds those.)
            && why != crate::ReadBackWhy::LinkBack
            && let Some(key) = data.key_of(s, chunk.0)
        {
            let back = backs.entry(key).or_default();
            back.count += 1;
            back.size[why as usize] += u64::from(size);
            back.pieces += u64::from(pieces);
            back.why[why as usize] += 1;
            if let Some(times) = reads.get(&(s, chunk.0)) {
                let next = times.partition_point(|t| *t < time_us);
                if let Some(read) = times.get(next) {
                    back.delays.push(read - time_us);
                }
            }
        }
    }
    let watched = data.any(|r| matches!(r, Record::ReadFault { .. } | Record::AccessSample { .. }));
    let mut table = Table::new(
        "Areas shaders write and the processor reads",
        &format!(
            "ReadBack, Access (shader writes, the span handed back, the fetch and landing time), ReadFault and AccessSample (who reads); over the {}",
            data.per_words()
        ),
        &[
            "Area",
            "Class (d)",
            "Read-backs (m)",
            "Span handed back a frame, relay (m)",
            "Bytes merged a frame, in step (m)",
            "Bytes over the link a frame (m)",
            "Ranges landed (m)",
            "Relay / texture back / sync (m)",
            "Shader writes declared a frame (m)",
            "Fetch and landing time a frame (m)",
            "Reading sites (m)",
            "Median time from landing to the first read (m)",
            "Seen consumed (m)",
        ],
        "no ReadBack record and no area with shader writes or fetched bytes",
    );
    let mut keys: BTreeSet<ContextKey> = backs.keys().copied().collect();
    keys.extend(
        data.verdicts
            .keys
            .keys()
            .filter(|k| data.amount(**k).shader_written > 0 || data.amount(**k).fetched > 0)
            .copied(),
    );
    if let Some(counted) = &data.link_back {
        keys.extend(counted.bytes.iter().filter(|(_, n)| **n > 0).filter_map(|(area, _)| *area));
    }
    let mut unconsumed = Vec::new();
    for key in keys.into_iter().take(MOST_ROWS) {
        let empty = Back::default();
        let back = backs.get(&key).unwrap_or(&empty);
        let Some(v) = data.verdicts.keys.get(&key) else {
            continue;
        };
        // What was seen (every record), and the amounts (the frames the per-frame figures are over).
        let (e, a) = (&v.evidence, data.amount(key));
        let mut delays = back.delays.clone();
        delays.sort_unstable();
        if !e.cpu_reads() {
            unconsumed.push(data.name(Some(key)));
        }
        table.row(vec![
            Cell::text(data.name(Some(key))),
            class_cell(v.class),
            Cell::count(back.count),
            Cell::bytes(
                (back.size[crate::ReadBackWhy::Relay as usize].max(a.fetched) as f64 / frames) as i128,
            ),
            Cell::bytes((back.size[crate::ReadBackWhy::Sync as usize] as f64 / frames) as i128),
            match &data.link_back {
                Some(counted) => {
                    Cell::bytes((counted.of(key) as f64 / counted.frames.max(1) as f64) as i128)
                }
                None => Cell::text("not recorded"),
            },
            Cell::count(back.pieces),
            Cell::text(format!(
                "{} / {} / {}",
                back.why[0], back.why[1], back.why[2]
            )),
            Cell::bytes((a.shader_written as f64 / frames) as i128),
            Cell::ms(a.nanos[5] as f64 / frames),
            Cell::count(e.read_sites.len() as u64),
            if delays.is_empty() {
                Cell::text("no read seen after a landing")
            } else {
                Cell::ms(percentile(&delays, 50.0) as f64 * 1000.0)
            },
            yes_no(e.cpu_reads()),
        ]);
    }
    section.table(table);
    section.text(
        "A relay landing hands back the span the submissions declared for shader writes: a copy in the card's \
         memory is compared there, and only the pieces the compare flags cross the link; a copy in PC memory \
         is looked through where it is. The span is what was compared, an upper bound on what a landing can \
         change, and not link traffic. The bytes over the link are what the layer copied from the card's \
         memory into PC memory for the area (ReadBack records of the kind link back), over the frames of \
         the sessions whose recorder counted them; \"not recorded\" where none did. A landing in step with \
         its submission records the bytes that differed and were put into title memory.",
    );
    if !unconsumed.is_empty() {
        section.text(format!(
            "Read-backs nothing was seen to consume: {}.{}",
            unconsumed.join(", "),
            if watched { "" } else { " No read-watch or perf mem session is among these inputs, so \"not seen\" is not yet \"not read\"." }
        ));
    }
    section
}

fn frame_structure(data: &Data, gpu: &Gpu) -> Section {
    let mut section = Section::new("10. The frame's structure");
    // Each recorded frame's passes, in order.
    let mut frames: BTreeMap<(usize, u32), Vec<(u16, u64, u8, u16)>> = BTreeMap::new();
    for (s, record) in data.records() {
        if let Record::Pass {
            frame,
            index,
            queue,
            name,
            commands,
            ..
        } = *record
        {
            frames
                .entry((s, frame))
                .or_default()
                .push((index, name, queue, commands));
        }
    }
    frames.values_mut().for_each(|f| f.sort_unstable());
    let Some(reference) = frames.values().next().cloned() else {
        section.absent("No Pass records: a session recorded with VICTORY_RE_FRAME=1 gives the frame's structure.");
        return section;
    };
    let names = |f: &[(u16, u64, u8, u16)]| f.iter().map(|p| p.1).collect::<Vec<_>>();
    let same = frames
        .values()
        .filter(|f| names(f) == names(&reference))
        .count();
    let sessions: BTreeSet<usize> = frames.keys().map(|k| k.0).collect();
    section.text(format!(
        "{} recorded frames in {} sessions. {same} of them have the first recorded frame's passes in the same \
         order (d): the structure is {}.",
        frames.len(),
        sessions.len(),
        if same == frames.len() { "stable across what was recorded" } else { "not stable; the table shows the first recorded frame" }
    ));
    let sums: HashMap<u64, &ledger::PassSum> = gpu.passes.iter().map(|(n, p)| (*n, p)).collect();
    let mut table = Table::new(
        "Passes of the first recorded frame, in order",
        "Pass, Command",
        &[
            "Order",
            "Pass name",
            "Queue",
            "Commands (m)",
            "Programs it runs, all frames (m)",
            "Recorded frames it is in (m)",
        ],
        "",
    );
    for (index, name, queue, commands) in &reference {
        let within = frames
            .values()
            .filter(|f| f.iter().any(|p| p.1 == *name))
            .count();
        table.row(vec![
            Cell::count((*index).into()),
            Cell::hex(*name),
            Cell::count((*queue).into()),
            Cell::count((*commands).into()),
            Cell::count(sums.get(name).map_or(0, |p| p.programs.len() as u64)),
            Cell::count(within as u64),
        ]);
    }
    section.table(table);
    section
}

fn barriers(data: &Data, gpu: &Gpu) -> Section {
    let mut section = Section::new("11. Barriers and waits");
    let hazards = data.inputs.hazards.as_ref();
    let verdicts: HashMap<u64, &super::data::PassVerdicts> = hazards
        .map(|h| h.passes.iter().map(|p| (p.pass, p)).collect())
        .unwrap_or_default();
    let mut table = Table::new(
        "Barriers by pass",
        &format!(
            "Barrier ({} recorded frames); needed and redundant from the hazard interpreter where it ran",
            gpu.frames
        ),
        &[
            "Pass",
            "Title barriers (m)",
            "Ours (m)",
            "Title: needed / redundant (d)",
            "Ours: needed / redundant (d)",
            "A hazard that makes one needed",
        ],
        "no Barrier records: a session recorded with VICTORY_RE_FRAME=1 gives them",
    );
    for (name, p) in gpu
        .passes
        .iter()
        .filter(|(_, p)| p.title_barriers + p.our_barriers > 0)
    {
        let verdict = verdicts.get(name);
        let judged = |v: Option<(u32, u32)>| {
            Cell::text(v.map_or("not judged".to_owned(), |(needed, redundant)| {
                format!("{needed} / {redundant}")
            }))
        };
        table.row(vec![
            Cell::text(if *name == 0 {
                "(outside every pass)".to_owned()
            } else {
                format!("{name:016x}")
            }),
            Cell::count(p.title_barriers),
            Cell::count(p.our_barriers),
            judged(verdict.map(|v| (v.title_needed, v.title_redundant))),
            judged(verdict.map(|v| (v.ours_needed, v.ours_redundant))),
            Cell::text(verdict.map_or("-", |v| v.example.as_str())),
        ]);
    }
    section.table(table);
    if hazards.is_none() {
        section.absent(
            "The hazard interpreter's verdicts are not in this report: `victory re hazards <file.vre>` judges \
             each barrier needed or redundant. The counts above are the records' own.",
        );
    }
    if let Some(unjudged) = hazards.map(|h| h.unjudged).filter(|n| *n > 0) {
        section.absent(format!(
            "{unjudged} recorded frames hold commands but no Touch record, so their barriers are not judged: a \
             run's own records do not say what draws touch. A replay capture does: `victory replay <capture> \
             --prune-check` judges its barriers and proves the verdicts on the card."
        ));
    }
    section
}

fn indirect(data: &Data) -> Section {
    let mut section = Section::new("12. Indirect arguments");
    let mut table = Table::new(
        "Per producer program",
        "IndirectArgs",
        &[
            "Producer program",
            "Executions (m)",
            "Ran with a host pipeline (m)",
            "Always ran so (d)",
            "Producer not found (m)",
            "Clamp result known (m)",
            "Clamp changed a value (m)",
            "The clamp can go (d)",
        ],
        "no IndirectArgs records: a session recorded with VICTORY_RE_FRAME=1 gives them",
    );
    for (program, p) in ledger::producers(data) {
        table.row(vec![
            Cell::hex(program),
            Cell::count(p.executions),
            Cell::count(p.hosted),
            yes_no(p.hosted == p.executions),
            Cell::count(p.unknown_producer),
            Cell::count(p.known),
            Cell::count(p.changed),
            Cell::text(if p.known == 0 {
                "not known: no clamp result recorded"
            } else if p.changed > 0 {
                "no: it changed values"
            } else if p.known < p.executions {
                "likely: never changed where known"
            } else {
                "yes on this evidence: never changed"
            }),
        ]);
    }
    section.table(table);
    section
}

fn overlap(data: &Data) -> Section {
    let mut section = Section::new("13. Overlap and dead work");
    let Some(hazards) = &data.inputs.hazards else {
        section.absent(
            "Overlap candidates and dead work come from the hazard interpreter (`victory re hazards`), whose \
             verdicts are not in this report.",
        );
        return section;
    };
    if hazards.unjudged > 0 {
        section.absent(format!(
            "{} recorded frames hold no Touch record and were not judged: nothing below is said of them \
             (`victory replay <capture> --prune-check` judges a capture).",
            hazards.unjudged
        ));
    }
    let mut runs = Table::new(
        "Dispatch runs that could run beside the draws around them",
        &format!(
            "the hazard interpreter over Command and Touch ({} recorded frames)",
            hazards.frames
        ),
        &["Pass", "First command", "Dispatches (m)"],
        "the interpreter found no run of dispatches that shares no resource with the draws around it",
    );
    for run in &hazards.overlap {
        runs.row(vec![
            Cell::hex(run.pass),
            Cell::count(run.first_command.into()),
            Cell::count(run.dispatches.into()),
        ]);
    }
    section.table(runs);
    let mut dead = Table::new(
        "Work nothing reads",
        "the hazard interpreter over Command and Touch",
        &["Pass", "Command", "Program", "Why"],
        "the interpreter found no command whose every written range is never read",
    );
    for work in &hazards.dead {
        dead.row(vec![
            Cell::hex(work.pass),
            Cell::count(work.command.into()),
            Cell::hex(work.program),
            Cell::text(&work.why),
        ]);
    }
    section.table(dead);
    section
}

fn contradictions(data: &Data) -> Section {
    let mut section = Section::new("14. Contradictions");
    let Some(table_given) = &data.inputs.table else {
        section.absent("No table was given (--table): contradictions are what a check-mode session found against a placement table.");
        return section;
    };
    let mut found: BTreeMap<(ContextKey, u8, u8), (u64, u32, u32)> = BTreeMap::new();
    for (_, record) in data.records() {
        if let Record::Contradiction {
            key,
            class,
            rule,
            frame,
            detail,
            ..
        } = *record
        {
            let f = found
                .entry((key, class, rule))
                .or_insert((0, frame, detail));
            f.0 += 1;
            f.1 = f.1.min(frame);
        }
    }
    let mut table = Table::new(
        "Accesses the table did not predict",
        &format!(
            "Contradiction (check mode, VICTORY_RE_TABLE); the table lists {} keys of build {}",
            table_given.keys.len(),
            table_given.build
        ),
        &[
            "Area",
            "The table's class",
            "Rule broken",
            "Times (m)",
            "First frame (m)",
            "Detail of the first",
        ],
        "no Contradiction record: either the check-mode session was clean, or none of these sessions ran with VICTORY_RE_CHECK=1",
    );
    for ((key, class, rule), (count, frame, detail)) in found {
        table.row(vec![
            Cell::text(data.name(Some(key))),
            class_cell(Class::from_raw(class).unwrap_or(Class::Unknown)),
            Cell::text(match crate::check::Rule::from_raw(rule) {
                Some(named) => format!("{rule}: {}", named.name()),
                None => rule.to_string(),
            }),
            Cell::count(count),
            Cell::count(frame.into()),
            Cell::count(detail.into()),
        ]);
    }
    section.table(table);
    section
}

fn recommendations(data: &Data, steps: &[Step], link: &Link) -> Section {
    let mut section = Section::new("15. Totals and ranked recommendations");
    let frames = data.per_frame();
    let mut table = Table::new(
        "Each candidate change and what it moves",
        &format!(
            "the memory ledger, the processor ledger, the GPU ledger, Access sums (over the {}), the classifier; \
             steps that make no resource worse first, then those that grow one; each group by what it frees",
            data.per_words()
        ),
        &[
            "Rank",
            "Change",
            "Card memory freed (d)",
            "PC memory freed (d)",
            "Processor time removed a frame (d)",
            "Card work of ours removed",
            "Link bytes a frame, to the card (d)",
            "Link bytes a frame, back (d)",
            "Span no longer handed back a frame (d)",
            "Evidence (m)",
            "Still unproved",
            "Makes worse (d)",
            "Freed: its shares of what all candidate steps free, summed over the four resources (d)",
        ],
        "no candidate: the records give no area a class 1 to 5, no producer a clean clamp record, and no redundant wait",
    );
    let candidates: Vec<&Step> = steps.iter().filter(|s| s.candidate()).collect();
    for (i, step) in candidates.iter().enumerate().take(MOST_ROWS) {
        table.row(vec![
            Cell::count(i as u64 + 1),
            Cell::text(&step.what),
            Cell::bytes(step.card),
            Cell::bytes(step.pc),
            Cell::ms(step.nanos.iter().sum::<u64>() as f64 / frames),
            Cell::text(if step.own_count > 0 {
                format!("{} {}", step.own_count, step.own_work)
            } else if step.own_work.is_empty() {
                "-".to_owned()
            } else {
                step.own_work.clone()
            }),
            Cell::bytes((step.link_up as f64 / frames) as i128),
            match &data.link_back {
                Some(counted) => {
                    Cell::bytes((step.link_back as f64 / counted.frames.max(1) as f64) as i128)
                }
                None => Cell::text("not recorded"),
            },
            Cell::bytes((step.span_back as f64 / frames) as i128),
            Cell::text(&step.evidence),
            Cell::text(&step.unproved),
            Cell::text(if step.worse.is_empty() { "nothing" } else { &step.worse }),
            Cell::ratio(Some(step.score)),
        ]);
    }
    section.table(table);
    section.text(
        "A negative figure is a resource the step grows (a placement moves an area's own bytes from PC \
         memory onto the card). It is named under \"Makes worse\", it adds nothing to the step's score, and a \
         step that grows any resource is ranked after every step that grows none: a gain in one resource \
         never offsets a loss in another.",
    );
    let mut refused = Table::new(
        "Not candidates: placements the card cannot hold",
        "the memory ledger's targets against the card's size (--card-gb, else the framelog's vram_budget_mb, else the larger nominal card)",
        &[
            "Change",
            "Card memory freed (d)",
            "PC memory freed (d)",
            "Why it is not a candidate (d)",
        ],
        "none: no placement alone grows card memory past the card's size",
    );
    for step in steps.iter().filter(|s| !s.candidate()).take(MOST_ROWS) {
        refused.row(vec![
            Cell::text(&step.what),
            Cell::bytes(step.card),
            Cell::bytes(step.pc),
            Cell::text(&step.refused),
        ]);
    }
    section.table(refused);
    let steps: Vec<&Step> = candidates;
    if steps.is_empty() {
        return section;
    }
    section.text(format!(
        "Totals over every step: card memory {}, PC memory {}, processor time {} a frame, link bytes {} to \
         the card a frame (of {} today), and {} a frame of span no longer handed back for comparing (of {} \
         today; a span, not link bytes: section 9). Link bytes back: {}. These are quantities the records \
         support: bytes, counts, card memory. Nothing here predicts a frame rate.",
        bytes(steps.iter().map(|s| s.card).sum()),
        bytes(steps.iter().map(|s| s.pc).sum()),
        ms(steps.iter().map(|s| s.nanos.iter().sum::<u64>()).sum::<u64>() as f64 / frames),
        bytes((steps.iter().map(|s| s.link_up).sum::<u64>() as f64 / frames) as i128),
        bytes((link.up as f64 / frames) as i128),
        bytes((steps.iter().map(|s| s.span_back).sum::<u64>() as f64 / frames) as i128),
        bytes((link.span_back as f64 / frames) as i128),
        match link.back {
            Some(back) => format!(
                "{} a frame (of {} today)",
                bytes(
                    (steps.iter().map(|s| s.link_back).sum::<u64>() as f64 / back.frames as f64) as i128
                ),
                bytes((back.bytes as f64 / back.frames as f64) as i128)
            ),
            None => "not recorded".to_owned(),
        },
    ));
    section
}

fn questions(data: &Data) -> Section {
    let mut section = Section::new("16. Open questions for the static pass");
    let mut table = Table::new(
        "Offsets to look at next",
        "ReadFault and AccessSample (sites), Chunk (chains), the classifier's reasons",
        &[
            "Image offset",
            "About area",
            "Seen (m)",
            "The question the trace could not answer",
        ],
        "no reading or writing site was recorded and no area is mixed: nothing to ask yet (a read-watch session gives sites)",
    );
    // Sites: faults and samples by (site, key, write).
    let mut sites: BTreeMap<(u32, ContextKey, bool), u64> = BTreeMap::new();
    for (s, record) in data.records() {
        if let Record::ReadFault {
            chunk, site, write, ..
        } = *record
            && let Some(key) = data.key_of(s, chunk.0)
        {
            *sites.entry((site, key, write)).or_default() += 1;
        }
    }
    for record in data.records().map(|(_, r)| r).chain(&data.inputs.side) {
        if let Record::AccessSample {
            site,
            key,
            loads,
            stores,
        } = *record
        {
            if loads > 0 {
                *sites.entry((site, key, false)).or_default() += u64::from(loads);
            }
            if stores > 0 {
                *sites.entry((site, key, true)).or_default() += u64::from(stores);
            }
        }
    }
    let mut ranked: Vec<_> = sites.into_iter().collect();
    ranked.sort_by_key(|(site, n)| (std::cmp::Reverse(*n), *site));
    for ((site, key, write), n) in ranked.into_iter().take(100) {
        let class = data.verdicts.class(key);
        let question = match (write, class) {
            (false, Class::ShaderWritesCpuReads) => {
                "does this read need the bytes this frame, or can it wait for a deferred read-back?"
            }
            (false, _) => {
                "is this read on a path the title really takes each frame, and does it need the bytes the card also reads?"
            }
            (true, Class::CpuWritesCardReads | Class::CpuWritesCardReadsRemapped) => {
                "does this write go through a pointer that could be card memory (write-only, no read-modify-write)?"
            }
            (true, _) => {
                "what does this write produce, and does anything read it back through the same pointer?"
            }
        };
        table.row(vec![
            Cell {
                text: format!("+{site:#x}"),
                sort: Some(f64::from(site)),
                basis: None,
            },
            Cell::text(data.name(Some(key))),
            Cell::count(n),
            Cell::text(question),
        ]);
    }
    // Mixed areas: the allocation chain's innermost offset, and why it is mixed.
    let mut chains: BTreeMap<ContextKey, (u32, u8)> = BTreeMap::new();
    for chunks in &data.chunks {
        for chunk in chunks.values().filter(|c| c.chain_len > 0) {
            chains
                .entry(chunk.key)
                .or_insert((chunk.chain[0], chunk.chain_len));
        }
    }
    for (key, v) in data
        .verdicts
        .keys
        .iter()
        .filter(|(k, v)| k.0 != 0 && v.class == Class::Mixed)
        .take(100)
    {
        if let Some(&(offset, _)) = chains.get(key) {
            table.row(vec![
                Cell { text: format!("+{offset:#x}"), sort: Some(f64::from(offset)), basis: None },
                Cell::text(data.name(Some(*key))),
                Cell::count(v.evidence.instances.into()),
                Cell::text(format!("the allocation's caller: the area is mixed ({}); is it one structure, or several that could be split?", v.evidence.reason())),
            ]);
        }
    }
    section.table(table);
    section
}

/// Sections 1 to 16, in order.
#[allow(clippy::too_many_arguments)]
pub fn remaining(
    data: &Data,
    memory: &Memory,
    views: &[CardView; 2],
    gpu: &Gpu,
    steps: &[Step],
    link: &Link,
) -> Vec<Section> {
    vec![
        coverage(data),
        memory_map(data),
        classes(data),
        card_could_do(data),
        load_by_area(data),
        frame_thread(data),
        card_bill(data, memory, views),
        assets(data),
        read_backs(data),
        frame_structure(data, gpu),
        barriers(data, gpu),
        indirect(data),
        overlap(data),
        contradictions(data),
        recommendations(data, steps, link),
        questions(data),
    ]
}

#[allow(unused)]
fn _places_are_all_shown() {
    // (The memory ledger's columns cover every place: a new place fails to compile here.)
    for place in PLACES {
        match place {
            CopyPlace::CpuSide
            | CopyPlace::Staging
            | CopyPlace::Snapshot
            | CopyPlace::ReadBackBuffer => {}
            CopyPlace::CardCopy
            | CopyPlace::BarWindow
            | CopyPlace::HostTexture
            | CopyPlace::PoolPiece => {}
            CopyPlace::TargetOwnMemory
            | CopyPlace::TargetSharedPages
            | CopyPlace::Twin
            | CopyPlace::UploadScratch => {}
        }
    }
}
