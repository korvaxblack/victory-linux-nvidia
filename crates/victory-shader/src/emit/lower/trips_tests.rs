//! Tests of the trip counts the program fixes ([`super::constant_trip`]) and of the caps they give
//! loops (`VICTORY_LOOP_TRIPS`): with the switch off the translation is the one before it
//! ([`old_loop_cap`]), on it changes the cap of those loops alone. A file of its own, so that a
//! change to a test keeps the translator's fingerprint (`build.rs`). Every program is built here
//! by hand.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use super::super::tests::{S_ENDPGM, root};
use super::super::{Lower, Parts, lower};
use super::{LOOP_LIMIT, TEST_LOOP_LIMIT, TEST_LOOP_TRIPS, TRIP_CEILING, constant_trip, defs};
use crate::native::{ComputeIo, HwStage, NativeProgram, RootParam, RootType, StageIo};
use crate::{io, ir, resource, structure};

thread_local! {
    /// Lowers as before this change, for this thread only: [`old_loop_cap`], and no trip counts
    /// looked for (`Lower::find_trips` returns at once).
    pub(super) static OLD: Cell<bool> = const { Cell::new(false) };
    /// The cap each loop got in the lowerings since [`lowered`] last cleared it, by header.
    static CAPS: RefCell<Vec<(usize, u32)>> = const { RefCell::new(Vec::new()) };
}

/// Notes the cap `Lower::loop_cap` gave loop `h`, and gives it back.
pub(super) fn noted(h: usize, cap: u32) -> u32 {
    CAPS.with_borrow_mut(|c| c.push((h, cap)));
    cap
}

/// `Lower::count_iteration`'s limit before this change (`lower.rs` at c01dd6df), word for word
/// but for `l` in place of `self` and the limit read through [`super::loop_limit`], which a test
/// can name. (Before the change no trip counts were looked for either: [`OLD`].)
pub(super) fn old_loop_cap(l: &Lower) -> u32 {
    match super::loop_limit() {
        LOOP_LIMIT if l.s.pixel => 1 << 7,
        LOOP_LIMIT if l.s.mesh.is_some() || l.s.threads.is_none() => 1 << 8,
        LOOP_LIMIT => 1 << 12,
        named => named,
    }
}

// SOP1, SOP2, SOPC, SOPK and SOPP opcodes (GFX10).
const S_MOV_B32: u32 = 0x03;
const S_AND_SAVEEXEC_B32: u32 = 0x3C;
const S_ADD_U32: u32 = 0x00;
const S_SUB_U32: u32 = 0x01;
const S_ADD_I32: u32 = 0x02;
const S_SUB_I32: u32 = 0x03;
const S_OR_B32: u32 = 0x10;
/// `s_cmp_<rel>_i32` is `rel`, `s_cmp_<rel>_u32` `U32 + rel`, `s_cmpk_<rel>_i32` `CMPK + rel`.
const U32: u32 = 6;
const CMPK: u32 = 3;
const S_MOVK_I32: u32 = 0x00;
const S_ADDK_I32: u32 = 0x0F;
const S_BRANCH: u32 = 0x02;
const S_CBRANCH_SCC0: u32 = 0x04;
const S_CBRANCH_SCC1: u32 = 0x05;
const S_CBRANCH_VCCNZ: u32 = 0x07;
const S_CBRANCH_EXECZ: u32 = 0x08;
// Compare relations, in the opcodes' order.
const EQ: u32 = 0;
const LG: u32 = 1;
const GT: u32 = 2;
const GE: u32 = 3;
const LT: u32 = 4;
const LE: u32 = 5;
/// `v_add_f32 v0, 1.0, v0`: a loop's body.
const BODY: u32 = 0x0600_00F2;
const VCC_LO: u8 = 106;
const EXEC_LO: u8 = 126;

/// User SGPRs s0..s3, root constants: data the program cannot know (s[0:1] also the address
/// of title memory).
const USER: u32 = 4;

/// A scalar source operand: an SGPR, or a constant (inline where it can be, else a literal).
#[derive(Clone, Copy, Debug)]
enum Src {
    S(u8),
    K(u32),
}

impl Src {
    fn code(self) -> (u32, Option<u32>) {
        match self {
            Src::S(r) => (u32::from(r), None),
            Src::K(k @ 0..=64) => (128 + k, None),
            Src::K(k) if (-16..0).contains(&(k as i32)) => ((192 - k as i32) as u32, None),
            Src::K(k) => (255, Some(k)),
        }
    }
}

/// Machine words, a tiny assembler for the loops here.
#[derive(Default)]
struct Asm(Vec<u32>);

impl Asm {
    /// The byte offset of the next instruction.
    fn here(&self) -> usize {
        4 * self.0.len()
    }

    fn emit(&mut self, word: u32, a: Src, b: Option<Src>) {
        let (a, la) = a.code();
        let (b, lb) = b.map_or((0, None), Src::code);
        assert!(la.is_none() || lb.is_none(), "two literals");
        self.0.push(word | b << 8 | a);
        self.0.extend(la.or(lb));
    }

    fn sop1(&mut self, op: u32, d: u8, a: Src) {
        self.emit(0xBE80_0000 | u32::from(d) << 16 | op << 8, a, None);
    }

    fn sop2(&mut self, op: u32, d: u8, a: Src, b: Src) {
        self.emit(0x8000_0000 | op << 23 | u32::from(d) << 16, a, Some(b));
    }

    fn sopc(&mut self, op: u32, a: Src, b: Src) {
        self.emit(0xBF00_0000 | op << 16, a, Some(b));
    }

    fn sopk(&mut self, op: u32, d: u8, imm: u16) {
        self.0
            .push(0xB000_0000 | op << 23 | u32::from(d) << 16 | u32::from(imm));
    }

    /// SOPP branch `op` back to byte offset `to`.
    fn branch(&mut self, op: u32, to: usize) {
        let imm = (to as i32 - self.here() as i32 - 4) / 4;
        self.0.push(0xBF80_0000 | op << 16 | u32::from(imm as u16));
    }

    /// SOPP branch `op` forward, to where [`Asm::land`] is called.
    fn forward(&mut self, op: u32) -> usize {
        self.0.push(0xBF80_0000 | op << 16);
        self.0.len() - 1
    }

    fn land(&mut self, branch: usize) {
        self.0[branch] |= (self.0.len() - branch - 1) as u32;
    }

    fn end(mut self) -> Vec<u32> {
        self.0.push(S_ENDPGM);
        self.0
    }
}

/// Where a counter starts.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// `s_mov_b32` of a constant.
    K(u32),
    Movk(i16),
    /// From a user SGPR.
    User(u8),
    /// Two ways in (s0 is 0 or not), with these constants.
    Two(u32, u32),
}

/// How a counter steps.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// `op s, s, k`.
    Sop2 {
        op: u32,
        k: u32,
    },
    /// `op s, k, s`.
    KFirst {
        op: u32,
        k: u32,
    },
    Addk(i16),
    /// `s_add_i32 s, s, <user SGPR>`.
    User(u8),
}

/// What a counter is compared with.
#[derive(Clone, Copy, Debug)]
enum Bound {
    K(u32),
    /// An SGPR an `s_mov_b32` of this constant wrote before the loop.
    Sgpr(u32),
    User(u8),
    /// An SGPR loaded from title memory before the loop.
    Memory,
}

#[derive(Clone, Copy, Debug)]
enum Test {
    /// `s_cmp_*`: the counter first, or (`k_first`) the bound.
    Sopc {
        op: u32,
        bound: Bound,
        k_first: bool,
    },
    Sopk {
        op: u32,
        imm: u16,
    },
}

/// A loop tested at its end, as the console's compiler lays loops out.
#[derive(Clone, Copy, Debug)]
struct Shape {
    start: Start,
    step: Step,
    /// The value compared: the counter after its step, or (`Some(k)`) the counter before it
    /// plus `k`.
    probe: Option<u32>,
    test: Test,
    /// The loop goes back on SCC set (`s_cbranch_scc1`), else on SCC clear.
    scc1: bool,
    /// A branch only some lanes take inside its body.
    lanes_if: bool,
    /// A second back edge (`continue` where the counter is 7).
    second_back: bool,
}

/// `for (i = 0; i < n; i++)`: `s_add_i32`, `s_cmp_lt_u32` with `n`, `s_cbranch_scc1`.
fn counted(n: u32) -> Shape {
    Shape {
        start: Start::K(0),
        step: Step::Sop2 {
            op: S_ADD_I32,
            k: 1,
        },
        probe: None,
        test: Test::Sopc {
            op: U32 + LT,
            bound: Bound::K(n),
            k_first: false,
        },
        scc1: true,
        lanes_if: false,
        second_back: false,
    }
}

/// [`counted`] compared with `bound`.
fn bounded(bound: Bound) -> Shape {
    Shape {
        test: Test::Sopc {
            op: U32 + LT,
            bound,
            k_first: false,
        },
        ..counted(0)
    }
}

/// Whether relation `rel` holds of `a` and `b`, signed or not.
fn holds(rel: u32, signed: bool, a: u32, b: u32) -> bool {
    let o = if signed {
        (a as i32).cmp(&(b as i32))
    } else {
        a.cmp(&b)
    };
    match rel {
        EQ => o.is_eq(),
        LG => o.is_ne(),
        GT => o.is_gt(),
        GE => o.is_ge(),
        LT => o.is_lt(),
        _ => o.is_le(),
    }
}

impl Shape {
    /// The counter's first value, where the program fixes it.
    fn first(&self) -> Option<u32> {
        match self.start {
            Start::K(k) => Some(k),
            Start::Movk(i) => Some(i as i32 as u32),
            Start::User(_) => None,
            Start::Two(a, b) => (a == b).then_some(a),
        }
    }

    /// The counter after a step from `x`, as the machine computes it.
    fn stepped(&self, x: u32) -> Option<u32> {
        let add = |op| matches!(op, S_ADD_I32 | S_ADD_U32);
        Some(match self.step {
            Step::Sop2 { op, k } if add(op) => x.wrapping_add(k),
            Step::Sop2 { k, .. } => x.wrapping_sub(k),
            Step::KFirst { op, k } if add(op) => k.wrapping_add(x),
            Step::KFirst { k, .. } => k.wrapping_sub(x),
            Step::Addk(i) => x.wrapping_add(i as i32 as u32),
            Step::User(_) => return None,
        })
    }

    /// SCC of the loop's compare of `v`, as the machine computes it.
    fn scc(&self, v: u32) -> Option<bool> {
        Some(match self.test {
            Test::Sopc { op, bound, k_first } => {
                let (Bound::K(b) | Bound::Sgpr(b)) = bound else {
                    return None;
                };
                let (rel, signed) = (op % U32, op < U32);
                if k_first {
                    holds(rel, signed, b, v)
                } else {
                    holds(rel, signed, v, b)
                }
            }
            Test::Sopk { op, imm } => {
                let signed = op < CMPK + U32;
                let b = if signed {
                    imm as i16 as i32 as u32
                } else {
                    u32::from(imm)
                };
                holds((op - CMPK) % U32, signed, v, b)
            }
        })
    }

    /// The iterations the loop runs per entry, found by running it: `None` where data decides
    /// or it runs past [`TRIP_CEILING`].
    fn runs(&self) -> Option<u32> {
        let mut x = self.first()?;
        for n in 1..=TRIP_CEILING {
            let probe = self.probe.map(|k| x.wrapping_add(k));
            x = self.stepped(x)?;
            let back = self.scc(probe.unwrap_or(x))? == self.scc1 || (self.second_back && x == 7);
            if !back {
                return Some(n);
            }
        }
        None
    }

    /// Whether [`constant_trip`] covers this shape: one back edge, a constant start from every
    /// way in, a constant step that is not 0 and a constant bound.
    fn covered(&self) -> bool {
        let step = match self.step {
            Step::Sop2 { k, .. } => k != 0,
            Step::KFirst { op, k } => matches!(op, S_ADD_I32 | S_ADD_U32) && k != 0,
            Step::Addk(i) => i != 0,
            Step::User(_) => false,
        };
        let bound = match self.test {
            Test::Sopc { bound, .. } => matches!(bound, Bound::K(_) | Bound::Sgpr(_)),
            Test::Sopk { .. } => true,
        };
        !self.second_back && step && bound
    }

    /// What [`constant_trip`] should give for this loop.
    fn expected(&self) -> Option<u32> {
        if self.covered() { self.runs() } else { None }
    }
}

/// A loop's registers: counter, bound, probe and saved EXEC.
#[derive(Clone, Copy)]
struct Regs {
    counter: u8,
    bound: u8,
    probe: u8,
    save: u8,
}

const OUTER: Regs = Regs {
    counter: 10,
    bound: 11,
    probe: 14,
    save: 20,
};
const INNER: Regs = Regs {
    counter: 12,
    bound: 13,
    probe: 15,
    save: 21,
};

/// Loop `s` at the end of `a`, with `inside` more of its body (an inner loop): the byte offset
/// of its header.
fn emit_loop(a: &mut Asm, s: &Shape, r: Regs, inside: impl FnOnce(&mut Asm)) -> usize {
    // (the bound before the start, so that both ways of `Start::Two` enter the header itself)
    match s.test {
        Test::Sopc {
            bound: Bound::Sgpr(k),
            ..
        } => a.sop1(S_MOV_B32, r.bound, Src::K(k)),
        Test::Sopc {
            bound: Bound::Memory,
            ..
        } => {
            // s_load_dword s<bound>, s[0:1], 0
            a.0.extend([0xF400_0000 | u32::from(r.bound) << 6, 0xFA00_0000]);
        }
        _ => {}
    }
    match s.start {
        Start::K(k) => a.sop1(S_MOV_B32, r.counter, Src::K(k)),
        Start::Movk(i) => a.sopk(S_MOVK_I32, r.counter, i as u16),
        Start::User(u) => a.sop1(S_MOV_B32, r.counter, Src::S(u)),
        Start::Two(x, y) => {
            a.sopc(U32 + EQ, Src::S(0), Src::K(0));
            a.sop1(S_MOV_B32, r.counter, Src::K(x));
            let in_x = a.forward(S_CBRANCH_SCC1);
            a.sop1(S_MOV_B32, r.counter, Src::K(y));
            a.land(in_x);
        }
    }
    let header = a.here();
    a.0.push(BODY);
    inside(a);
    if s.lanes_if {
        a.0.push(0x7C02_0080); // v_cmp_lt_f32 vcc_lo, 0, v0
        a.sop1(S_AND_SAVEEXEC_B32, r.save, Src::S(VCC_LO));
        let skip = a.forward(S_CBRANCH_EXECZ);
        a.0.push(0x0602_02F2); // v_add_f32 v1, 1.0, v1
        a.land(skip);
        a.sop2(S_OR_B32, EXEC_LO, Src::S(EXEC_LO), Src::S(r.save));
    }
    if let Some(k) = s.probe {
        a.sop2(S_ADD_I32, r.probe, Src::S(r.counter), Src::K(k));
    }
    let c = Src::S(r.counter);
    match s.step {
        Step::Sop2 { op, k } => a.sop2(op, r.counter, c, Src::K(k)),
        Step::KFirst { op, k } => a.sop2(op, r.counter, Src::K(k), c),
        Step::Addk(i) => a.sopk(S_ADDK_I32, r.counter, i as u16),
        Step::User(u) => a.sop2(S_ADD_I32, r.counter, c, Src::S(u)),
    }
    if s.second_back {
        a.sopc(U32 + EQ, c, Src::K(7));
        a.branch(S_CBRANCH_SCC1, header);
    }
    let tested = if s.probe.is_some() {
        r.probe
    } else {
        r.counter
    };
    match s.test {
        Test::Sopc { op, bound, k_first } => {
            let b = match bound {
                Bound::K(k) => Src::K(k),
                Bound::Sgpr(_) | Bound::Memory => Src::S(r.bound),
                Bound::User(u) => Src::S(u),
            };
            let x = Src::S(tested);
            if k_first {
                a.sopc(op, b, x);
            } else {
                a.sopc(op, x, b);
            }
        }
        Test::Sopk { op, imm } => a.sopk(op, tested, imm),
    }
    a.branch(
        if s.scc1 {
            S_CBRANCH_SCC1
        } else {
            S_CBRANCH_SCC0
        },
        header,
    );
    header
}

/// A program of loop `outer`, with `inner` inside it if any: its words, and its loops (header
/// byte offset and shape), the outer first.
fn program(outer: &Shape, inner: Option<&Shape>) -> (Vec<u32>, Vec<(usize, Shape)>) {
    let mut a = Asm::default();
    let mut loops = Vec::new();
    let mut inner_at = None;
    let at = emit_loop(&mut a, outer, OUTER, |a| {
        if let Some(i) = inner {
            inner_at = Some((emit_loop(a, i, INNER, |_| {}), *i));
        }
    });
    loops.push((at, *outer));
    loops.extend(inner_at);
    (a.end(), loops)
}

/// A program of loop `s` alone: its words and its header's byte offset.
fn one(s: &Shape) -> (Vec<u32>, usize) {
    let (words, loops) = program(s, None);
    (words, loops[0].0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Pixel,
    Vertex,
    Compute,
}

impl Stage {
    /// Its loops' cap before this change.
    fn cap(self) -> u32 {
        match self {
            Stage::Pixel => 128,
            Stage::Vertex => 256,
            Stage::Compute => 4096,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// The code before this change ([`OLD`]).
    Old,
    /// `VICTORY_LOOP_TRIPS=0`.
    Off,
    /// `VICTORY_LOOP_TRIPS` unset.
    On,
}

/// What a lowering gave: its DXIL, or why it failed; and the cap of each loop, by the byte
/// offset of its header.
#[derive(Debug, PartialEq, Eq)]
struct Out {
    dxil: Result<Vec<u8>, String>,
    caps: BTreeMap<usize, u32>,
}

fn native(words: &[u32], stage: Stage) -> NativeProgram {
    let (hw, io) = match stage {
        Stage::Pixel => (
            HwStage::Ps,
            StageIo::Ps {
                inputs: vec![],
                input_addr: 0,
                db_shader_control: 0,
                patches: vec![],
            },
        ),
        Stage::Vertex => (
            HwStage::Vs,
            StageIo::Vs {
                inputs: vec![],
                outputs: vec![],
                fetch: vec![],
            },
        ),
        Stage::Compute => (
            HwStage::Cs,
            StageIo::Cs(ComputeIo {
                rsrc2: USER << 1,
                threads: [1, 1, 1],
            }),
        ),
    };
    NativeProgram {
        stage: hw,
        wave64: false,
        vgprs: 16,
        layout: vec![RootParam {
            sgprs: USER,
            ..root(RootType::Constants, 0, 0)
        }],
        used: vec![],
        io,
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// `words` lowered as a `stage` program the way `mode` says, with `named` as the limit
/// `VICTORY_SHADER_LOOP_LIMIT` names (`None`: unset).
fn lowered(words: &[u32], stage: Stage, mode: Mode, named: Option<u32>) -> Out {
    let native = native(words, stage);
    let p = ir::build(&native.code, false, native.vgprs).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    OLD.set(mode == Mode::Old);
    TEST_LOOP_TRIPS.set(Some(mode != Mode::Off));
    TEST_LOOP_LIMIT.set(Some(named.unwrap_or(LOOP_LIMIT)));
    CAPS.take();
    let lowered = lower(&Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
    });
    OLD.set(false);
    TEST_LOOP_TRIPS.set(None);
    TEST_LOOP_LIMIT.set(None);
    let mut caps = BTreeMap::new();
    for (h, cap) in CAPS.take() {
        let was = caps.insert(p.blocks[h].offset, cap);
        assert!(was.is_none_or(|w| w == cap), "two caps for one loop");
    }
    Out {
        dxil: lowered.map(|l| l.dxil).map_err(|e| e.to_string()),
        caps,
    }
}

/// [`constant_trip`] of the loop whose header is at byte `at` of `words`: its back edges and
/// ways in by the layout (as `Lower::find_trips` takes them by reverse post-order), one back
/// edge only.
fn trip_at(words: &[u32], at: usize) -> Option<u32> {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let p = ir::build(&code, false, 16).unwrap();
    let h = p.blocks.iter().position(|b| b.offset == at).unwrap();
    let (back, entries): (Vec<usize>, Vec<usize>) = p.blocks[h]
        .preds
        .iter()
        .copied()
        .partition(|&q| p.blocks[q].offset >= at);
    let [latch] = back[..] else {
        return None;
    };
    constant_trip(&p, &defs(&p), h, latch, &entries)
}

/// A tiny xorshift, for seeded programs.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }

    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize]
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
}

/// A loop shape at random: counts about the stages' caps and the ceiling, up or down, signed or
/// not, most of them fixed by the program and some read from data or of a shape not covered.
/// (A bound from title memory in compute programs alone, `memory`: the others read none.)
fn random_shape(r: &mut Rng, memory: bool) -> Shape {
    let n = if r.chance(70) {
        r.pick(&[
            1, 2, 63, 64, 100, 127, 128, 129, 200, 255, 256, 257, 300, 511, 512, 1000, 4095, 4096,
            4097, 8192, 65535, 65536, 65537, 70000,
        ])
    } else {
        1 + r.below(70_000) as u32
    };
    let size = r.pick(&[1u32, 1, 1, 2, 3, 4, 16]);
    let up = r.chance(70);
    let delta = if up { size } else { size.wrapping_neg() };
    let first = r.pick(&[
        0u32,
        0,
        1,
        5,
        -3i32 as u32,
        1000,
        0x7FFF_FFF0,
        -256i32 as u32,
    ]);
    let last = first.wrapping_add(n.wrapping_mul(delta));
    let start = match r.below(20) {
        0..=13 => Start::K(first),
        14..=16 if i16::try_from(first as i32).is_ok() => Start::Movk(first as i32 as i16),
        14..=16 => Start::K(first),
        17 => Start::User(3),
        18 => Start::Two(first, first),
        _ => Start::Two(first, first.wrapping_add(1)),
    };
    let add = r.pick(&[S_ADD_I32, S_ADD_U32]);
    let step = match r.below(20) {
        0..=8 if up => Step::Sop2 { op: add, k: size },
        0..=8 => Step::Sop2 {
            op: r.pick(&[S_SUB_I32, S_SUB_U32]),
            k: size,
        },
        9 | 10 => Step::Sop2 { op: add, k: delta },
        11..=13 => Step::Addk(delta as i32 as i16),
        14 | 15 => Step::KFirst { op: add, k: delta },
        16 => Step::KFirst {
            op: r.pick(&[S_SUB_I32, S_SUB_U32]),
            k: last,
        },
        17 => Step::Sop2 { op: add, k: 0 },
        _ => Step::User(2),
    };
    // Going up: back while below the last value (or not at it), going down the mirror; at times
    // any relation. Back on SCC clear: the negated relation.
    let signed = r.chance(50);
    let rel = match (r.chance(75), up) {
        (true, true) => r.pick(&[LT, LG, LE]),
        (true, false) => r.pick(&[GT, LG, GE]),
        _ => r.below(6) as u32,
    };
    let scc1 = r.chance(60);
    const NEGATED: [u32; 6] = [LG, EQ, LE, LT, GE, GT];
    const MIRRORED: [u32; 6] = [EQ, LG, LT, LE, GT, GE];
    let rel = if scc1 { rel } else { NEGATED[rel as usize] };
    let kind = if signed { 0 } else { U32 };
    let fits = if signed {
        i16::try_from(last as i32).is_ok()
    } else {
        last <= 0xFFFF
    };
    let test = if fits && r.chance(25) {
        Test::Sopk {
            op: CMPK + kind + rel,
            imm: last as u16,
        }
    } else {
        let k_first = r.chance(25);
        let bound = match r.below(20) {
            0..=12 => Bound::K(last),
            13..=15 => Bound::Sgpr(last),
            16 | 17 => Bound::User(1),
            _ if memory => Bound::Memory,
            _ => Bound::User(1),
        };
        let rel = if k_first { MIRRORED[rel as usize] } else { rel };
        Test::Sopc {
            op: kind + rel,
            bound,
            k_first,
        }
    };
    let probe = r
        .chance(15)
        .then(|| r.pick(&[0, 1, 2, delta, delta.wrapping_mul(2)]));
    Shape {
        start,
        step,
        probe,
        test,
        scc1,
        lanes_if: r.chance(30),
        second_back: r.chance(4),
    }
}

/// `count` programs at random from `seed`: a loop, or two nested, in a pixel, vertex or
/// compute program.
fn random_programs(seed: u64, count: usize) -> Vec<(Vec<u32>, Stage, Vec<(usize, Shape)>)> {
    let mut r = Rng(seed);
    (0..count)
        .map(|_| {
            let stage = r.pick(&[
                Stage::Pixel,
                Stage::Pixel,
                Stage::Pixel,
                Stage::Vertex,
                Stage::Compute,
            ]);
            let memory = stage == Stage::Compute;
            let outer = random_shape(&mut r, memory);
            let inner = r.chance(25).then(|| random_shape(&mut r, memory));
            let (words, loops) = program(&outer, inner.as_ref());
            (words, stage, loops)
        })
        .collect()
}

/// `VICTORY_LOOP_TRIPS=0` translates exactly as before the change ([`old_loop_cap`]): the same
/// DXIL and the same caps for fixed loops of 256 and 64 iterations, loops bounded by data,
/// nested loops, and 300 seeded programs of loops of other shapes too; with a limit
/// `VICTORY_SHADER_LOOP_LIMIT` names as well.
#[test]
fn the_undo_switch_translates_as_before() {
    let mut programs = vec![
        (one(&counted(256)).0, Stage::Pixel),
        (one(&counted(64)).0, Stage::Pixel),
        (one(&bounded(Bound::User(1))).0, Stage::Pixel),
        (one(&bounded(Bound::Memory)).0, Stage::Compute),
        (program(&counted(4), Some(&counted(256))).0, Stage::Pixel),
        (
            program(&bounded(Bound::User(1)), Some(&counted(512))).0,
            Stage::Pixel,
        ),
        (one(&counted(512)).0, Stage::Vertex),
        (one(&counted(8192)).0, Stage::Compute),
    ];
    programs.extend(
        random_programs(0x7419_ab05_33c1_d2e1, 300)
            .into_iter()
            .map(|(words, stage, _)| (words, stage)),
    );
    for (n, (words, stage)) in programs.iter().enumerate() {
        let old = lowered(words, *stage, Mode::Old, None);
        assert!(old.dxil.is_ok(), "program {n}: {:?}", old.dxil);
        assert!(!old.caps.is_empty(), "program {n}: no loop");
        assert_eq!(lowered(words, *stage, Mode::Off, None), old, "program {n}");
        let named = Some(100);
        let old = lowered(words, *stage, Mode::Old, named);
        assert_eq!(
            lowered(words, *stage, Mode::Off, named),
            old,
            "program {n}, named"
        );
    }
}

/// A pixel loop of 256 or 512 iterations the program fixes runs them all: its cap is its count,
/// where the old code cut it at 128, and the translation is the one the old code gives with
/// every loop capped at that count. So in a vertex program (512; 256 before) and a compute one
/// (8,192; 4,096 before).
#[test]
fn a_fixed_loop_past_its_stages_cap_runs_every_iteration() {
    for (n, stage) in [
        (256, Stage::Pixel),
        (512, Stage::Pixel),
        (512, Stage::Vertex),
        (8192, Stage::Compute),
    ] {
        let (words, at) = one(&counted(n));
        assert_eq!(trip_at(&words, at), Some(n));
        let old = lowered(&words, stage, Mode::Old, None);
        let on = lowered(&words, stage, Mode::On, None);
        assert_eq!(old.caps, [(at, stage.cap())].into(), "{n} {stage:?}");
        assert_eq!(on.caps, [(at, n)].into(), "{n} {stage:?}");
        assert!(on.dxil.is_ok());
        assert_ne!(on.dxil, old.dxil, "{n} {stage:?}");
        assert_eq!(
            on.dxil,
            lowered(&words, stage, Mode::Old, Some(n)).dxil,
            "{n} {stage:?}: not the old translation capped at {n}"
        );
    }
}

/// A fixed loop of more than [`TRIP_CEILING`] iterations keeps the stage's cap; one of exactly
/// that many runs them all.
#[test]
fn a_fixed_loop_past_the_ceiling_keeps_the_cap() {
    let (words, at) = one(&counted(TRIP_CEILING + 1));
    assert_eq!(trip_at(&words, at), None);
    let old = lowered(&words, Stage::Pixel, Mode::Old, None);
    assert_eq!(old.caps, [(at, 128)].into());
    assert_eq!(lowered(&words, Stage::Pixel, Mode::On, None), old);
    let (words, at) = one(&counted(TRIP_CEILING));
    assert_eq!(trip_at(&words, at), Some(TRIP_CEILING));
    let on = lowered(&words, Stage::Pixel, Mode::On, None);
    assert_eq!(on.caps, [(at, TRIP_CEILING)].into());
    let capped = lowered(&words, Stage::Pixel, Mode::Old, Some(TRIP_CEILING));
    assert_eq!(on.dxil, capped.dxil);
}

/// The negative control: a loop with its bound from user data (a root constant) or from title
/// memory (in a compute program, the stage that reads it), or its start or step from user data,
/// keeps the cap: the translation is the old one. The same loops with their bound a constant
/// past the cap do not.
#[test]
fn a_loop_bounded_by_data_keeps_the_cap() {
    let data = [
        (bounded(Bound::User(1)), Stage::Pixel),
        (bounded(Bound::Memory), Stage::Compute),
        (
            Shape {
                start: Start::User(3),
                ..counted(256)
            },
            Stage::Pixel,
        ),
        (
            Shape {
                step: Step::User(2),
                ..counted(256)
            },
            Stage::Pixel,
        ),
    ];
    for (s, stage) in data {
        let (words, at) = one(&s);
        assert_eq!(trip_at(&words, at), None, "{s:?}");
        let old = lowered(&words, stage, Mode::Old, None);
        assert!(old.dxil.is_ok(), "{s:?}: {:?}", old.dxil);
        assert_eq!(old.caps, [(at, stage.cap())].into(), "{s:?}");
        assert_eq!(lowered(&words, stage, Mode::On, None), old, "{s:?}");
    }
    for (n, stage) in [(256, Stage::Pixel), (8192, Stage::Compute)] {
        let (words, at) = one(&bounded(Bound::Sgpr(n)));
        let on = lowered(&words, stage, Mode::On, None);
        assert_eq!(on.caps, [(at, n)].into());
    }
}

/// A fixed loop of 64 iterations, under every stage's cap: [`constant_trip`] reads its count,
/// and the translation is the old one either way.
#[test]
fn a_fixed_loop_of_64_is_the_same_either_way() {
    let (words, at) = one(&counted(64));
    assert_eq!(trip_at(&words, at), Some(64));
    for stage in [Stage::Pixel, Stage::Vertex, Stage::Compute] {
        let old = lowered(&words, stage, Mode::Old, None);
        assert_eq!(old.caps, [(at, stage.cap())].into());
        assert_eq!(lowered(&words, stage, Mode::On, None), old, "{stage:?}");
        assert_eq!(lowered(&words, stage, Mode::Off, None), old, "{stage:?}");
    }
}

/// A limit `VICTORY_SHADER_LOOP_LIMIT` names still applies to every loop, one the program fixes
/// at 256 iterations too, below or above that count.
#[test]
fn a_named_loop_limit_still_applies_to_every_loop() {
    let (words, at) = one(&counted(256));
    for named in [100, 1000] {
        let on = lowered(&words, Stage::Pixel, Mode::On, Some(named));
        assert_eq!(on.caps, [(at, named)].into());
        assert_eq!(on, lowered(&words, Stage::Pixel, Mode::Old, Some(named)));
    }
}

/// Nested loops each take their own count: 4 outer iterations of 256 inner ones keep the outer
/// loop's cap and lift the inner one's; 300 of 64 the other way round.
#[test]
fn nested_loops_take_their_own_counts() {
    for (outer, inner) in [(4, 256), (300, 64), (256, 256)] {
        let (words, loops) = program(&counted(outer), Some(&counted(inner)));
        let ats = [loops[0].0, loops[1].0];
        assert_eq!(trip_at(&words, ats[0]), Some(outer));
        assert_eq!(trip_at(&words, ats[1]), Some(inner));
        let old = lowered(&words, Stage::Pixel, Mode::Old, None);
        let on = lowered(&words, Stage::Pixel, Mode::On, None);
        assert_eq!(old.caps, [(ats[0], 128), (ats[1], 128)].into());
        let caps = [(ats[0], outer.max(128)), (ats[1], inner.max(128))];
        assert_eq!(on.caps, caps.into(), "{outer} x {inner}");
        assert_ne!(on.dxil, old.dxil);
    }
    let (words, _) = program(&counted(256), Some(&counted(256)));
    let on = lowered(&words, Stage::Pixel, Mode::On, None);
    assert_eq!(
        on.dxil,
        lowered(&words, Stage::Pixel, Mode::Old, Some(256)).dxil
    );
}

/// Loops of shapes [`constant_trip`] does not cover keep the cap, though they run 256 times: two
/// back edges, a test at the top (the back edge a jump), a counter in a VGPR.
#[test]
fn loops_of_other_shapes_keep_the_cap() {
    let two_backs = one(&Shape {
        second_back: true,
        ..counted(256)
    });
    let mut a = Asm::default();
    a.sop1(S_MOV_B32, 10, Src::K(0));
    let top = a.here();
    a.sopc(U32 + GE, Src::S(10), Src::K(256));
    let out = a.forward(S_CBRANCH_SCC1);
    a.0.push(BODY);
    a.sop2(S_ADD_I32, 10, Src::S(10), Src::K(1));
    a.branch(S_BRANCH, top);
    a.land(out);
    let top_tested = (a.end(), top);
    let mut a = Asm::default();
    a.0.push(0x7E04_0280); // v_mov_b32 v2, 0
    let vgpr = a.here();
    a.0.push(BODY);
    a.0.push(0x4A04_0481); // v_add_nc_u32 v2, 1, v2
    a.0.extend([0x7D88_04FF, 256]); // v_cmp_gt_u32 vcc_lo, 256, v2
    a.branch(S_CBRANCH_VCCNZ, vgpr);
    let vgpr_counter = (a.end(), vgpr);
    for (what, (words, at)) in [
        ("two back edges", two_backs),
        ("tested at the top", top_tested),
        ("a VGPR counter", vgpr_counter),
    ] {
        assert_eq!(trip_at(&words, at), None, "{what}");
        let old = lowered(&words, Stage::Pixel, Mode::Old, None);
        assert!(old.dxil.is_ok(), "{what}: {:?}", old.dxil);
        assert_eq!(old.caps, [(at, 128)].into(), "{what}");
        assert_eq!(lowered(&words, Stage::Pixel, Mode::On, None), old, "{what}");
    }
}

/// [`constant_trip`] reads the counts of the shapes it covers: up and down, signed and not,
/// SOPC and SOPK compares, the bound first or in an SGPR, either branch sense, a step other
/// than 1, a value tested that is the counter plus a constant, a branch inside the body, two
/// ways in with one start, a counter that wraps. Each is what running the loop gives.
#[test]
fn constant_trip_reads_the_counts_of_these_loops() {
    let sopc = |op, bound| Test::Sopc {
        op,
        bound,
        k_first: false,
    };
    let cases = [
        (counted(256), 256),
        (counted(1), 1),
        (
            Shape {
                start: Start::Movk(0),
                step: Step::Addk(1),
                test: Test::Sopk {
                    op: CMPK + U32 + LT,
                    imm: 300,
                },
                ..counted(0)
            },
            300,
        ),
        (
            Shape {
                start: Start::K(512),
                step: Step::Sop2 {
                    op: S_SUB_I32,
                    k: 1,
                },
                test: sopc(U32 + LG, Bound::K(0)),
                ..counted(0)
            },
            512,
        ),
        (
            Shape {
                start: Start::K(256),
                step: Step::Addk(-1),
                test: sopc(GT, Bound::K(0)),
                ..counted(0)
            },
            256,
        ),
        (
            Shape {
                test: Test::Sopc {
                    op: U32 + GT,
                    bound: Bound::K(256),
                    k_first: true,
                },
                ..counted(0)
            },
            256,
        ),
        (bounded(Bound::Sgpr(256)), 256),
        (
            Shape {
                test: sopc(U32 + GE, Bound::K(256)),
                scc1: false,
                ..counted(0)
            },
            256,
        ),
        (
            Shape {
                step: Step::Sop2 {
                    op: S_ADD_U32,
                    k: 4,
                },
                ..counted(1024)
            },
            256,
        ),
        (
            Shape {
                start: Start::Movk(-256),
                step: Step::Addk(1),
                test: sopc(LT, Bound::K(0)),
                ..counted(0)
            },
            256,
        ),
        (
            Shape {
                probe: Some(2),
                ..counted(258)
            },
            257,
        ),
        (
            Shape {
                lanes_if: true,
                ..counted(256)
            },
            256,
        ),
        (
            Shape {
                start: Start::Two(5, 5),
                ..counted(261)
            },
            256,
        ),
        (
            Shape {
                start: Start::K(0xFFFF_FF00),
                test: sopc(U32 + LG, Bound::K(0)),
                ..counted(0)
            },
            256,
        ),
        (
            Shape {
                step: Step::KFirst {
                    op: S_ADD_I32,
                    k: 1,
                },
                ..counted(512)
            },
            512,
        ),
        (counted(TRIP_CEILING), TRIP_CEILING),
    ];
    for (s, n) in cases {
        assert_eq!(s.runs(), Some(n), "{s:?} runs");
        let (words, at) = one(&s);
        assert_eq!(trip_at(&words, at), Some(n), "{s:?}");
    }
}

/// [`constant_trip`] refuses the loops it does not cover, whatever they run: a bound, start or
/// step from data, two ways in with two starts, a step of 0 or of a constant minus the counter,
/// more iterations than [`TRIP_CEILING`], a loop that never leaves, and a second back edge.
#[test]
fn constant_trip_refuses_the_others() {
    let shapes = [
        bounded(Bound::User(1)),
        bounded(Bound::Memory),
        Shape {
            start: Start::User(3),
            ..counted(256)
        },
        Shape {
            step: Step::User(2),
            ..counted(256)
        },
        Shape {
            start: Start::Two(0, 1),
            ..counted(256)
        },
        Shape {
            step: Step::Sop2 {
                op: S_ADD_I32,
                k: 0,
            },
            ..counted(256)
        },
        Shape {
            step: Step::KFirst {
                op: S_SUB_I32,
                k: 300,
            },
            ..counted(256)
        },
        counted(TRIP_CEILING + 1),
        Shape {
            step: Step::Sop2 {
                op: S_ADD_I32,
                k: 2,
            },
            test: Test::Sopc {
                op: U32 + LG,
                bound: Bound::K(7),
                k_first: false,
            },
            ..counted(0)
        },
        Shape {
            second_back: true,
            ..counted(256)
        },
    ];
    for s in shapes {
        assert_eq!(s.expected(), None, "{s:?}");
        let (words, at) = one(&s);
        assert_eq!(trip_at(&words, at), None, "{s:?}");
    }
}

/// 300 seeded programs of one loop or two nested, of the shapes above at random: what
/// [`constant_trip`] reads of each loop is what running it gives, where it covers the shape;
/// with the switch on each loop's cap is the stage's or that count, the larger; the translation
/// changes exactly where a cap does, and is then the old one capped at that count. A limit
/// `VICTORY_SHADER_LOOP_LIMIT` names applies to every loop.
#[test]
fn seeded_loops_get_their_own_counts_where_the_program_fixes_them() {
    let (mut lifted, mut kept) = (0, 0);
    for (n, (words, stage, loops)) in random_programs(0x5eed_1f00_b0a7_c0de, 300)
        .into_iter()
        .enumerate()
    {
        let old = lowered(&words, stage, Mode::Old, None);
        let on = lowered(&words, stage, Mode::On, None);
        assert!(on.dxil.is_ok(), "program {n}: {:?}", on.dxil);
        let mut changed = false;
        for &(at, s) in &loops {
            let want = s.expected();
            assert_eq!(trip_at(&words, at), want, "program {n}: {s:?}");
            assert_eq!(old.caps.get(&at), Some(&stage.cap()), "program {n}");
            let cap = stage.cap().max(want.unwrap_or(0));
            assert_eq!(on.caps.get(&at), Some(&cap), "program {n}: {s:?}");
            changed |= cap != stage.cap();
        }
        assert_eq!(on.dxil != old.dxil, changed, "program {n}");
        if changed {
            lifted += 1;
        } else {
            kept += 1;
        }
        if let [(at, _)] = loops[..]
            && changed
        {
            let capped = lowered(&words, stage, Mode::Old, Some(on.caps[&at]));
            assert_eq!(on.dxil, capped.dxil, "program {n}");
        }
        let named = Some(100);
        let on = lowered(&words, stage, Mode::On, named);
        assert_eq!(on, lowered(&words, stage, Mode::Old, named), "program {n}");
    }
    assert!(lifted >= 30 && kept >= 30, "{lifted} lifted, {kept} kept");
}

/// The switch is on unless `VICTORY_LOOP_TRIPS=0`.
#[test]
fn the_switch_is_on_by_default() {
    if std::env::var_os("VICTORY_LOOP_TRIPS").is_none() {
        assert!(super::loop_trips());
    }
}
