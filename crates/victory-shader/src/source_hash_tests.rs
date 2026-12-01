//! The translator's fingerprint (`build.rs`) leaves its test-only files out: a
//! change to a test keeps the shader cache's translations (Vice-Tay 99a66463,
//! mandy aec6998a9).

use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

fn src() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// The same rule as `build.rs` (and `victory-gpu`'s).
fn test_only(rel: &Path) -> bool {
    rel.iter().any(|part| {
        let part = part.to_string_lossy();
        part == "tests.rs" || part.ends_with("_tests.rs") || part.ends_with("_tests")
    })
}

/// The same FNV-1a, two lanes, as `build.rs`.
fn fnv(state: &mut [u64; 2], bytes: &[u8]) {
    for &b in bytes {
        for (i, s) in state.iter_mut().enumerate() {
            *s ^= u64::from(b) ^ (i as u64 * 0x9e);
            *s = s.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

#[test]
fn test_only_files_are_told_apart() {
    for path in [
        "emit/wave64_tests.rs",
        "tests.rs",
        "emit/tests.rs",
        "emit/lower_tests/case.rs",
    ] {
        assert!(test_only(Path::new(path)), "{path}");
    }
    for path in [
        "emit/lower.rs",
        "emit/mod.rs",
        "ir.rs",
        "emit/bitcode/opt.rs",
        "latests.rs",
    ] {
        assert!(!test_only(Path::new(path)), "{path}");
    }
}

#[test]
fn the_source_hash_leaves_the_test_files_out() {
    let src = src();
    let mut list = Vec::new();
    files(&src, &mut list);
    let all = list.len();
    list.retain(|p| !test_only(p.strip_prefix(&src).unwrap()));
    assert!(list.len() < all, "some test files are left out");
    list.sort();
    let mut state = [0xcbf2_9ce4_8422_2325u64, 0x8422_2325_cbf2_9ce4u64];
    for p in &list {
        let rel = p
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let text = std::fs::read(p).unwrap();
        fnv(&mut state, rel.as_bytes());
        fnv(&mut state, &(text.len() as u64).to_le_bytes());
        fnv(&mut state, &text);
    }
    assert_eq!(
        format!("{:016x}{:016x}", state[0], state[1]),
        env!("VICTORY_SHADER_SOURCE_HASH"),
        "the hash of the translator's sources without its test files"
    );
}

/// Every `mod *_tests;` (and `mod tests;`) declared from its own file is built
/// for tests only, so leaving its file out of the fingerprint never leaves out
/// code that translates.
#[test]
fn every_test_module_file_is_built_for_tests_only() {
    let mut list = Vec::new();
    files(&src(), &mut list);
    let mut seen = 0;
    for p in &list {
        let text = std::fs::read_to_string(p).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        for (i, line) in lines.iter().enumerate() {
            let declared = line
                .trim_start_matches("pub(crate) ")
                .trim_start_matches("pub ");
            if declared.starts_with("mod ")
                && (declared.ends_with("_tests;") || declared == "mod tests;")
            {
                seen += 1;
                let attribute = if i > 0 { lines[i - 1] } else { "" };
                assert!(
                    attribute.starts_with("#[cfg(") && attribute.contains("test"),
                    "{}: `{line}` is not under a `cfg` with `test`, so it can change the translator \
                     while its file is no part of the key",
                    p.display()
                );
            }
        }
    }
    assert!(seen >= 16, "found only {seen} test modules");
}
