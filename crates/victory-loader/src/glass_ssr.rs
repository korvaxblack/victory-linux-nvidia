//! Glass's reflections with the screen-space march (`VICTORY_GLASS_SSR=1`;
//! off without it): one byte of the title's code changed at load.
//!
//! What the title does (game.exe 1.0.2.1, image offsets): its reflection
//! pre-pass selector (+0x35915a0) picks, for each kind of surface, the
//! program its reflection rays start from. It tests a mask of the kind
//! (`1 << kind`: bit 0 opaque, bit 1 glass and other transparent surfaces,
//! bit 2 water) against 5 (`test cl, 5` at +0x3592854). So only opaque
//! surfaces and water take a pre-pass with a march along the screen
//! (`CS_RayPrePass_Opaque_SSR` and water's); glass always takes
//! `CS_RayPrePass_Alpha`, which has none and leaves every ray to the
//! ray-tracing structures.
//!
//! Here the structure builder is off (`VICTORY_BVH_BUILDER`, victory-gpu
//! `pipeline::builder_allowed`), so those rays find nothing, and the program
//! that would give them the sky's light is left out for glass (victory-gpu
//! `draw.rs`, `sky_miss_left_out`): glass's texels of the reflections' image
//! keep whatever it held. Likely the checkered window reflections of the
//! playtests.
//!
//! With the switch, the test's constant becomes 7 (opaque, glass and water),
//! so glass takes `CS_RayPrePass_Alpha_SSR`: its rays march the screen first,
//! as opaque surfaces' do, and those the march resolves take the light seen
//! on screen. Nothing of ours changes: no translation, no shader key, no
//! dispatch of ours. The site's 16 bytes are compared first, by their length
//! and BLAKE3 hash (no bytes of the title are kept here); bytes that differ
//! are left alone and said so (another build of the title).
//!
//! An experiment that changes the picture, so off by default. Ported from
//! ReVIctory (ReTerryDavis/ReVIctory b1d65e8b,
//! `crates/victory-loader/src/glass_ssr.rs`, by zeex64, GPL-3.0), where it is
//! experimental and off by default under the same switch. ReVIctory review
//! 2026-12-02.

#[cfg(test)]
thread_local! {
    /// A test's own setting of the switch, for its thread only.
    static TEST_ASKED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    /// What [`say`] said on this thread.
    static SAID: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// A place in the title's code to change: its offset in the image, and the
/// length and BLAKE3 hash (hex) of the bytes there, compared first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    pub at: usize,
    pub len: usize,
    pub hash: &'static str,
}

/// The selector's `test cl, 5` and the instructions after it, up to its
/// conditional jump (game.exe 1.0.2.1).
pub const SITE: Site = Site {
    at: 0x3592854,
    len: 16,
    hash: "f242dfc78d06b9de75fd7ee3ed8cf9db139cf4eb2f6df44a73afc239158df756",
};
/// Where the test's constant is, from the start of the site.
pub const MASK_AT: usize = 2;
/// What it becomes: opaque, glass and water (`0b111`).
pub const MASK_WITH_GLASS: u8 = 0x07;

/// What became of the site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Patched {
    Done,
    /// Its bytes are not the ones expected: left alone.
    Differs,
    Failed(&'static str),
}

/// `VICTORY_GLASS_SSR`: `1` (or ReVIctory's `on`, `true`) asks for the patch;
/// unset or anything else leaves the title as it is.
pub fn parse(set: Option<&str>) -> bool {
    matches!(set.map(str::trim), Some("1" | "on" | "true"))
}

/// The switch, read once.
pub fn asked() -> bool {
    #[cfg(test)]
    if let Some(on) = TEST_ASKED.with(std::cell::Cell::get) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| parse(std::env::var("VICTORY_GLASS_SSR").ok().as_deref()))
}

/// Whether `there` are the bytes `site` expects: of its length, of its hash.
pub fn expected(site: &Site, there: &[u8]) -> bool {
    there.len() == site.len && blake3::hash(there).to_hex().as_str() == site.hash
}

/// Puts the log line for what became of `site` (`None`: the switch is off).
#[cfg(any(windows, test))]
fn say(site: &Site, done: Option<Patched>) {
    let offset = format_args!("{:#x}", site.at);
    let line = match done {
        None => {
            tracing::info!(
                site = %offset,
                "glass SSR: off, the title's reflection pre-pass mask left as it is \
                 (VICTORY_GLASS_SSR=1 turns it on)"
            );
            "off"
        }
        Some(Patched::Done) => {
            tracing::info!(
                site = %offset,
                "glass SSR: the title's reflection pre-pass mask patched, 5 -> 7: glass takes \
                 the screen-space pre-pass (VICTORY_GLASS_SSR)"
            );
            "patched"
        }
        Some(Patched::Differs) => {
            tracing::warn!(
                site = %offset,
                "glass SSR: not patched, the title's bytes there are not the ones expected \
                 (another build?)"
            );
            "another build"
        }
        Some(Patched::Failed(why)) => {
            tracing::warn!(site = %offset, why, "glass SSR: not patched");
            "failed"
        }
    };
    #[cfg(test)]
    SAID.with(|s| s.borrow_mut().push(line));
    #[cfg(not(test))]
    let _ = line;
}

/// Gives the test's constant at `site`, in the image of `size` bytes at
/// `base`, glass's bit, once its bytes are the ones expected. `write` puts a
/// byte at an address (the title's code is not writable as it lies). What
/// became of it, said in the log too.
///
/// # Safety
/// `size` bytes at `base` are mapped and readable, `write` can write the byte
/// it is given, and no thread runs the image's code yet.
#[cfg(any(windows, test))]
unsafe fn patch_with(
    base: usize,
    size: usize,
    site: &Site,
    write: impl FnOnce(usize, u8) -> Result<(), &'static str>,
) -> Patched {
    let done = (|| {
        if site.len <= MASK_AT || site.at.checked_add(site.len).is_none_or(|end| end > size) {
            return Patched::Failed("outside the image");
        }
        let at = base + site.at;
        // SAFETY: inside the mapped image (checked above).
        let there = unsafe { std::slice::from_raw_parts(at as *const u8, site.len) };
        if !expected(site, there) {
            return Patched::Differs;
        }
        match write(at + MASK_AT, MASK_WITH_GLASS) {
            Ok(()) => Patched::Done,
            Err(why) => Patched::Failed(why),
        }
    })();
    say(site, Some(done));
    done
}

/// [`patch_with`] if the switch asks for it; `None` (said in the log) if not,
/// with nothing read or written.
///
/// # Safety
/// As [`patch_with`].
#[cfg(any(windows, test))]
unsafe fn apply_asked_with(
    base: usize,
    size: usize,
    site: &Site,
    write: impl FnOnce(usize, u8) -> Result<(), &'static str>,
) -> Option<Patched> {
    if !asked() {
        say(site, None);
        return None;
    }
    // SAFETY: by the caller.
    Some(unsafe { patch_with(base, size, site, write) })
}

/// Writes `byte` at `at` in the title's code: made writable for this and put
/// back, and the processor told.
///
/// # Safety
/// `at` is in a mapped image whose code no thread runs yet.
#[cfg(windows)]
unsafe fn write_code(at: usize, byte: u8) -> Result<(), &'static str> {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut old = 0;
    // SAFETY: one byte of the mapped image, made writable for this write and
    // put back before any of its code runs.
    unsafe {
        if VirtualProtect(at as *const _, 1, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("Windows would not make it writable");
        }
        (at as *mut u8).write(byte);
        VirtualProtect(at as *const _, 1, old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, 1);
    }
    Ok(())
}

/// Patches `site` in the image of `size` bytes at `base`.
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply(base: usize, size: usize, site: &Site) -> Patched {
    // SAFETY: `patch_with` gives it a byte of the image (by the caller).
    let write = |at: usize, byte: u8| unsafe { write_code(at, byte) };
    // SAFETY: by the caller.
    unsafe { patch_with(base, size, site, write) }
}

/// Patches [`SITE`] if `VICTORY_GLASS_SSR` asks for it; `None` if it does
/// not. Either way the log says what became of it.
///
/// # Safety
/// As [`apply`].
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize) -> Option<Patched> {
    // SAFETY: `patch_with` gives it a byte of the image (by the caller).
    let write = |at: usize, byte: u8| unsafe { write_code(at, byte) };
    // SAFETY: by the caller.
    unsafe { apply_asked_with(base, size, &SITE, write) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny xorshift, seeded.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next() as u8).collect()
        }
    }

    /// The switch set for this thread, for `f`.
    fn with_switch<T>(on: bool, f: impl FnOnce() -> T) -> T {
        let before = TEST_ASKED.with(|a| a.replace(Some(on)));
        let out = f();
        TEST_ASKED.with(|a| a.set(before));
        out
    }

    /// What was said on this thread since the last call.
    fn said() -> Vec<&'static str> {
        SAID.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    /// Bytes of our own standing for the title's at a site (no bytes of the
    /// title): a test's constant of 5 at [`MASK_AT`], the rest made up.
    fn made_up(rng: &mut Rng) -> Vec<u8> {
        let mut bytes = rng.bytes(16);
        bytes[MASK_AT] = 0x05;
        bytes
    }

    /// The site of `bytes` at `at`, its hash computed here.
    fn site_of(at: usize, bytes: &[u8]) -> Site {
        Site {
            at,
            len: bytes.len(),
            hash: Box::leak(blake3::hash(bytes).to_hex().to_string().into_boxed_str()),
        }
    }

    /// A write into a buffer of ours, counted.
    fn plain_write(
        writes: &std::cell::Cell<u32>,
    ) -> impl FnOnce(usize, u8) -> Result<(), &'static str> + '_ {
        move |at, byte| {
            writes.set(writes.get() + 1);
            // SAFETY: inside the test's buffer (the patch checked the range).
            unsafe { (at as *mut u8).write(byte) };
            Ok(())
        }
    }

    /// A patch of a buffer of ours, as the code does it.
    fn patch(image: &mut [u8], site: &Site, writes: &std::cell::Cell<u32>) -> Patched {
        // SAFETY: the buffer is ours, readable and writable.
        unsafe {
            patch_with(
                image.as_mut_ptr() as usize,
                image.len(),
                site,
                plain_write(writes),
            )
        }
    }

    /// The negative control: the patch without its comparison of the bytes.
    fn patch_unchecked(image: &mut [u8], site: &Site, writes: &std::cell::Cell<u32>) -> Patched {
        if site.len <= MASK_AT
            || site
                .at
                .checked_add(site.len)
                .is_none_or(|end| end > image.len())
        {
            return Patched::Failed("outside the image");
        }
        let at = image.as_mut_ptr() as usize + site.at;
        match plain_write(writes)(at + MASK_AT, MASK_WITH_GLASS) {
            Ok(()) => Patched::Done,
            Err(why) => Patched::Failed(why),
        }
    }

    #[test]
    fn the_switch() {
        for (set, on) in [
            (None, false),
            (Some(""), false),
            (Some("0"), false),
            (Some("off"), false),
            (Some("2"), false),
            (Some("yes"), false),
            (Some("1"), true),
            (Some(" 1 "), true),
            (Some("on"), true),
            (Some("true"), true),
        ] {
            assert_eq!(parse(set), on, "{set:?}");
        }
        assert!(with_switch(true, asked));
        assert!(!with_switch(false, asked));
    }

    /// The site is a place, a length and a hash: no bytes of the title. The
    /// hash is the BLAKE3 of ReVIctory's 16-byte constant, computed in the
    /// porting session.
    #[test]
    fn the_site_is_a_hash() {
        assert_eq!((SITE.at, SITE.len), (0x3592854, 16));
        assert!(
            SITE.hash.len() == 64
                && SITE
                    .hash
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );
        const { assert!(MASK_AT < SITE.len) };
        assert_eq!(MASK_WITH_GLASS, 0b111);
    }

    /// On, with the bytes expected: exactly one byte changes, the test's
    /// constant at the site, from 5 to 7; it is said; a second patch sees
    /// bytes that differ and changes nothing.
    #[test]
    fn on_and_matching_changes_the_one_byte() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for round in 0..3000 {
            let len = 16 + rng.below(4096);
            let mut image = rng.bytes(len);
            let at = rng.below(len - 15);
            let bytes = made_up(&mut rng);
            image[at..at + 16].copy_from_slice(&bytes);
            let site = site_of(at, &bytes);
            let before = image.clone();
            let writes = std::cell::Cell::new(0);
            let done = with_switch(true, || {
                // SAFETY: the buffer is ours.
                unsafe {
                    apply_asked_with(
                        image.as_mut_ptr() as usize,
                        image.len(),
                        &site,
                        plain_write(&writes),
                    )
                }
            });
            assert_eq!(done, Some(Patched::Done), "round {round}");
            assert_eq!(said(), ["patched"]);
            assert_eq!(writes.get(), 1);
            let changed: Vec<usize> = (0..len).filter(|&i| image[i] != before[i]).collect();
            assert_eq!(changed, [at + MASK_AT], "round {round}");
            assert_eq!((before[at + MASK_AT], image[at + MASK_AT]), (0x05, 0x07));
            let once = image.clone();
            assert_eq!(patch(&mut image, &site, &writes), Patched::Differs);
            assert_eq!(said(), ["another build"]);
            assert_eq!((image, writes.get()), (once, 1));
        }
    }

    /// Off: the image is as it was, nothing is written, and that it is off is
    /// said; the same as before the patch existed, when nothing was called.
    #[test]
    fn off_leaves_the_image_untouched() {
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        for round in 0..3000 {
            let len = 16 + rng.below(4096);
            let mut image = rng.bytes(len);
            let at = rng.below(len - 15);
            let bytes = made_up(&mut rng);
            // Half of them hold the expected bytes, half do not.
            if round % 2 == 0 {
                image[at..at + 16].copy_from_slice(&bytes);
            }
            let site = site_of(at, &bytes);
            let before = image.clone();
            let writes = std::cell::Cell::new(0);
            let done = with_switch(false, || {
                // SAFETY: the buffer is ours.
                unsafe {
                    apply_asked_with(
                        image.as_mut_ptr() as usize,
                        image.len(),
                        &site,
                        plain_write(&writes),
                    )
                }
            });
            assert_eq!(done, None);
            assert_eq!(said(), ["off"]);
            assert_eq!((&image, writes.get()), (&before, 0), "round {round}");
        }
        // Not even a site outside the image is looked at.
        let mut image = vec![0u8; 8];
        let writes = std::cell::Cell::new(0);
        let done = with_switch(false, || {
            // SAFETY: the buffer is ours; nothing is read when off.
            unsafe {
                apply_asked_with(
                    image.as_mut_ptr() as usize,
                    image.len(),
                    &SITE,
                    plain_write(&writes),
                )
            }
        });
        assert_eq!((done, said(), writes.get()), (None, vec!["off"], 0));
    }

    /// Bytes that differ (another build): every image of a seeded set is left
    /// as it was, nothing written, and that is said. `Err` names the first
    /// case that was not.
    fn another_build_left_alone(
        patch: impl Fn(&mut [u8], &Site, &std::cell::Cell<u32>) -> Patched,
    ) -> Result<(), String> {
        let mut rng = Rng(0xd1b5_4a32_d192_ed03);
        let mut cases: Vec<(Vec<u8>, Site)> = Vec::new();
        // Each one of the 16 bytes changed, by every bit.
        let bytes = made_up(&mut rng);
        for i in 0..16 {
            for bit in 0..8 {
                let mut image = rng.bytes(64);
                image[24..40].copy_from_slice(&bytes);
                image[24 + i] ^= 1 << bit;
                cases.push((image, site_of(24, &bytes)));
            }
        }
        // The expected bytes one place off, and seeded images of other bytes.
        let mut image = rng.bytes(64);
        image[25..41].copy_from_slice(&bytes);
        cases.push((image, site_of(24, &bytes)));
        for _ in 0..3000 {
            let len = 16 + rng.below(512);
            let at = rng.below(len - 15);
            let bytes = made_up(&mut rng);
            cases.push((rng.bytes(len), site_of(at, &bytes)));
        }
        for (n, (mut image, site)) in cases.into_iter().enumerate() {
            let before = image.clone();
            let writes = std::cell::Cell::new(0);
            let done = patch(&mut image, &site, &writes);
            if done != Patched::Differs || image != before || writes.get() != 0 {
                return Err(format!("case {n}: {done:?}, {} writes", writes.get()));
            }
        }
        Ok(())
    }

    #[test]
    fn another_build_is_left_alone_and_said() {
        said();
        assert_eq!(another_build_left_alone(patch), Ok(()));
        let lines = said();
        assert!(lines.len() > 3000 && lines.iter().all(|l| *l == "another build"));
        // The same through the switch.
        let mut image = vec![0x05u8; 64];
        let writes = std::cell::Cell::new(0);
        let site = site_of(8, &made_up(&mut Rng(7)));
        let done = with_switch(true, || {
            // SAFETY: the buffer is ours.
            unsafe {
                apply_asked_with(
                    image.as_mut_ptr() as usize,
                    image.len(),
                    &site,
                    plain_write(&writes),
                )
            }
        });
        assert_eq!(
            (done, said(), writes.get()),
            (Some(Patched::Differs), vec!["another build"], 0)
        );
        assert_eq!(image, vec![0x05u8; 64]);
    }

    /// The negative control: a patch that does not compare the bytes fails
    /// the test above.
    #[test]
    fn a_patch_without_the_comparison_fails_another_build() {
        assert!(another_build_left_alone(patch_unchecked).is_err());
    }

    /// A site that does not fit in the image is not read: said, and left.
    #[test]
    fn outside_the_image() {
        let bytes = made_up(&mut Rng(11));
        let writes = std::cell::Cell::new(0);
        for (len, at) in [(15, 0), (16, 1), (64, 49), (64, usize::MAX - 4)] {
            let mut image = vec![0u8; len];
            assert_eq!(
                patch(&mut image, &site_of(at, &bytes), &writes),
                Patched::Failed("outside the image")
            );
            assert_eq!(said(), ["failed"]);
            assert!(image.iter().all(|&b| b == 0));
        }
        assert_eq!(writes.get(), 0);
    }

    /// The real write: into code memory that is not writable as it lies,
    /// whose protection is put back.
    #[cfg(windows)]
    #[test]
    fn the_write_into_read_only_code() {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
            PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery,
        };
        let mut rng = Rng(0x5851_f42d_4c95_7f2d);
        let bytes = made_up(&mut rng);
        let mut other = bytes.clone();
        other[9] ^= 0x40;
        // SAFETY: fresh memory of our own.
        unsafe {
            let place = VirtualAlloc(
                std::ptr::null(),
                0x10000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            ) as *mut u8;
            assert!(!place.is_null());
            let image = rng.bytes(0x10000);
            std::ptr::copy_nonoverlapping(image.as_ptr(), place, image.len());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), place.add(0x1230), 16);
            std::ptr::copy_nonoverlapping(other.as_ptr(), place.add(0x2230), 16);
            let mut old = 0;
            assert!(VirtualProtect(place as *const _, 0x10000, PAGE_EXECUTE_READ, &mut old) != 0);
            let mut before = image.clone();
            before[0x1230..0x1240].copy_from_slice(&bytes);
            before[0x2230..0x2240].copy_from_slice(&other);
            said();
            assert_eq!(
                apply(place as usize, 0x10000, &site_of(0x1230, &bytes)),
                Patched::Done
            );
            assert_eq!(
                apply(place as usize, 0x10000, &site_of(0x2230, &bytes)),
                Patched::Differs
            );
            assert_eq!(said(), ["patched", "another build"]);
            let after = std::slice::from_raw_parts(place, 0x10000);
            let changed: Vec<usize> = (0..0x10000).filter(|&i| after[i] != before[i]).collect();
            assert_eq!(changed, [0x1230 + MASK_AT]);
            assert_eq!(after[0x1230 + MASK_AT], MASK_WITH_GLASS);
            let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
            let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
            assert!(VirtualQuery(place.add(0x1232) as *const _, &mut info, size) != 0);
            assert_eq!(info.Protect, PAGE_EXECUTE_READ);
            VirtualFree(place.cast(), 0, MEM_RELEASE);
        }
    }
}
