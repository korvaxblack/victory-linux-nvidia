//! The placement table (§2.7): one TOML file a build of the title, a class for each context key and how much
//! evidence it rests on. Hashes and classes only: no chains, no offsets of data, no names. Each hex value is a
//! quoted string of its own, 16 or 32 characters, so no run of hex reaches what the tree's asset policy allows.

use std::fmt::Write as _;

use serde::Deserialize;

use crate::ContextKey;
use crate::classify::{Class, Verdicts};

/// The table format this code writes and reads.
pub const FORMAT: u32 = 1;

/// A placement table.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Table {
    pub format: u32,
    /// 32 hex characters: the first 16 bytes of the BLAKE3 hash of the title's executable.
    pub build: String,
    /// The sessions the table rests on.
    pub sessions: u32,
    #[serde(default, rename = "key")]
    pub keys: Vec<Row>,
}

/// One key's row.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    /// The context key, 16 hex characters.
    pub id: String,
    pub entry: u16,
    pub kind: u32,
    /// `ceil(log2(bytes))` of the key's largest instance.
    pub size_class: u8,
    pub class: u8,
    pub evidence: Counts,
}

/// How much a row rests on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Counts {
    pub instances: u32,
    pub frames: u32,
    pub sessions: u32,
}

/// Why a table could not be read.
#[derive(Debug)]
pub enum TableError {
    Toml(toml::de::Error),
    /// A field holds what the format does not allow.
    Invalid(String),
}

impl std::fmt::Display for TableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TableError::Toml(e) => write!(f, "{e}"),
            TableError::Invalid(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for TableError {}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Row {
    /// The row's key.
    pub fn key(&self) -> ContextKey {
        ContextKey(u64::from_str_radix(&self.id, 16).unwrap_or(0))
    }

    /// The row's class.
    pub fn class(&self) -> Class {
        Class::from_raw(self.class).unwrap_or(Class::Unknown)
    }
}

impl Table {
    /// The table of `verdicts` for the build `build` (the record files' header field). The key 0 (no title
    /// frame at the entry point) and keys no chunk was seen with are left out. Rows are in key order.
    pub fn from_verdicts(build: &[u8; 16], verdicts: &Verdicts) -> Table {
        let keys = verdicts
            .keys
            .iter()
            .filter(|(key, v)| key.0 != 0 && v.class != Class::Unknown)
            .map(|(key, v)| Row {
                id: format!("{:016x}", key.0),
                entry: v.evidence.entry,
                kind: v.evidence.kind,
                size_class: v.evidence.size_class(),
                class: v.class as u8,
                evidence: Counts {
                    instances: v.evidence.instances,
                    frames: v.evidence.frames,
                    sessions: v.evidence.sessions,
                },
            })
            .collect();
        Table {
            format: FORMAT,
            build: crate::format::hex(build),
            sessions: verdicts.sessions,
            keys,
        }
    }

    /// The file's text, laid out as §2.7.
    pub fn to_toml(&self) -> String {
        let mut out = format!(
            "format = {}\nbuild = \"{}\"\nsessions = {}\n",
            self.format, self.build, self.sessions
        );
        for row in &self.keys {
            let Counts {
                instances,
                frames,
                sessions,
            } = row.evidence;
            let _ = write!(
                out,
                "\n[[key]]\nid = \"{}\"\nentry = {}\nkind = {}\nsize_class = {}\nclass = {}\n\
                 evidence = {{ instances = {instances}, frames = {frames}, sessions = {sessions} }}\n",
                row.id, row.entry, row.kind, row.size_class, row.class
            );
        }
        out
    }

    /// Reads a table's text, refusing a format it does not know and fields that are not what §2.7 allows.
    pub fn parse(text: &str) -> Result<Table, TableError> {
        let table: Table = toml::from_str(text).map_err(TableError::Toml)?;
        let invalid = |what: String| Err(TableError::Invalid(what));
        if table.format != FORMAT {
            return invalid(format!("table format {} is not {FORMAT}", table.format));
        }
        if !is_hex(&table.build, 32) {
            return invalid("build is not 32 lower-case hex characters".into());
        }
        let mut seen = std::collections::HashSet::new();
        for row in &table.keys {
            if !is_hex(&row.id, 16) {
                return invalid(format!(
                    "key id {:?} is not 16 lower-case hex characters",
                    row.id
                ));
            }
            if Class::from_raw(row.class).is_none() {
                return invalid(format!(
                    "key {}: class {} is not one of 0 to 6",
                    row.id, row.class
                ));
            }
            if !seen.insert(row.id.as_str()) {
                return invalid(format!("key {} is listed twice", row.id));
            }
        }
        Ok(table)
    }

    /// The class the table gives `key`: Unknown when it does not list it.
    pub fn class(&self, key: ContextKey) -> Class {
        let id = format!("{:016x}", key.0);
        self.keys
            .iter()
            .find(|row| row.id == id)
            .map_or(Class::Unknown, Row::class)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::{classify, tests::chunk};
    use crate::{Access, ChunkId, Record, ViewAs};

    fn verdicts(keys: u64) -> Verdicts {
        let mut records = Vec::new();
        for key in 0..keys {
            let id = key as u32 + 1;
            // (Keys spread over the whole 64 bits, as real ones are; key 0 among them.)
            records.push(chunk(
                id,
                key.wrapping_mul(0x9E37_79B9_7F4A_7C15),
                5,
                3 << (key % 30),
            ));
            if key % 2 == 0 {
                records.push(Record::View {
                    chunk: ChunkId(id),
                    frame: 5,
                    view: ViewAs::Srv,
                });
            }
            if key % 3 == 0 {
                records.push(Record::Access(Access {
                    chunk: ChunkId(id),
                    frame: 9,
                    cpu_written_bytes: 16,
                    sent_bytes: 16,
                    ..Access::default()
                }));
            }
        }
        classify(&[&records, records.get(..2).unwrap_or(&[])])
    }

    /// The file is the spec's layout, to the character.
    #[test]
    fn the_file_is_laid_out_as_the_spec() {
        let table = Table::from_verdicts(
            b"\x01\x23\x45\x67\x89\xab\xcd\xef\x00\x11\x22\x33\x44\x55\x66\x77",
            &verdicts(2),
        );
        assert_eq!(
            table.to_toml(),
            "format = 1\nbuild = \"0123456789abcdef0011223344556677\"\nsessions = 2\n\n[[key]]\n\
             id = \"9e3779b97f4a7c15\"\nentry = 9\nkind = 0\nsize_class = 3\nclass = 5\n\
             evidence = { instances = 1, frames = 0, sessions = 1 }\n"
        );
    }

    /// A table written is read back equal; every class and many keys; key 0 is not in it.
    #[test]
    fn a_table_written_is_read_back() {
        let verdicts = verdicts(500);
        let table = Table::from_verdicts(&[0xAB; 16], &verdicts);
        assert_eq!(table.keys.len(), 499);
        let read = Table::parse(&table.to_toml()).unwrap();
        assert_eq!(read, table);
        for (key, verdict) in &verdicts.keys {
            let expected = if key.0 == 0 {
                Class::Unknown
            } else {
                verdict.class
            };
            assert_eq!(read.class(*key), expected);
        }
        assert_eq!(read.class(ContextKey(12345)), Class::Unknown);
        let classes: std::collections::BTreeSet<u8> = read.keys.iter().map(|r| r.class).collect();
        assert_eq!(classes.into_iter().collect::<Vec<_>>(), [1, 2, 5]);
        assert_eq!(read.keys[0].key(), *verdicts.keys.keys().nth(1).unwrap());
        assert_eq!(
            Table::parse(&Table::from_verdicts(&[0; 16], &Verdicts::default()).to_toml())
                .unwrap()
                .keys,
            []
        );
    }

    /// What is not a table of this format is refused, with the reason.
    #[test]
    fn a_table_that_is_not_the_format_is_refused() {
        let good = Table::from_verdicts(&[0xAB; 16], &verdicts(3)).to_toml();
        assert!(Table::parse(&good).is_ok());
        let refused = |text: String| Table::parse(&text).unwrap_err().to_string();
        assert!(refused(good.replace("format = 1", "format = 2")).contains("format 2"));
        assert!(refused(good.replace("abababab", "ABABABAB")).contains("build"));
        assert!(refused(good.replace("class = 5", "class = 9")).contains("class 9"));
        assert!(refused(good.replace("id = \"9e37", "id = \"0x9e")).contains("key id"));
        assert!(
            refused(format!(
                "{good}{}",
                &good[good.find("\n[[key]]").unwrap()..]
            ))
            .contains("twice")
        );
        assert!(matches!(
            Table::parse(&good.replace("entry = 9", "chain = [1, 2]")),
            Err(TableError::Toml(_))
        ));
        assert!(matches!(
            Table::parse("format = "),
            Err(TableError::Toml(_))
        ));
    }

    /// The tree's asset policy, as `xtask/src/policy.rs` `check` applies it to a `.toml` file: on the allowlist
    /// by its extension, under the size limit, no NUL byte, no forbidden magic, no run of hex or base64
    /// characters over the limit, no long run of `0x` literals. (That crate is a program of its own, so its
    /// rules are restated here; the limits are read from its source, and its rule's text is checked to be the
    /// one restated.)
    fn policy_problems(path: &str, content: &[u8]) -> Vec<String> {
        let source = include_str!("../../../xtask/src/policy.rs");
        let constant = |name: &str| -> usize {
            let line = source
                .lines()
                .find(|l| l.starts_with(&format!("const {name}: usize = ")))
                .unwrap();
            let value = line.split(" = ").nth(1).unwrap().trim_end_matches(';');
            value
                .split('*')
                .map(|f| f.trim().parse::<usize>().unwrap())
                .product()
        };
        assert!(source.contains("b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')"));
        assert!(source.contains("content.split(|b| !is_payload(b)).map(<[u8]>::len).max()"));
        let extensions = source
            .split("const ALLOWED_EXTENSIONS")
            .nth(1)
            .unwrap()
            .split("];")
            .next()
            .unwrap();
        let mut problems = Vec::new();
        let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
        if !extensions.contains(&format!("\"{ext}\"")) {
            problems.push("file type not on the allowlist".to_owned());
        }
        if content.len() > constant("MAX_FILE_SIZE") {
            problems.push("over the size limit".to_owned());
        }
        if content.starts_with(b"MZ") || content.contains(&0) {
            problems.push("binary content".to_owned());
        }
        let payload = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=');
        let run = content
            .split(|b| !payload(b))
            .map(<[u8]>::len)
            .max()
            .unwrap_or(0);
        if run > constant("MAX_ENCODED_RUN") {
            problems.push(format!("{run}-character hex/base64 run"));
        }
        if content.windows(2).any(|w| w == b"0x" || w == b"\\x") {
            problems.push("hex literals".to_owned());
        }
        problems
    }

    /// A written table passes the tree's asset policy: a small one and one of several thousand keys (the file
    /// stays under the size limit only because rows are small; the longest run is a 32-character hash).
    #[test]
    fn a_written_table_passes_the_asset_policy() {
        for keys in [0, 3, 3000] {
            let text = Table::from_verdicts(&[0xCD; 16], &verdicts(keys)).to_toml();
            assert_eq!(
                policy_problems("tables/placement.toml", text.as_bytes()),
                Vec::<String>::new(),
                "{keys} keys"
            );
            let longest = text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .map(str::len)
                .max()
                .unwrap();
            assert_eq!(longest, 32);
        }
        // The restated policy does refuse what it should: a record file, and a long run of hex.
        assert!(!policy_problems("run.vre", b"VREC\x01\x00").is_empty());
        assert!(!policy_problems("t.toml", "ab".repeat(300).as_bytes()).is_empty());
    }
}
