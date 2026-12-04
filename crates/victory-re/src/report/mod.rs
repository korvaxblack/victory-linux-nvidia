//! The reports (§3): `report.md` and a self-contained `report.html` with the same content, written into a local
//! folder (never the checkout: they hold image offsets and behaviour).
//!
//! A report opens with the end-state gap (today against every byte stored once, where it is used), then the
//! memory, processor and GPU ledgers that measure it, then sixteen sections. Every table names the records it is
//! built from and marks its figures measured (m) or derived (d); a section whose records are absent says so.

use std::path::Path;

pub mod data;
pub mod doc;
pub mod ledger;
pub mod sections;

pub use data::{DeadWork, Framelog, Hazards, Inputs, OverlapRun, PassVerdicts, Profile, Session, parse_roles};
pub use doc::Doc;

/// The report of `inputs`.
pub fn build(inputs: &Inputs) -> Doc {
    let data = data::Data::new(inputs);
    let memory = ledger::memory(&data);
    let views = ledger::card_views(&data, &memory);
    let processor = ledger::processor(&data, &memory);
    let gpu = ledger::gpu(&data);
    let (steps, link) = ledger::steps(&data, &memory, &processor);
    let gap = ledger::gap(&data, &memory, &processor, &link);
    let mut sections = vec![
        sections::gap(&data, &gap, &memory, &processor, &steps),
        sections::memory(&data, &memory, &views),
        sections::processor(&data, &processor, &steps),
        sections::gpu(&data, &gpu),
    ];
    sections.extend(sections::remaining(&data, &memory, &views, &gpu, &steps, &link));
    Doc {
        title: "Reverse-engineering report: what should live on the card, and what the layer spends today".into(),
        intro: vec![
            format!(
                "Built from {} and {} side records. Local only: this report holds image offsets and behaviour \
                 of the title, so it stays outside the source tree.",
                data.sessions(),
                inputs.side.len()
            ),
            "Figures: (m) measured, read off the records named under each table's title; (d) derived from them. \
             The harness places nothing: every step below is a candidate until check mode is clean."
                .into(),
        ],
        sections,
    }
}

/// Reads one session: the record file and, where the same folder has a `session.toml`, its spot and scene.
/// Chunks whose key is the bare hash of their chain get the key of what they are ([`crate::attribution`]): a
/// file recorded before the recorder made such keys reads as one recorded after.
pub fn load_session(path: &Path) -> Result<Session, crate::format::ReadError> {
    let mut file = crate::format::read(path)?;
    crate::attribution::attribute(&mut file.records);
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let mut session = Session { name, file, ..Session::default() };
    if let Some(dir) = path.parent()
        && let Ok(text) = std::fs::read_to_string(dir.join("session.toml"))
    {
        (session.spot, session.scene) = labels(&text);
    }
    Ok(session)
}

/// A `session.toml`'s spot and scene: at the top level or in a `[session]` table.
fn labels(text: &str) -> (String, String) {
    let Ok(value) = text.parse::<toml::Table>() else { return Default::default() };
    let table = value.get("session").and_then(|s| s.as_table()).unwrap_or(&value);
    let label = |name: &str| table.get(name).and_then(|v| v.as_str()).unwrap_or("").to_owned();
    (label("spot"), label("scene"))
}

/// Writes `report.md` and `report.html` into `dir`, refusing a folder inside the source tree.
pub fn write(dir: &Path, doc: &Doc) -> std::io::Result<()> {
    if let Some(root) = crate::writer::checkout_above(dir) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} is inside the source tree at {}; reports stay outside it", dir.display(), root.display()),
        ));
    }
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join("report.md"), doc.markdown())?;
    std::fs::write(dir.join("report.html"), doc.html())
}

#[cfg(test)]
mod tests;
