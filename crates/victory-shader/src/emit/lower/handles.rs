//! The lowering of resource handles: a heap handle noted for the sampled-texture marks, a
//! descriptor's handle from its table or its root slot, raw buffer twins and their bias
//! (`VICTORY_TWIN_BIAS`), buffer operations through them and descriptor phis. A child module of
//! the lowering so it shares its state; moved out of `lower.rs` whole (the policy's per-file
//! size limit), not changed.

use super::*;

impl<'a> Lower<'a> {
    /// [`super::super::shader::Shader::heap_handle_at`] in the current block; with
    /// [`sampled_marks_on`], a texture's heap index is kept for
    /// [`Lower::mark_sampled`].
    pub(super) fn heap_handle_noted(&mut self, index: V, sampler: bool, per_lane: bool, props: (u32, u32), bounded: bool) -> V {
        let h = self.s.heap_handle_at(self.cur, index, sampler, per_lane, props, bounded);
        // A texture (kinds 1 to 9) that is read, not written (no UAV bit).
        let texture = matches!(props.0 & 0xff, 1..=9) && props.0 & 0x1000 == 0;
        if !sampler && !bounded && texture && sampled_marks_on() {
            self.heap_indices.insert(h, index);
        }
        h
    }

    /// With [`sampled_marks_on`]: sets the bit of the heap slot that texture
    /// handle `h` was picked from in [`super::super::shader::SLOT_SAMPLED`]. The
    /// dword is read first, and the atomic OR runs only for a bit not set
    /// yet: every pixel of a draw reads the same slot, and an atomic on one
    /// address from all of them would queue at the card's cache. A lane that
    /// does not run marking a slot only keeps a texture longer.
    pub(super) fn mark_sampled(&mut self, h: V) {
        use super::super::shader::{SAMPLED_MARKS, SLOT_SAMPLED};
        let Some(&index) = self.heap_indices.get(&h) else {
            return;
        };
        let (i32t, res) = (self.s.t.i32, self.s.t.res_ret);
        let marks = self.s.root_uav_handle(SLOT_SAMPLED);
        let c = self.cur;
        let (k5, k31, k2, one) = (self.s.m.i32(5), self.s.m.i32(31), self.s.m.i32(2), self.s.m.i32(1));
        let last = self.s.m.i32(SAMPLED_MARKS - 1);
        let word = self.s.m.bin(c, Bin::LShr, index, k5);
        let word = self.s.m.bin(c, Bin::And, word, last);
        let byte = self.s.m.bin(c, Bin::Shl, word, k2);
        let shift = self.s.m.bin(c, Bin::And, index, k31);
        let bit = self.s.m.bin(c, Bin::Shl, one, shift);
        let (iu, mask, align) = (self.s.m.undef(i32t), self.s.m.i8(1), self.s.m.i32(4));
        let r = self
            .s
            .op(c, "rawBufferLoad.f32", Attr::ReadOnly, res, 139, &[marks, byte, iu, mask, align]);
        let was = self.s.m.extract(c, r, 0);
        let was = self.as_int(was);
        let has = self.s.m.bin(c, Bin::And, was, bit);
        let zero = self.s.m.i32(0);
        let missing = self.s.m.cmp(c, pred::EQ, has, zero);
        let at = self.begin_guarded(Some(missing));
        let or = self.s.m.i32(2);
        self.s
            .op(self.cur, "atomicBinOp.i32", Attr::NoUnwind, i32t, 78, &[marks, or, byte, iu, iu, bit]);
        self.end_guarded(at, &[]);
    }

    /// A handle for the descriptor `src` read at `site`.
    pub(super) fn handle(
        &mut self,
        site: Site,
        src: &Source,
        sampler: bool,
        props: (u32, u32),
    ) -> Result<V, Why> {
        match src {
            Source::Loaded { load, first } => {
                let key = (self.cur, *load, *first, sampler, props);
                if let Some(&h) = self.handles.get(&key) {
                    return Ok(h);
                }
                let index = self.heap_index(*load, *first, sampler)?;
                // A waterfall loop's load at the first lane's offset reads
                // each lane's own entry (see `resource::Waterfall`).
                let per_lane = self.x.res.waterfall.loads.contains(load);
                let h = self.twin_handle(src, index, sampler, per_lane, props);
                self.handles.insert(key, h);
                Ok(h)
            }
            Source::Constant(words) if sampler => {
                let n = self.register_sampler(words, props.0 & 0x8000 != 0)?;
                Ok(self.s.sampler_handle(self.cur, n))
            }
            Source::Constant(_) => Err("a constant resource descriptor"),
            Source::Built { .. } if self.root_copy.is_some() => self.root_copy.ok_or("no copy"),
            Source::Built { address, .. } => {
                let rp = *self
                    .x
                    .native
                    .layout
                    .get(address.param)
                    .ok_or("a descriptor built around a table in the code")?;
                let kind = self
                    .x
                    .native
                    .used
                    .iter()
                    .find(|u| u.user_data == rp.user_data)
                    .map(|u| u.kind);
                match (rp.root, kind, props.0) {
                    (RootType::Descriptor, Some(ResourceType::Cbv) | None, 13) => {
                        Ok(self.s.root_cbv_handle(rp.slot))
                    }
                    (RootType::Descriptor, Some(ResourceType::Srv), 11) => {
                        Ok(self.s.root_srv_handle(rp.slot))
                    }
                    // A root UAV: a raw buffer whether the access reads
                    // (11) or writes (11 with the UAV bit). Indexed
                    // accesses reach here as raw ones at index times the
                    // entry's stride (`buffer`).
                    (RootType::Descriptor, Some(ResourceType::Uav), 11 | 0x100b) => {
                        Ok(self.s.root_uav_handle(rp.slot))
                    }
                    (RootType::Descriptor, Some(ResourceType::Srv), 0x100b) => {
                        Err("a write through a root SRV")
                    }
                    _ => Err("a typed root view"),
                }
            }
            Source::Phi { block, args } => {
                let _ = site;
                let phi = self.descriptor_phi(*block, args, sampler, 8)?;
                Ok(self.twin_handle(src, phi, sampler, false, props))
            }
            Source::Select { scc, args } => {
                // The heap index of each choice, picked by SCC (uniform).
                let [
                    Source::Loaded { load: a, first: fa },
                    Source::Loaded { load: b, first: fb },
                ] = args[..]
                else {
                    return Err("a descriptor chosen by a condition");
                };
                let cond = match self.get(*scc)? {
                    Val::Bit(x) => x,
                    _ => return Err("SCC without a value"),
                };
                let set = self.heap_index(a, fa, sampler)?;
                let clear = self.heap_index(b, fb, sampler)?;
                let index = self.s.m.select(self.cur, cond, set, clear);
                Ok(self.twin_handle(src, index, sampler, false, props))
            }
            Source::Fetched { .. } | Source::Lanes { .. } | Source::LanePhi { .. } => {
                // A descriptor each lane has its own of (a waterfall loop
                // reads it from the first active lane): each lane's heap
                // index, non-uniform.
                let index = self.lane_heap_index(src, sampler)?;
                Ok(self.twin_handle(src, index, sampler, true, props))
            }
        }
    }

    /// The heap index to read descriptor `src` at, `index` being the title's:
    /// for a buffer read as raw bytes, through a table or picked from the
    /// heap itself (or picked and read as a constant buffer), the host's raw
    /// twin of that slot ([`super::super::shader::raw_views`]), whose reads end where
    /// the view does. Everything else (textures, typed buffers, tables'
    /// constant buffers) stays in place. And whether it is a twin's (inside
    /// the host's heap), and with [`super::super::shader::twin_bias_on`] the bytes
    /// the twin begins before the view ([`Lower::twin_bias_of`]).
    ///
    /// Tables too: a view that does not begin on 16 bytes cannot be raw, and
    /// a pixel program of the main pass (3711fdad456538a1, stopped at in the
    /// device losses of runs n03 and n04) reads a structured one of 8 byte
    /// elements at 8 as raw bytes per lane.
    pub(super) fn raw_twin(
        &mut self,
        src: &Source,
        index: V,
        sampler: bool,
        props: (u32, u32),
    ) -> (V, bool, Option<V>) {
        // Raw and constant buffers (DXIL resource kinds 11 and 13).
        const RAW: u32 = 11;
        const CONSTANT: u32 = 13;
        let first = super::super::shader::raw_views();
        let picked = |leaf: &&Source| {
            let (Source::Loaded { load, .. } | Source::Fetched { load, .. }) = leaf else {
                return false;
            };
            self.scalar
                .get(load)
                .and_then(|a| self.x.native.layout.get(a.param))
                .is_some_and(|p| {
                    p.root == RootType::ResourceHeap || (p.root == RootType::Table && props.0 & 0xFF == RAW)
                })
        };
        if first == 0 || sampler || !matches!(props.0 & 0xFF, RAW | CONSTANT) || !src.leaves().iter().all(picked) {
            return (index, false, None);
        }
        let c = self.cur;
        let (last, first) = (self.s.m.i32(first - 1), self.s.m.i32(first));
        let i32t = self.s.t.i32;
        // (As `dx.op.binary` UMin, see `heap_handle`.)
        let index = self.s.op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[index, last]);
        self.s.m.tag(index, Tag::Clamp);
        let bias = super::super::shader::twin_bias_on().then(|| self.twin_bias_of(index));
        (self.s.m.bin(c, Bin::Or, index, first), true, bias)
    }

    /// The bytes the raw twin of title slot `slot` (inside the heap already) begins before the
    /// slot's view: bits 24..27 of the host's word for the slot
    /// ([`super::super::shader::VIEW_BIAS_MASK`]), read in the current block at the index the twin is
    /// picked at, whatever chose that index. Read from [`super::super::shader::SLOT_TABLE_STRIDES`],
    /// the table of [`super::super::shader::SLOT_STRIDES`] without the host's sweep of the whole heap.
    /// (ProjectLeonida/mandy 1bb188cf5.)
    pub(super) fn twin_bias_of(&mut self, slot: V) -> V {
        let c = self.cur;
        let i32t = self.s.t.i32;
        let slot = if super::super::shader::raw_views() > super::super::shader::SLOT_STRIDES_COUNT {
            let last = self.s.m.i32(super::super::shader::SLOT_STRIDES_COUNT - 1);
            let v = self
                .s
                .op(c, "binary.i32", Attr::ReadNone, i32t, 40, &[slot, last]);
            self.s.m.tag(v, Tag::Clamp);
            v
        } else {
            slot
        };
        let two = self.s.m.i32(2);
        let byte = self.s.m.bin(c, Bin::Shl, slot, two);
        let h = self.s.root_srv_handle(super::super::shader::SLOT_TABLE_STRIDES);
        let (iu, mask, align) = (self.s.m.undef(i32t), self.s.m.i8(1), self.s.m.i32(4));
        let res = self.s.t.res_ret;
        let r = self.s.op(
            c,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            res,
            139,
            &[h, byte, iu, mask, align],
        );
        let f = self.s.m.extract(c, r, 0);
        let word = self.as_int(f);
        let shift = self.s.m.i32(super::super::shader::VIEW_BIAS_SHIFT);
        let bits = self.s.m.bin(c, Bin::LShr, word, shift);
        let fifteen = self
            .s
            .m
            .i32(super::super::shader::VIEW_BIAS_MASK >> super::super::shader::VIEW_BIAS_SHIFT);
        self.s.m.bin(c, Bin::And, bits, fifteen)
    }

    /// The heap handle of descriptor `src` at title heap index `index`: its raw twin's where
    /// [`Lower::raw_twin`] says, noted with the twin's bias for [`Lower::buffer_op`].
    pub(super) fn twin_handle(
        &mut self,
        src: &Source,
        index: V,
        sampler: bool,
        per_lane: bool,
        props: (u32, u32),
    ) -> V {
        let (index, bounded, bias) = self.raw_twin(src, index, sampler, props);
        let h = self.heap_handle_noted(index, sampler, per_lane, props, bounded);
        if let Some(bias) = bias {
            self.twin_bias.insert(h, bias);
        }
        h
    }

    /// `offset` plus `bias` in `block`, keeping offsets of 32-bit sentinels and negative ones
    /// (`u32::MAX * stride + field`, `x - 4` at `x = 0`) out of bounds instead of wrapping
    /// modulo 2^32 into the bytes before the view (a four-dword access included).
    /// (ProjectLeonida/mandy de66085aa.)
    pub(super) fn add_bias(&mut self, block: usize, offset: V, bias: V) -> V {
        let sum = self.s.m.bin(block, Bin::Add, offset, bias);
        let ceiling = self.s.m.i32(0xFFFF_FFD0);
        let outside = self.s.m.i32(0xFFFF_FFE0);
        let wraps = self.s.m.cmp(block, pred::IUGT, offset, ceiling);
        self.s.m.select(block, wraps, outside, sum)
    }

    /// `offset` plus the bias of the raw twin `h` is, if it is one ([`Lower::twin_handle`]),
    /// in the current block.
    pub(super) fn biased(&mut self, h: V, offset: V) -> V {
        match self.twin_bias.get(&h).copied() {
            Some(bias) => self.add_bias(self.cur, offset, bias),
            None => offset,
        }
    }

    /// `dx.op` call `name` ([`super::super::shader::Shader::op`]) of a raw buffer access: through a
    /// raw twin with a bias ([`Lower::twin_handle`]), its byte offset moved by the bias first.
    /// Every raw load and store and every buffer atomic goes through here: a twin read
    /// without its bias would read bytes from before the view. (ProjectLeonida/mandy
    /// 1bb188cf5.)
    pub(super) fn buffer_op(
        &mut self,
        block: usize,
        name: &str,
        attr: Attr,
        ret: Ty,
        opcode: u32,
        args: &[V],
    ) -> V {
        // The byte offset: rawBufferLoad (139) [h, offset, ..], rawBufferStore (140)
        // [h, offset, ..], atomicCompareExchange (79) [h, c0, c1, c2, ..], atomicBinOp (78)
        // [h, op, c0, ..].
        let at = match opcode {
            139 | 140 | 79 => 1,
            78 => 2,
            _ => return self.s.op(block, name, attr, ret, opcode, args),
        };
        match (
            args.first().and_then(|h| self.twin_bias.get(h)).copied(),
            args.get(at),
        ) {
            (Some(bias), Some(&offset)) => {
                let mut moved = args.to_vec();
                moved[at] = self.add_bias(block, offset, bias);
                self.s.op(block, name, attr, ret, opcode, &moved)
            }
            _ => self.s.op(block, name, attr, ret, opcode, args),
        }
    }

    /// The heap index a descriptor phi picks. Each predecessor computes its
    /// heap index at its end and the join picks one with a phi; a
    /// predecessor whose descriptor is itself chosen by control flow (a
    /// phi of an earlier join, which dominates it) gives that join's phi,
    /// at most `depth` joins deep.
    pub(super) fn descriptor_phi(
        &mut self,
        block: usize,
        args: &[Source],
        sampler: bool,
        depth: u32,
    ) -> Result<V, Why> {
        const WHY: Why = "a descriptor chosen by control flow";
        let p = self.x.p;
        let mut incoming = Vec::new();
        for (&q, arg) in p.blocks[block].preds.iter().zip(args) {
            if self.block[q].is_none() {
                continue;
            }
            let tail = self.tail[q].ok_or(WHY)?;
            let at = self.edges.get(&(q, block)).copied().unwrap_or(tail);
            let index = match arg {
                Source::Loaded { load, first } => {
                    let here = std::mem::replace(&mut self.cur, at);
                    let index = self.heap_index(*load, *first, sampler);
                    self.cur = here;
                    index?
                }
                Source::Phi { block: inner, args: inner_args } if depth > 0 => {
                    self.descriptor_phi(*inner, inner_args, sampler, depth - 1)?
                }
                _ => return Err(WHY),
            };
            incoming.push((index, at));
        }
        let join = self.block[block].ok_or(WHY)?;
        let phi = self.s.m.phi(join, self.s.t.i32);
        self.s.m.set_phi(phi, incoming);
        Ok(phi)
    }
}
