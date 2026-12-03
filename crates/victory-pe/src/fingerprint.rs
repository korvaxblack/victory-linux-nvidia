//! Function fingerprints from an image's exception table (`.pdata`), for the reverse-engineering harness
//! (`study/re-build-spec.md` §2.10, component F): each function's start, its length, and the BLAKE3 of its bytes.
//!
//! These hashes are not masked: no field is cleared, so they identify a function within one build (the same bytes
//! at an offset), and across builds only where its bytes hold no address that moved. Clearing the
//! address-dependent fields needs an instruction decoder, and this crate takes none (the owner's decision 1): the
//! masked, cross-build fingerprint is computed by `scripts/linux/re/ghidra/fingerprint.py` with Ghidra's own
//! decoder, over the same entries, and equals this hash for a function with nothing to clear. Output is local
//! only (docs/reverse-engineering.md); no byte of the image is kept.

use object::pe::IMAGE_DIRECTORY_ENTRY_EXCEPTION;
use object::read::pe::PeFile64;

use crate::PeError;

/// One function of the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionPrint {
    /// Its start, as an offset into the image.
    pub offset: u32,
    /// Its length in bytes.
    pub length: u32,
    /// The first 16 bytes of the BLAKE3 hash of its bytes.
    pub hash: [u8; 16],
}

impl FunctionPrint {
    /// The hash as 32 lower-case hex characters.
    pub fn hex(&self) -> String {
        self.hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The function as a row of the fact file: offset in hex, length in decimal, hash.
    pub fn row(&self) -> String {
        format!("0x{:x}\t{}\t{}", self.offset, self.length, self.hex())
    }
}

/// The head of the fact file `victory re fingerprint` writes: the schema `fingerprints-raw` of
/// `scripts/linux/re/ghidra/facts.py`, whose parser reads it.
pub const TSV_HEAD: &str = "#facts fingerprints-raw 1\noffset\tlength\thash\n";

/// The fact file of a set of prints: the head, then a row a function, each ending in a line end.
pub fn tsv(prints: &[FunctionPrint]) -> String {
    let mut out = String::from(TSV_HEAD);
    for print in prints {
        out.push_str(&print.row());
        out.push('\n');
    }
    out
}

/// One exception-table entry (`IMAGE_RUNTIME_FUNCTION_ENTRY`): begin, end and unwind-information RVAs.
const ENTRY_SIZE: usize = 12;

/// The fingerprints of every function the image's exception table names, in the table's order. `image` is the
/// executable's file. All-zero entries (padding) are skipped; an image without the table has none. An entry
/// that ends before it begins, or whose bytes the file does not hold within one section, makes the table
/// malformed.
pub fn fingerprints(image: &[u8]) -> Result<Vec<FunctionPrint>, PeError> {
    let kind = object::FileKind::parse(image)?;
    if kind != object::FileKind::Pe64 {
        return Err(PeError::Unsupported(format!(
            "expected PE32+, found {kind:?}"
        )));
    }
    let file = PeFile64::parse(image)?;
    let sections = file.section_table();
    let Some(directory) = file.data_directory(IMAGE_DIRECTORY_ENTRY_EXCEPTION) else {
        return Ok(Vec::new());
    };
    let (rva, size) = directory.address_range();
    if rva == 0 || size == 0 {
        return Ok(Vec::new());
    }
    let table = sections
        .pe_data_at(image, rva)
        .and_then(|data| data.get(..size as usize))
        .ok_or_else(|| {
            PeError::Malformed(format!(
                "the exception table at 0x{rva:x} is not in the file"
            ))
        })?;
    let mut prints = Vec::with_capacity(table.len() / ENTRY_SIZE);
    for (i, entry) in table.chunks_exact(ENTRY_SIZE).enumerate() {
        let word = |at: usize| {
            u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]])
        };
        let (begin, end, unwind) = (word(0), word(4), word(8));
        if begin == 0 && end == 0 && unwind == 0 {
            continue;
        }
        if end <= begin {
            return Err(PeError::Malformed(format!(
                "exception table entry {i}: end 0x{end:x} is not after begin 0x{begin:x}"
            )));
        }
        let length = end - begin;
        let bytes = sections
            .pe_data_at(image, begin)
            .and_then(|data| data.get(..length as usize))
            .ok_or_else(|| {
                PeError::Malformed(format!(
                    "exception table entry {i}: 0x{begin:x}..0x{end:x} is not in the file"
                ))
            })?;
        let mut hash = [0u8; 16];
        hash.copy_from_slice(&blake3::hash(bytes).as_bytes()[..16]);
        prints.push(FunctionPrint {
            offset: begin,
            length,
            hash,
        });
    }
    Ok(prints)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MACHINE_AMD64;

    // The synthetic image: headers, .text at RVA 0x1000 (file 0x200, 0x400 bytes), .pdata at RVA 0x2000 (file
    // 0x600, 0x200 bytes). Our own bytes; nothing of any real executable.
    const TEXT_RVA: u32 = 0x1000;
    const TEXT_FILE: usize = 0x200;
    const TEXT_SIZE: usize = 0x400;
    const PDATA_RVA: u32 = 0x2000;
    const PDATA_FILE: usize = 0x600;
    const PDATA_SIZE: usize = 0x200;

    /// A function's bytes: a pattern of the seed, the same one `scripts/linux/re/test_re.py` makes.
    fn body(seed: u8, length: usize) -> Vec<u8> {
        (0..length)
            .map(|i| {
                seed.wrapping_mul(31)
                    .wrapping_add((i as u8).wrapping_mul(7))
                    ^ 0x5A
            })
            .collect()
    }

    fn put(d: &mut [u8], at: usize, bytes: &[u8]) {
        d[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// A minimal PE32+ image whose .text holds `functions` (RVA, bytes) and whose exception table lists them,
    /// then `extra` raw entries (begin, end, unwind).
    fn image(functions: &[(u32, Vec<u8>)], extra: &[[u32; 3]]) -> Vec<u8> {
        let mut d = vec![0u8; PDATA_FILE + PDATA_SIZE];
        put(&mut d, 0, b"MZ");
        put(&mut d, 0x3C, &0x40u32.to_le_bytes());
        put(&mut d, 0x40, b"PE\0\0");
        put(&mut d, 0x44, &MACHINE_AMD64.to_le_bytes());
        put(&mut d, 0x46, &2u16.to_le_bytes()); // sections
        put(&mut d, 0x54, &240u16.to_le_bytes()); // optional header size
        put(&mut d, 0x56, &0x22u16.to_le_bytes()); // executable, large address aware
        let opt = 0x58;
        put(&mut d, opt, &0x20Bu16.to_le_bytes());
        put(&mut d, opt + 24, &0x1_4000_0000u64.to_le_bytes()); // image base
        put(&mut d, opt + 32, &0x1000u32.to_le_bytes()); // section alignment
        put(&mut d, opt + 36, &0x200u32.to_le_bytes()); // file alignment
        put(&mut d, opt + 56, &0x3000u32.to_le_bytes()); // size of image
        put(&mut d, opt + 60, &0x200u32.to_le_bytes()); // size of headers
        put(&mut d, opt + 108, &16u32.to_le_bytes()); // data directories
        let entries = functions.len() + extra.len();
        put(&mut d, opt + 112 + 3 * 8, &PDATA_RVA.to_le_bytes());
        put(
            &mut d,
            opt + 112 + 3 * 8 + 4,
            &((entries * ENTRY_SIZE) as u32).to_le_bytes(),
        );
        let sections = [
            (
                b".text\0\0\0",
                TEXT_RVA,
                TEXT_SIZE,
                TEXT_FILE,
                0x6000_0020u32,
            ),
            (
                b".pdata\0\0",
                PDATA_RVA,
                PDATA_SIZE,
                PDATA_FILE,
                0x4000_0040u32,
            ),
        ];
        for (i, (name, rva, size, file, flags)) in sections.iter().enumerate() {
            let s = opt + 240 + 40 * i;
            put(&mut d, s, &name[..]);
            put(&mut d, s + 8, &(*size as u32).to_le_bytes()); // virtual size
            put(&mut d, s + 12, &rva.to_le_bytes());
            put(&mut d, s + 16, &(*size as u32).to_le_bytes()); // raw size
            put(&mut d, s + 20, &(*file as u32).to_le_bytes());
            put(&mut d, s + 36, &flags.to_le_bytes());
        }
        let mut at = PDATA_FILE;
        for (rva, bytes) in functions {
            put(&mut d, TEXT_FILE + (rva - TEXT_RVA) as usize, bytes);
            let end = rva + bytes.len() as u32;
            for word in [*rva, end, 0x2100] {
                put(&mut d, at, &word.to_le_bytes());
                at += 4;
            }
        }
        for entry in extra {
            for word in entry {
                put(&mut d, at, &word.to_le_bytes());
                at += 4;
            }
        }
        d
    }

    /// The three functions of the shared vector: 48, 69 and 256 bytes.
    fn three() -> Vec<(u32, Vec<u8>)> {
        vec![
            (0x1000, body(1, 48)),
            (0x1030, body(2, 69)),
            (0x1080, body(3, 256)),
        ]
    }

    fn first16(bytes: &[u8]) -> [u8; 16] {
        let mut hash = [0u8; 16];
        hash.copy_from_slice(&blake3::hash(bytes).as_bytes()[..16]);
        hash
    }

    #[test]
    fn walks_the_exception_table_and_hashes_each_functions_bytes() {
        let functions = three();
        let prints = fingerprints(&image(&functions, &[])).unwrap();
        assert_eq!(prints.len(), 3);
        for (print, (rva, bytes)) in prints.iter().zip(&functions) {
            assert_eq!(print.offset, *rva);
            assert_eq!(print.length as usize, bytes.len());
            assert_eq!(print.hash, first16(bytes));
        }
    }

    #[test]
    fn the_same_image_gives_the_same_prints() {
        let a = fingerprints(&image(&three(), &[])).unwrap();
        let b = fingerprints(&image(&three(), &[])).unwrap();
        assert_eq!(a, b);
        // Three different functions, three different hashes.
        assert_ne!(a[0].hash, a[1].hash);
        assert_ne!(a[1].hash, a[2].hash);
    }

    #[test]
    fn a_changed_function_changes_its_hash_and_no_other() {
        let before = fingerprints(&image(&three(), &[])).unwrap();
        let mut changed = three();
        changed[1].1[20] ^= 0x01;
        let after = fingerprints(&image(&changed, &[])).unwrap();
        assert_eq!(before[0], after[0]);
        assert_ne!(before[1].hash, after[1].hash);
        assert_eq!(
            (before[1].offset, before[1].length),
            (after[1].offset, after[1].length)
        );
        assert_eq!(before[2], after[2]);
    }

    #[test]
    fn a_function_moved_whole_keeps_its_hash() {
        // The same bytes elsewhere, in another order: the identity (length, hash) holds, the offset moves.
        let moved = vec![
            (0x1200, body(3, 256)),
            (0x1000, body(1, 48)),
            (0x1100, body(2, 69)),
        ];
        let a = fingerprints(&image(&three(), &[])).unwrap();
        let b = fingerprints(&image(&moved, &[])).unwrap();
        let identity = |p: &FunctionPrint| (p.length, p.hash);
        assert_eq!(identity(&a[2]), identity(&b[0]));
        assert_eq!(identity(&a[0]), identity(&b[1]));
        assert_eq!(identity(&a[1]), identity(&b[2]));
        assert_eq!(
            (b[0].offset, b[1].offset, b[2].offset),
            (0x1200, 0x1000, 0x1100)
        );
    }

    #[test]
    fn padding_entries_are_skipped() {
        let prints = fingerprints(&image(&three(), &[[0, 0, 0]])).unwrap();
        assert_eq!(prints, fingerprints(&image(&three(), &[])).unwrap());
    }

    #[test]
    fn a_malformed_table_is_refused_without_panicking() {
        // An entry that ends where it begins.
        let bad = image(&three(), &[[0x1100, 0x1100, 0x2100]]);
        assert!(matches!(fingerprints(&bad), Err(PeError::Malformed(_))));
        // An entry past the bytes .text holds in the file.
        let bad = image(&three(), &[[0x1300, 0x1500, 0x2100]]);
        assert!(matches!(fingerprints(&bad), Err(PeError::Malformed(_))));
        // An entry outside every section.
        let bad = image(&three(), &[[0x9000, 0x9010, 0x2100]]);
        assert!(matches!(fingerprints(&bad), Err(PeError::Malformed(_))));
        // A table larger than its section.
        let mut bad = image(&three(), &[]);
        put(&mut bad, 0x58 + 112 + 3 * 8 + 4, &0x1000u32.to_le_bytes());
        assert!(matches!(fingerprints(&bad), Err(PeError::Malformed(_))));
        assert!(fingerprints(b"").is_err());
        assert!(fingerprints(b"MZ not really").is_err());
        let mut cut = image(&three(), &[]);
        cut.truncate(0x100);
        assert!(fingerprints(&cut).is_err());
    }

    #[test]
    fn an_image_without_an_exception_table_has_no_functions() {
        let mut d = image(&three(), &[]);
        put(&mut d, 0x58 + 112 + 3 * 8, &[0u8; 8]);
        assert_eq!(fingerprints(&d).unwrap(), Vec::new());
    }

    /// The fact file of the three functions, exactly. `scripts/linux/re/test_re.py` holds the same text: its
    /// parser reads it, and its own walk of the same synthetic image (fpcore.raw_prints) gives the same rows.
    #[test]
    fn the_fact_file_is_the_shared_vector() {
        let prints = fingerprints(&image(&three(), &[[0, 0, 0]])).unwrap();
        assert_eq!(
            tsv(&prints),
            "#facts fingerprints-raw 1\noffset\tlength\thash\n\
             0x1000\t48\t2cdb87a4f1ff1cb5c827577a101cd16e\n\
             0x1030\t69\t925f0e7d3272ac8c8a773c78566835d6\n\
             0x1080\t256\ta18787a7a3ca5a53dc3f8882c6cca7e9\n"
        );
    }

    /// A real MSVC-linked image: the test binary itself. Only on Windows (elsewhere it is not a PE).
    #[cfg(windows)]
    #[test]
    fn the_test_binarys_own_functions() {
        let data = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let info = crate::ImageInfo::parse(&data).unwrap();
        let prints = fingerprints(&data).unwrap();
        assert!(prints.len() > 100, "{} functions", prints.len());
        for pair in prints.windows(2) {
            assert!(
                pair[0].offset + pair[0].length <= pair[1].offset,
                "sorted, not overlapping"
            );
        }
        let last = prints.last().unwrap();
        assert!(last.offset + last.length <= info.size_of_image);
        assert_eq!(fingerprints(&data).unwrap(), prints);
    }
}
