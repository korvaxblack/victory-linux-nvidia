//! What a report is made of (sections, paragraphs, tables of cells), and its two renderings: Markdown and one
//! self-contained HTML page. Both are made from the same cells, so they hold the same numbers.

use std::fmt::Write as _;

/// Whether a figure was read off the records or worked out from them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    Measured,
    Derived,
}

impl Basis {
    /// The mark the reports put beside a figure or in a column's head.
    pub fn mark(self) -> &'static str {
        match self {
            Basis::Measured => "m",
            Basis::Derived => "d",
        }
    }
}

/// One cell: its text, the number it sorts by (text cells sort by their text), and its basis where the cell
/// says it itself (otherwise the column's head does).
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: String,
    pub sort: Option<f64>,
    pub basis: Option<Basis>,
}

impl Cell {
    pub fn text(text: impl Into<String>) -> Cell {
        Cell {
            text: text.into(),
            sort: None,
            basis: None,
        }
    }
    pub fn count(n: u64) -> Cell {
        Cell {
            text: n.to_string(),
            sort: Some(n as f64),
            basis: None,
        }
    }
    pub fn bytes(n: i128) -> Cell {
        Cell {
            text: bytes(n),
            sort: Some(n as f64),
            basis: None,
        }
    }
    /// Nanoseconds, shown as milliseconds.
    pub fn ms(ns: f64) -> Cell {
        Cell {
            text: ms(ns),
            sort: Some(ns),
            basis: None,
        }
    }
    pub fn ratio(r: Option<f64>) -> Cell {
        match r {
            Some(r) => Cell {
                text: format!("{r:.2}"),
                sort: Some(r),
                basis: None,
            },
            None => Cell {
                text: "n/a".into(),
                sort: Some(-1.0),
                basis: None,
            },
        }
    }
    /// A 64-bit hash as 16 hex characters.
    pub fn hex(n: u64) -> Cell {
        Cell::text(format!("{n:016x}"))
    }
    /// The same cell saying its own basis.
    pub fn on(mut self, basis: Basis) -> Cell {
        self.basis = Some(basis);
        self
    }
    /// The cell's text with its basis mark, as both renderings show it.
    pub fn shown(&self) -> String {
        match self.basis {
            Some(basis) => format!("{} ({})", self.text, basis.mark()),
            None => self.text.clone(),
        }
    }
}

/// Bytes in binary units, two decimals: `-1.50 GiB`, `512 B`.
pub fn bytes(n: i128) -> String {
    let (sign, abs) = (if n < 0 { "-" } else { "" }, n.unsigned_abs());
    const UNITS: [(&str, u128); 3] = [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)];
    for (unit, size) in UNITS {
        if abs >= size {
            return format!("{sign}{:.2} {unit}", abs as f64 / size as f64);
        }
    }
    format!("{sign}{abs} B")
}

/// Nanoseconds as milliseconds, three decimals.
pub fn ms(ns: f64) -> String {
    format!("{:.3} ms", ns / 1e6)
}

/// A column: its name and, where every figure in it has the same basis, that basis.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub basis: Option<Basis>,
}

/// A table. `source` names the records and files it is built from. A table with no rows is rendered as
/// `empty`: a sentence saying what is absent, never a row of zeros.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub caption: String,
    pub source: String,
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Cell>>,
    pub empty: String,
}

impl Table {
    /// A table with `columns`: each a name, ending in ` (m)` or ` (d)` where the column has one basis.
    pub fn new(caption: &str, source: &str, columns: &[&str], empty: &str) -> Table {
        let columns = columns
            .iter()
            .map(|c| match (c.strip_suffix(" (m)"), c.strip_suffix(" (d)")) {
                (Some(name), _) => Column {
                    name: name.into(),
                    basis: Some(Basis::Measured),
                },
                (_, Some(name)) => Column {
                    name: name.into(),
                    basis: Some(Basis::Derived),
                },
                _ => Column {
                    name: (*c).into(),
                    basis: None,
                },
            })
            .collect();
        Table {
            caption: caption.into(),
            source: source.into(),
            columns,
            rows: Vec::new(),
            empty: empty.into(),
        }
    }

    pub fn row(&mut self, cells: Vec<Cell>) {
        debug_assert_eq!(cells.len(), self.columns.len(), "{}", self.caption);
        self.rows.push(cells);
    }
}

/// A piece of a section.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    /// A paragraph.
    Text(String),
    Table(Table),
    /// What the section cannot show, and which records or files would let it.
    Absent(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub title: String,
    pub blocks: Vec<Block>,
}

impl Section {
    pub fn new(title: &str) -> Section {
        Section {
            title: title.into(),
            blocks: Vec::new(),
        }
    }
    pub fn text(&mut self, text: impl Into<String>) {
        self.blocks.push(Block::Text(text.into()));
    }
    pub fn absent(&mut self, text: impl Into<String>) {
        self.blocks.push(Block::Absent(text.into()));
    }
    pub fn table(&mut self, table: Table) {
        self.blocks.push(Block::Table(table));
    }
}

/// A report.
#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    pub title: String,
    pub intro: Vec<String>,
    pub sections: Vec<Section>,
}

impl Doc {
    /// Every cell of every table, as shown.
    pub fn cells(&self) -> Vec<String> {
        let mut cells = Vec::new();
        for section in &self.sections {
            for block in &section.blocks {
                if let Block::Table(table) = block {
                    cells.extend(table.rows.iter().flatten().map(Cell::shown));
                }
            }
        }
        cells
    }

    /// The section whose title begins with `title`.
    pub fn section(&self, title: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.title.starts_with(title))
    }

    /// The report as Markdown.
    pub fn markdown(&self) -> String {
        let cell = |text: &str| text.replace('|', "\\|").replace('\n', " ");
        let mut out = format!("# {}\n", self.title);
        for line in &self.intro {
            let _ = write!(out, "\n{line}\n");
        }
        for section in &self.sections {
            let _ = write!(out, "\n## {}\n", section.title);
            for block in &section.blocks {
                match block {
                    Block::Text(text) => {
                        let _ = write!(out, "\n{text}\n");
                    }
                    Block::Absent(text) => {
                        let _ = write!(out, "\n**Absent.** {text}\n");
                    }
                    Block::Table(table) => {
                        let _ = write!(
                            out,
                            "\n**{}**\n\n*Built from: {}.*\n",
                            table.caption, table.source
                        );
                        if table.rows.is_empty() {
                            let _ = write!(out, "\n**Absent.** {}\n", table.empty);
                            continue;
                        }
                        out.push('\n');
                        for column in &table.columns {
                            let mark = column
                                .basis
                                .map_or(String::new(), |b| format!(" ({})", b.mark()));
                            let _ = write!(out, "| {}{mark} ", cell(&column.name));
                        }
                        out.push_str("|\n");
                        for _ in &table.columns {
                            out.push_str("|---");
                        }
                        out.push_str("|\n");
                        for row in &table.rows {
                            for c in row {
                                let _ = write!(out, "| {} ", cell(&c.shown()));
                            }
                            out.push_str("|\n");
                        }
                    }
                }
            }
        }
        out
    }

    /// The report as one self-contained HTML page: inline style and script, nothing fetched, light and dark.
    pub fn html(&self) -> String {
        let mut out =
            String::from("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
        out.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
        let _ = write!(
            out,
            "<title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
            escape(&self.title)
        );
        let _ = writeln!(out, "<h1>{}</h1>", escape(&self.title));
        for line in &self.intro {
            let _ = writeln!(out, "<p class=\"intro\">{}</p>", escape(line));
        }
        out.push_str("<nav><ol>\n");
        for (i, section) in self.sections.iter().enumerate() {
            let _ = writeln!(
                out,
                "<li><a href=\"#s{i}\">{}</a></li>",
                escape(&section.title)
            );
        }
        out.push_str("</ol></nav>\n");
        for (i, section) in self.sections.iter().enumerate() {
            let _ = writeln!(
                out,
                "<section id=\"s{i}\">\n<h2>{}</h2>",
                escape(&section.title)
            );
            for block in &section.blocks {
                match block {
                    Block::Text(text) => {
                        let _ = writeln!(out, "<p>{}</p>", escape(text));
                    }
                    Block::Absent(text) => {
                        let _ = writeln!(
                            out,
                            "<p class=\"absent\"><strong>Absent.</strong> {}</p>",
                            escape(text)
                        );
                    }
                    Block::Table(table) => {
                        let _ = writeln!(
                            out,
                            "<h3>{}</h3>\n<p class=\"source\">Built from: {}.</p>",
                            escape(&table.caption),
                            escape(&table.source)
                        );
                        if table.rows.is_empty() {
                            let _ = writeln!(
                                out,
                                "<p class=\"absent\"><strong>Absent.</strong> {}</p>",
                                escape(&table.empty)
                            );
                            continue;
                        }
                        out.push_str(
                            "<div class=\"scroll\"><table class=\"sortable\">\n<thead><tr>",
                        );
                        for column in &table.columns {
                            let mark = column.basis.map_or(String::new(), |b| {
                                let word = if b == Basis::Measured {
                                    "measured"
                                } else {
                                    "derived"
                                };
                                format!(" <abbr title=\"{word}\">({})</abbr>", b.mark())
                            });
                            let _ = write!(
                                out,
                                "<th scope=\"col\" tabindex=\"0\">{}{mark}</th>",
                                escape(&column.name)
                            );
                        }
                        out.push_str("</tr></thead>\n<tbody>\n");
                        for row in &table.rows {
                            out.push_str("<tr>");
                            for c in row {
                                match c.sort {
                                    Some(sort) => {
                                        let _ = write!(
                                            out,
                                            "<td class=\"n\" data-sort=\"{sort}\">{}</td>",
                                            escape(&c.shown())
                                        );
                                    }
                                    None => {
                                        let _ = write!(out, "<td>{}</td>", escape(&c.shown()));
                                    }
                                }
                            }
                            out.push_str("</tr>\n");
                        }
                        out.push_str("</tbody>\n</table></div>\n");
                    }
                }
            }
            out.push_str("</section>\n");
        }
        let _ = write!(
            out,
            "</main>\n<script>{SCRIPT}</script>\n</body>\n</html>\n"
        );
        out
    }
}

/// `text` with HTML's special characters escaped.
pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The page's style: system fonts, one column, tables that scroll sideways on their own, and the same roles in
/// light and dark (the reader's system setting chooses).
const STYLE: &str = "
:root { color-scheme: light dark; --bg: #fbfbf9; --fg: #1c1d1f; --muted: #5d6066; --line: #d9dad6;
  --head: #efefeb; --stripe: #f4f4f0; --link: #1d4f91; --warn-bg: #fff4d6; --warn-fg: #5c4300; }
@media (prefers-color-scheme: dark) {
  :root { --bg: #15171a; --fg: #e6e6e3; --muted: #a1a4aa; --line: #34373c; --head: #22252a; --stripe: #1b1e22;
    --link: #8db8f0; --warn-bg: #3a3011; --warn-fg: #f1dc9a; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--fg);
  font: 15px/1.5 system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif; }
main { max-width: 1200px; margin: 0 auto; padding: 24px 16px 64px; }
h1 { font-size: 1.6rem; line-height: 1.25; margin: 0 0 12px; text-wrap: balance; }
h2 { font-size: 1.25rem; margin: 40px 0 8px; padding-top: 12px; border-top: 1px solid var(--line); }
h3 { font-size: 1rem; margin: 24px 0 2px; }
p { margin: 8px 0; max-width: 75ch; }
.intro, .source { color: var(--muted); }
.source { font-size: 0.87rem; margin-top: 0; }
.absent { background: var(--warn-bg); color: var(--warn-fg); padding: 8px 12px; border-radius: 6px; }
a { color: var(--link); }
nav ol { columns: 2 260px; padding-left: 24px; margin: 12px 0; }
.scroll { overflow-x: auto; margin: 8px 0 16px; border: 1px solid var(--line); border-radius: 6px; }
table { border-collapse: collapse; width: 100%; font-size: 0.87rem; font-variant-numeric: tabular-nums; }
th, td { padding: 5px 10px; text-align: left; vertical-align: top; border-bottom: 1px solid var(--line); }
th { background: var(--head); cursor: pointer; white-space: nowrap; user-select: none; position: sticky; top: 0; }
th:focus-visible { outline: 2px solid var(--link); outline-offset: -2px; }
th[aria-sort='ascending']::after { content: ' \\2191'; }
th[aria-sort='descending']::after { content: ' \\2193'; }
td.n { text-align: right; white-space: nowrap; }
tbody tr:nth-child(even) { background: var(--stripe); }
tbody tr:last-child td { border-bottom: 0; }
abbr { text-decoration: none; color: var(--muted); }
";

/// The page's script: a click (or Enter) on a column's head sorts its table by that column.
const SCRIPT: &str = "
document.querySelectorAll('table.sortable').forEach(function (table) {
  var heads = table.tHead.rows[0].cells;
  Array.prototype.forEach.call(heads, function (th, i) {
    function sort() {
      var up = th.getAttribute('aria-sort') !== 'ascending';
      Array.prototype.forEach.call(heads, function (h) { h.removeAttribute('aria-sort'); });
      th.setAttribute('aria-sort', up ? 'ascending' : 'descending');
      var body = table.tBodies[0];
      var rows = Array.prototype.slice.call(body.rows);
      rows.sort(function (a, b) {
        var x = a.cells[i], y = b.cells[i];
        var p = x.dataset.sort, q = y.dataset.sort;
        var d = p !== undefined && q !== undefined
          ? parseFloat(p) - parseFloat(q) : x.textContent.localeCompare(y.textContent);
        return up ? d : -d;
      });
      rows.forEach(function (r) { body.appendChild(r); });
    }
    th.addEventListener('click', sort);
    th.addEventListener('keydown', function (e) { if (e.key === 'Enter') { sort(); } });
  });
});
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_are_formatted_one_way() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1023), "1023 B");
        assert_eq!(bytes(1024), "1.00 KiB");
        assert_eq!(bytes(3 << 19), "1.50 MiB");
        assert_eq!(bytes(-(3 << 29)), "-1.50 GiB");
        assert_eq!(bytes(18 << 30), "18.00 GiB");
        assert_eq!(ms(1_234_567.0), "1.235 ms");
        assert_eq!(Cell::bytes(2048).on(Basis::Derived).shown(), "2.00 KiB (d)");
        assert_eq!(Cell::ratio(None).shown(), "n/a");
        assert_eq!(Cell::hex(0xAB).shown(), "00000000000000ab");
    }

    /// Both renderings hold a table's cells; an empty table is a sentence, not a table; text is escaped.
    #[test]
    fn both_renderings_show_the_same_cells() {
        let mut table = Table::new(
            "Sizes",
            "Chunk",
            &["Area", "Bytes (m)", "Share (d)"],
            "no Chunk records",
        );
        table.row(vec![
            Cell::text("a|b <c>"),
            Cell::bytes(4096),
            Cell::ratio(Some(0.5)).on(Basis::Measured),
        ]);
        let empty = Table::new(
            "Reads",
            "ReadFault",
            &["Site"],
            "no ReadFault records in these sessions",
        );
        let mut section = Section::new("1. One");
        section.text("A paragraph & more.");
        section.table(table);
        section.table(empty);
        section.absent("no Thread records");
        let doc = Doc {
            title: "T".into(),
            intro: vec!["(m) measured".into()],
            sections: vec![section],
        };
        let md = doc.markdown();
        assert!(md.contains(
            "| Area | Bytes (m) | Share (d) |\n|---|---|---|\n| a\\|b <c> | 4.00 KiB | 0.50 (m) |\n"
        ));
        assert!(md.contains("**Reads**\n\n*Built from: ReadFault.*\n\n**Absent.** no ReadFault records in these sessions\n"));
        assert!(
            md.contains("**Absent.** no Thread records\n")
                && md.contains("## 1. One\n\nA paragraph & more.\n")
        );
        assert!(!md.contains("| Site"));
        let html = doc.html();
        assert!(
            html.contains("<td>a|b &lt;c&gt;</td><td class=\"n\" data-sort=\"4096\">4.00 KiB</td>")
        );
        assert!(html.contains("<td class=\"n\" data-sort=\"0.5\">0.50 (m)</td>"));
        assert!(html.contains("<p>A paragraph &amp; more.</p>"));
        assert!(html.contains("<strong>Absent.</strong> no ReadFault records in these sessions"));
        assert_eq!(html.matches("<table").count(), 1);
        assert_eq!(doc.cells(), ["a|b <c>", "4.00 KiB", "0.50 (m)"]);
    }

    /// The page fetches nothing: no address of any kind, no link to a file, no import; and it styles both
    /// colour schemes.
    #[test]
    fn the_page_is_self_contained() {
        let doc = Doc {
            title: "T".into(),
            intro: vec![],
            sections: vec![Section::new("1. One")],
        };
        let html = doc.html();
        for fetched in [
            "http",
            "//",
            "src=",
            "<link",
            "@import",
            "url(",
            "@font-face",
        ] {
            assert!(!html.contains(fetched), "{fetched}");
        }
        assert!(
            html.contains("prefers-color-scheme: dark")
                && html.contains("color-scheme: light dark")
        );
        assert_eq!(html.matches("<script>").count(), 1);
        assert_eq!(html.matches("<style>").count(), 1);
    }
}
