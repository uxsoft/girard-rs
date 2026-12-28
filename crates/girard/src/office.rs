//! Reads Word, Excel and PowerPoint documents for the canvas and the agents'
//! document tools: a Word document as Markdown, a workbook's cells with the
//! values it was saved with, and a presentation's text and notes. Everything
//! that touches the parser crates (`bitefoundry-*`) is in this file.
//!
//! What is taken from slides follows BiteFoundry/preview's `office_text.rs`
//! (MIT, Copyright (c) 2026 BiteFoundry).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use bitefoundry_docx::{BodyBlock, CleanMarkdownOptions, DocxDocument, InlineSegment, OpcConfig};
use bitefoundry_pptx::{
    ChartSeriesData, ChartSummary, GraphicFrameKind, PptxDeck, ShapeKind, ShapeNode, TextBody,
};
use bitefoundry_xlsx::{CellCoord, CellValue, SheetVisibility, XlsxWorkbook};
use gpui_kit::SharedString;
use markdown::mdast::Node;
use serde_json::{Value, json};

/// Largest document read, in bytes.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// Largest document once unzipped, in bytes.
const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;
/// Most headings, sheets or slides a summary names.
const MAX_OUTLINE: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    Excel,
    PowerPoint,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Word => "word",
            Self::Excel => "excel",
            Self::PowerPoint => "powerpoint",
        }
    }
}

/// The document `path` names by its extension, and whether it is in the
/// binary format from before Office 2007, which can't be read.
fn format(path: &Path) -> Option<(Kind, bool)> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "docx" | "docm" => (Kind::Word, false),
        "xlsx" | "xlsm" => (Kind::Excel, false),
        "pptx" | "pptm" => (Kind::PowerPoint, false),
        "doc" => (Kind::Word, true),
        "xls" => (Kind::Excel, true),
        "ppt" => (Kind::PowerPoint, true),
        _ => return None,
    })
}

/// Whether `path` is named like an Office document, old binary ones
/// included: the viewer says why it can't show those.
pub fn is_document(path: &Path) -> bool {
    format(path).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub enum Document {
    Word {
        markdown: SharedString,
        /// Level and text.
        headings: Vec<(u8, String)>,
    },
    Excel {
        sheets: Vec<Arc<Sheet>>,
    },
    PowerPoint {
        slides: Vec<Slide>,
    },
}

/// A visible worksheet. Rows and columns count from 1.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub name: SharedString,
    pub rows: u32,
    pub cols: u32,
    /// The cells that aren't empty, by row and column.
    pub cells: BTreeMap<(u32, u32), Cell>,
    /// Column widths in characters, where the sheet sets them.
    pub widths: BTreeMap<u32, f64>,
    /// Why its cells can't be shown.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub text: SharedString,
    pub number: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Slide {
    pub title: SharedString,
    pub hidden: bool,
    pub text: SharedString,
    pub notes: SharedString,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    Missing,
    /// Why the document can't be shown.
    Unreadable(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("This file no longer exists."),
            Self::Unreadable(why) => f.write_str(why),
        }
    }
}

/// Reads the document at `path`. Slow for large ones: call it off the main
/// thread.
pub fn load(path: &Path) -> Result<Document, Problem> {
    // Before opening it, which waits on a pipe.
    let meta = std::fs::metadata(path).map_err(io_problem)?;
    if !meta.is_file() {
        return Err(unreadable("This isn't a file."));
    }
    load_file(path, std::fs::File::open(path).map_err(io_problem)?)
}

/// Reads the document `file` holds, which was opened at `path`: only the
/// name counts, nothing is looked up there again.
pub fn load_file(path: &Path, file: std::fs::File) -> Result<Document, Problem> {
    let Some((kind, legacy)) = format(path) else {
        return Err(unreadable(
            "This isn't a Word, Excel or PowerPoint document (.docx, .xlsx or .pptx).",
        ));
    };
    let meta = file.metadata().map_err(io_problem)?;
    if !meta.is_file() {
        return Err(unreadable("This isn't a file."));
    }
    if legacy {
        return Err(unreadable(
            "The old .doc, .xls and .ppt formats aren't supported. Save it as .docx, .xlsx or \
             .pptx to see it here.",
        ));
    }
    let too_large = || unreadable("This document is larger than 50 MB.");
    if meta.len() > MAX_FILE_BYTES {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    // It may be growing: read no more than the limit either way.
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io_problem)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(too_large());
    }
    // The container of encrypted documents, and of the old formats.
    if bytes.starts_with(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return Err(unreadable(
            "This document is password-protected or in an old Office format. Save it without a \
             password as .docx, .xlsx or .pptx to see it here.",
        ));
    }
    // Agents write these files by hand and the parser is young: a panic in
    // it is a damaged document, not a crash.
    crate::crash::catch_panic(|| parse(kind, bytes, MAX_UNPACKED_BYTES))
        .unwrap_or_else(|| Err(damaged("the reader failed on it")))
}

fn unreadable(why: &str) -> Problem {
    Problem::Unreadable(why.to_string())
}

fn io_problem(e: std::io::Error) -> Problem {
    match e.kind() {
        std::io::ErrorKind::NotFound => Problem::Missing,
        _ => Problem::Unreadable(format!("Couldn't read this file: {e}")),
    }
}

fn damaged(why: &str) -> Problem {
    Problem::Unreadable(format!("This document is damaged or incomplete: {why}."))
}

/// What the parser's `error` means. The PowerPoint reader has only the text
/// of the error for a document that unpacks to too much, so all are told by
/// it.
fn parse_problem(error: impl std::fmt::Display) -> Problem {
    let error = error.to_string();
    if error.contains("package unpacks to more than") {
        return unreadable("This document is too large to show: it unpacks to more than 256 MB.");
    }
    damaged(&error)
}

fn parse(kind: Kind, bytes: Vec<u8>, max_unpacked_bytes: u64) -> Result<Document, Problem> {
    let config = OpcConfig {
        max_unpacked_bytes,
        max_compressed_bytes: MAX_FILE_BYTES,
    };
    match kind {
        Kind::Word => DocxDocument::from_bytes(bytes, config)
            .map(|doc| word(&doc))
            .map_err(parse_problem),
        Kind::Excel => XlsxWorkbook::from_bytes(bytes, config)
            .map(|book| excel(&book))
            .map_err(parse_problem),
        Kind::PowerPoint => PptxDeck::from_bytes(bytes, config)
            .and_then(|deck| powerpoint(&deck))
            .map_err(parse_problem),
    }
}

fn word(doc: &DocxDocument) -> Document {
    let markdown = doc.to_clean_markdown(&CleanMarkdownOptions {
        textboxes: true,
        charts: true,
        ..Default::default()
    });
    let mut pictures = BTreeSet::new();
    picture_sources(doc.blocks(), &mut pictures);
    for note in doc.notes() {
        picture_sources(&note.blocks, &mut pictures);
    }
    let math = !doc.equations().is_empty();
    let mut markdown = name_pictures(markdown, &pictures, math);
    // Girard's Markdown reads `$…$` as math; without equations every `$` is
    // text, such as a price.
    if !math {
        markdown = escape_dollars(&markdown);
    }
    let headings = doc
        .outline()
        .headings
        .iter()
        .filter(|h| !h.text.trim().is_empty())
        .map(|h| (h.level, h.text.trim().to_string()))
        .collect();
    Document::Word {
        markdown: markdown.into(),
        headings,
    }
}

/// Collects how the Markdown of `blocks` names their pictures.
fn picture_sources(blocks: &[BodyBlock], out: &mut BTreeSet<String>) {
    for block in blocks {
        match block {
            BodyBlock::Paragraph(p) => out.extend(p.segments.iter().filter_map(|s| match s {
                InlineSegment::Image {
                    part_path, rel_id, ..
                } => Some(part_path.as_ref().unwrap_or(rel_id).replace(' ', "%20")),
                _ => None,
            })),
            BodyBlock::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    picture_sources(&cell.blocks, out);
                }
            }
        }
    }
}

/// `markdown` parsed as Girard shows it, with math only when it has some.
fn parsed(markdown: &str, math: bool) -> Option<Node> {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = math;
    options.constructs.math_flow = math;
    markdown::to_mdast(markdown, &options).ok()
}

/// Every node under `node`, itself included.
fn visit<'a>(node: &'a Node, f: &mut impl FnMut(&'a Node)) {
    f(node);
    for child in node.children().into_iter().flatten() {
        visit(child, f);
    }
}

/// `markdown` with the document's `pictures` named instead of shown: they
/// point into its own archive, and must not be looked up on disk. The parser
/// leaves a `!` before a link or a note as it is, which would read as an
/// image too: it is escaped. Code keeps its text.
fn name_pictures(mut markdown: String, pictures: &BTreeSet<String>, math: bool) -> String {
    // Once is enough, unless a `!` before a link hid a picture.
    for _ in 0..4 {
        if !markdown.contains("![") {
            return markdown;
        }
        let Some(root) = parsed(&markdown, math) else {
            break;
        };
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        visit(&root, &mut |node| {
            let (at, picture) = match node {
                Node::Image(image) => (
                    &image.position,
                    pictures.contains(&image.url).then_some(&image.alt),
                ),
                Node::ImageReference(image) => (&image.position, None),
                _ => return,
            };
            let Some(at) = at else { return };
            let (start, end) = (at.start.offset, at.end.offset);
            edits.push(match picture {
                Some(alt) => (start..end, picture_name(&markdown[start..end], alt)),
                None => (start..start, "\\".into()),
            });
        });
        if edits.is_empty() {
            return markdown;
        }
        markdown = edited(&markdown, edits);
    }
    // Not to be made sense of: nothing in it may load a file.
    markdown.replace("![", "!\\[")
}

/// What stands for the picture written as `source`, with its `alt` text
/// escaped as it is there.
fn picture_name(source: &str, alt: &str) -> String {
    let written = source
        .strip_prefix("![")
        .and_then(|s| s.rsplit_once("]("))
        .map_or("", |(written, _)| written.trim());
    match alt.trim() {
        "" => "*\\[Picture\\]*".to_string(),
        _ => format!("*\\[Picture: {written}\\]*"),
    }
}

/// `markdown` with every `$` escaped, except in code, where a backslash
/// would show.
fn escape_dollars(markdown: &str) -> String {
    if !markdown.contains('$') {
        return markdown.to_string();
    }
    let mut code: Vec<Range<usize>> = Vec::new();
    if let Some(root) = parsed(markdown, false) {
        visit(&root, &mut |node| {
            if let Node::Code(_) | Node::InlineCode(_) = node
                && let Some(at) = node.position()
            {
                code.push(at.start.offset..at.end.offset);
            }
        });
    }
    let mut code = code.into_iter().peekable();
    let mut edits = Vec::new();
    for (at, _) in markdown.match_indices('$') {
        while code.next_if(|c| c.end <= at).is_some() {}
        if !code.peek().is_some_and(|c| c.contains(&at)) {
            edits.push((at..at, "\\".to_string()));
        }
    }
    edited(markdown, edits)
}

/// `text` with `edits` made: ranges in order and apart, and what replaces
/// them.
fn edited(text: &str, edits: Vec<(Range<usize>, String)>) -> String {
    let mut out = String::with_capacity(text.len() + edits.len());
    let mut from = 0;
    for (range, with) in edits {
        out.push_str(&text[from..range.start]);
        out.push_str(&with);
        from = range.end;
    }
    out.push_str(&text[from..]);
    out
}

fn excel(book: &XlsxWorkbook) -> Document {
    let sheets = book
        .view_meta()
        .sheets
        .into_iter()
        .filter(|view| view.visibility == SheetVisibility::Visible)
        .map(|view| {
            let mut sheet = Sheet {
                name: view.name.clone().into(),
                widths: view.col_widths,
                ..Default::default()
            };
            match book.read_sheet(&view.name) {
                Ok(grid) => {
                    sheet.cells = grid
                        .cells
                        .into_iter()
                        .filter(|(_, cell)| !cell.display.is_empty())
                        .map(|(at, cell)| {
                            let number = matches!(cell.value, CellValue::Number(_));
                            let text = cell.display.into();
                            (at, Cell { text, number })
                        })
                        .collect();
                    // Past the last value there may be a million formatted
                    // but empty rows.
                    sheet.rows = sheet.cells.keys().map(|at| at.0).max().unwrap_or(0);
                    sheet.cols = sheet.cells.keys().map(|at| at.1).max().unwrap_or(0);
                }
                Err(e) => sheet.problem = Some(format!("This sheet can't be shown: {e}")),
            }
            Arc::new(sheet)
        })
        .collect();
    Document::Excel { sheets }
}

fn powerpoint(deck: &PptxDeck) -> Result<Document, bitefoundry_pptx::PptxError> {
    let slides = deck
        .slides()
        .iter()
        .map(|slide| {
            let mut lines = Vec::new();
            shapes_text(&deck.shapes(slide.slide_id)?, &mut lines);
            let notes = deck.notes(slide.slide_id)?;
            let title = slide.title.as_deref().unwrap_or_default().trim();
            let title = match title {
                "" => lines
                    .iter()
                    .map(|line| line.trim())
                    .find(|line| !line.is_empty())
                    .unwrap_or("Untitled"),
                title => title,
            };
            Ok(Slide {
                title: title.replace('\n', " ").into(),
                hidden: slide.hidden,
                text: join(&lines),
                notes: join(&notes.map(|n| body_text(&n.body)).unwrap_or_default()),
            })
        })
        .collect::<Result<_, bitefoundry_pptx::PptxError>>()?;
    Ok(Document::PowerPoint { slides })
}

fn join(lines: &[String]) -> SharedString {
    lines.join("\n").trim().to_string().into()
}

/// A slide's text in the order of its shapes, groups and table rows
/// included.
fn shapes_text(shapes: &[ShapeNode], out: &mut Vec<String>) {
    for shape in shapes {
        match &shape.kind {
            ShapeKind::Shape {
                text: Some(body), ..
            } => out.extend(body_text(body)),
            ShapeKind::Group { children, .. } => shapes_text(children, out),
            ShapeKind::GraphicFrame(frame) => frame_text(frame, out),
            _ => {}
        }
    }
}

fn frame_text(frame: &GraphicFrameKind, out: &mut Vec<String>) {
    match frame {
        GraphicFrameKind::Table(table) => {
            for row in &table.rows {
                let cells = row.cells.iter().filter(|c| !c.h_merge && !c.v_merge);
                out.push(
                    cells
                        .map(|c| body_text(&c.text).join(" "))
                        .collect::<Vec<_>>()
                        .join(" | "),
                );
            }
        }
        GraphicFrameKind::SmartArt {
            nodes,
            fallback_shapes,
            ..
        } => {
            let texts = nodes.iter().map(|n| n.text.trim());
            let before = out.len();
            out.extend(texts.filter(|t| !t.is_empty()).map(String::from));
            if out.len() == before {
                shapes_text(fallback_shapes, out);
            }
        }
        GraphicFrameKind::Chart(chart) => chart_text(chart, out),
        GraphicFrameKind::Ole(_) | GraphicFrameKind::Unknown { .. } => {}
    }
}

/// A chart's title, then its numbers as a table: a row per category, a
/// column per series. Series over other categories get a table of their own.
fn chart_text(chart: &ChartSummary, out: &mut Vec<String>) {
    let title = chart.title.as_deref().unwrap_or_default().trim();
    out.push(if title.is_empty() { "Chart" } else { title }.to_string());
    let number = |n: &Option<f64>| n.map(|n| n.to_string()).unwrap_or_default();
    let labels = |s: &ChartSeriesData| match s.categories.is_empty() {
        true => s.x_values.iter().map(number).collect(),
        false => s.categories.clone(),
    };
    for group in chart.series.chunk_by(|a, b| labels(a) == labels(b)) {
        let names = group.iter().map(|s| s.name.clone());
        let head = std::iter::once("Category".to_string()).chain(names);
        out.push(head.collect::<Vec<_>>().join(" | "));
        let labels = labels(&group[0]);
        let values = group.iter().map(|s| s.values.len());
        let rows = values.chain([labels.len()]).max().unwrap_or(0);
        for row in 0..rows {
            let label = labels.get(row).cloned().unwrap_or_default();
            let values = group
                .iter()
                .map(|s| s.values.get(row).map(number).unwrap_or_default());
            let cells = std::iter::once(label).chain(values);
            out.push(cells.collect::<Vec<_>>().join(" | "));
        }
    }
}

fn body_text(body: &TextBody) -> Vec<String> {
    body.paragraphs
        .iter()
        .map(|p| {
            p.runs
                .iter()
                .map(|r| if r.line_break { "\n" } else { &r.text })
                .collect()
        })
        .collect()
}

/// The letters of 1-based column `col`.
pub fn column_name(col: u32) -> String {
    bitefoundry_xlsx::col_to_letters(col)
}

/// A page of a document's text.
#[derive(Debug, PartialEq)]
pub struct TextPage {
    pub text: String,
    /// Where the next page starts, in characters, when there is more.
    pub next_offset: Option<usize>,
}

impl Document {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Word { .. } => Kind::Word,
            Self::Excel { .. } => Kind::Excel,
            Self::PowerPoint { .. } => Kind::PowerPoint,
        }
    }

    /// What the document holds, for the agent that opened it.
    pub fn summary(&self) -> Value {
        match self {
            Self::Word { markdown, headings } => json!({
                "characters": markdown.chars().count(),
                "headings": headings
                    .iter()
                    .take(MAX_OUTLINE)
                    .map(|(level, text)| json!({ "level": level, "text": text }))
                    .collect::<Vec<_>>(),
            }),
            Self::Excel { sheets } => json!({
                "sheet_count": sheets.len(),
                "sheets": sheets
                    .iter()
                    .take(MAX_OUTLINE)
                    .map(|s| {
                        let mut sheet = json!({
                            "name": s.name,
                            "rows": s.rows,
                            "columns": s.cols,
                        });
                        if let Some(problem) = &s.problem {
                            sheet["problem"] = problem.as_str().into();
                        }
                        sheet
                    })
                    .collect::<Vec<_>>(),
            }),
            Self::PowerPoint { slides } => json!({
                "slide_count": slides.len(),
                "slides": slides
                    .iter()
                    .take(MAX_OUTLINE)
                    .map(|s| s.title.as_ref())
                    .collect::<Vec<_>>(),
            }),
        }
    }

    /// Up to `max` characters of the document's text from character
    /// `offset`: a Word document's Markdown, a workbook's cells each with
    /// its address, or the slides' text and notes.
    pub fn text(&self, offset: usize, max: usize) -> TextPage {
        let whole;
        let text: &str = match self {
            Self::Word { markdown, .. } => markdown,
            Self::Excel { sheets } => {
                whole = sheets.iter().map(|s| s.text()).collect::<Vec<_>>();
                &whole.join("\n\n")
            }
            Self::PowerPoint { slides } => {
                whole = (1..).zip(slides).map(|(n, s)| s.text(n)).collect();
                &whole.join("\n\n")
            }
        };
        let mut chars = text.chars().skip(offset);
        let page: String = chars.by_ref().take(max).collect();
        TextPage {
            next_offset: chars.next().map(|_| offset + max),
            text: page,
        }
    }
}

impl Sheet {
    fn text(&self) -> String {
        let mut out = format!("## Sheet: {}", self.name);
        if let Some(problem) = &self.problem {
            out.push('\n');
            out.push_str(problem);
        }
        let mut row = 0;
        for ((r, c), cell) in &self.cells {
            out.push(if *r == row { '\t' } else { '\n' });
            row = *r;
            let at = CellCoord { row: *r, col: *c }.to_a1();
            out.push_str(&format!("{at}: {}", cell.text));
        }
        out
    }
}

impl Slide {
    fn text(&self, number: usize) -> String {
        let hidden = if self.hidden { " (hidden)" } else { "" };
        let mut out = format!("## Slide {number}: {}{hidden}", self.title);
        if !self.text.is_empty() {
            out.push_str(&format!("\n{}", self.text));
        }
        if !self.notes.is_empty() {
            out.push_str(&format!("\n\nNotes:\n{}", self.notes));
        }
        out
    }
}

/// Documents for tests, made with the parser crates' own writers.
#[cfg(test)]
pub(crate) mod fixtures {
    use bitefoundry_docx::{DocxDocument, MarkdownDoc, MdBlock, MdInline};
    use bitefoundry_pptx::{PptxDeck, PptxEdit, TextBody, TextParagraph, TextRun};
    use bitefoundry_xlsx::{CellCoord, EditValue, XlsxWorkbook};

    pub fn docx(paragraphs: &[&str]) -> Vec<u8> {
        let blocks = paragraphs
            .iter()
            .map(|t| MdBlock::Paragraph(vec![MdInline::Text((*t).into())]))
            .collect();
        DocxDocument::from_markdown_doc_bytes(&MarkdownDoc {
            blocks,
            ..Default::default()
        })
        .unwrap()
    }

    /// A workbook whose one sheet has `cells`: address and text, or a number.
    pub fn xlsx(cells: &[(&str, &str)]) -> Vec<u8> {
        let mut book = XlsxWorkbook::create_blank().unwrap();
        for (at, text) in cells {
            let sheet = book.sheet_names()[0].to_string();
            let value = match text.parse() {
                Ok(number) => EditValue::Number(number),
                Err(_) => EditValue::Text((*text).into()),
            };
            let at = CellCoord::from_a1(at).unwrap();
            let (bytes, _) = book.set_cell_bytes(&sheet, at, value).unwrap();
            book = XlsxWorkbook::from_bytes(bytes, Default::default()).unwrap();
        }
        book.to_zip_bytes().unwrap()
    }

    /// A deck of one slide.
    pub fn pptx(title: &str, notes: &str) -> Vec<u8> {
        let deck = PptxDeck::blank().unwrap();
        let notes = PptxEdit::SetNotes {
            slide_id: deck.slides()[0].slide_id,
            body: TextBody {
                paragraphs: vec![TextParagraph {
                    runs: vec![TextRun {
                        text: notes.into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            },
        };
        let (mut patch, _) = deck.apply_edits(&[notes], &Default::default()).unwrap();
        let part = "ppt/slides/slide1.xml";
        let xml = deck.package().read_part_xml_utf8(part).unwrap();
        let shape = format!(
            r#"<p:sp><p:nvSpPr><p:cNvPr id="2" name="Title"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr><p:spPr/><p:txBody><a:bodyPr/><a:p><a:r><a:t>{title}</a:t></a:r></a:p></p:txBody></p:sp></p:spTree>"#
        );
        patch.replace(part, xml.replace("</p:spTree>", &shape));
        deck.save_patched_to_bytes(&patch).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitefoundry_docx::{MarkdownDoc, MdBlock, MdFootnote, MdInline};
    use bitefoundry_pptx::{ChartEditPayload, ChartKind, PptxEdit, SmartArtNode};

    fn loaded(name: &str, bytes: &[u8]) -> Result<Document, Problem> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        load(&path)
    }

    #[test]
    fn reads_a_word_document() {
        let doc = loaded("a.DOCX", &fixtures::docx(&["Costs $5 and $6", "*Two*"])).unwrap();
        assert_eq!(doc.kind(), Kind::Word);
        let page = doc.text(0, 1000);
        assert_eq!(page.text, "Costs \\$5 and \\$6\n\n\\*Two\\*\n");
        assert_eq!(page.next_offset, None);
        assert_eq!(doc.summary()["headings"], json!([]));
    }

    #[test]
    fn reads_a_workbook() {
        let bytes = fixtures::xlsx(&[("A1", "Name"), ("C1", "Total"), ("C3", "42")]);
        let doc = loaded("a.xlsx", &bytes).unwrap();
        let Document::Excel { sheets } = &doc else {
            panic!("{doc:?}");
        };
        let sheet = &sheets[0];
        assert_eq!((sheet.rows, sheet.cols), (3, 3));
        assert!(sheet.cells[&(3, 3)].number && !sheet.cells[&(1, 1)].number);
        assert_eq!(
            doc.text(0, 1000).text,
            format!("## Sheet: {}\nA1: Name\tC1: Total\nC3: 42", sheet.name)
        );
        assert_eq!(doc.summary()["sheets"][0]["rows"], 3);
    }

    #[test]
    fn reads_slides_and_notes() {
        let doc = loaded("a.pptm", &fixtures::pptx("Roadmap", "Say hi")).unwrap();
        let Document::PowerPoint { slides } = &doc else {
            panic!("{doc:?}");
        };
        assert_eq!(slides.len(), 1);
        assert_eq!(slides[0].title.as_ref(), "Roadmap");
        assert_eq!(slides[0].notes.as_ref(), "Say hi");
        assert_eq!(
            doc.text(0, 1000).text,
            "## Slide 1: Roadmap\nRoadmap\n\nNotes:\nSay hi"
        );
        assert_eq!(doc.summary()["slides"], json!(["Roadmap"]));
    }

    #[test]
    fn pages_count_characters() {
        let doc = loaded("a.docx", &fixtures::docx(&["žluťoučký"])).unwrap();
        let first = doc.text(0, 3);
        assert_eq!((first.text.as_str(), first.next_offset), ("žlu", Some(3)));
        assert_eq!(doc.text(3, 100).text, "ťoučký\n");
        let end = doc.text(500, 10);
        assert_eq!((end.text.as_str(), end.next_offset), ("", None));
    }

    #[test]
    fn says_why_a_document_cannot_be_read() {
        let why = |name: &str, bytes: &[u8]| loaded(name, bytes).unwrap_err().to_string();
        for (name, bytes) in [
            ("a.docx", fixtures::docx(&["Hi"])),
            ("a.xlsx", fixtures::xlsx(&[("A1", "Hi")])),
            ("a.pptx", fixtures::pptx("Hi", "")),
        ] {
            assert!(why(name, &bytes[..bytes.len() / 2]).contains("damaged"));
            assert!(why(name, b"").contains("damaged"));
            assert!(why(name, b"plain text").contains("damaged"));
        }
        let ole2 = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1rest";
        assert!(why("a.docx", ole2).contains("password-protected"));
        assert!(why("a.xls", ole2).contains("old .doc"));
        assert!(why("a.txt", b"hi").contains("isn't a Word"));
        assert_eq!(load(Path::new("/gone/a.docx")), Err(Problem::Missing));

        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.xlsx");
        let file = std::fs::File::create(&big).unwrap();
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(load(&big).unwrap_err().to_string().contains("50 MB"));
    }

    #[test]
    fn a_document_that_unpacks_to_too_much_is_not_called_damaged() {
        for (kind, bytes) in [
            (Kind::Word, fixtures::docx(&["Hi"])),
            (Kind::Excel, fixtures::xlsx(&[("A1", "Hi")])),
            (Kind::PowerPoint, fixtures::pptx("Hi", "")),
        ] {
            let why = parse(kind, bytes, 500).unwrap_err().to_string();
            assert!(why.contains("too large"), "{kind:?}: {why}");
        }
    }

    fn word_text(blocks: Vec<MdBlock>, footnotes: Vec<MdFootnote>) -> String {
        let doc = MarkdownDoc { blocks, footnotes };
        let bytes = DocxDocument::from_markdown_doc_bytes(&doc).unwrap();
        loaded("a.docx", &bytes).unwrap().text(0, 10_000).text
    }

    #[test]
    fn names_pictures_instead_of_loading_them() {
        let png = image::RgbImage::new(2, 2);
        let mut data = std::io::Cursor::new(Vec::new());
        png.write_to(&mut data, image::ImageFormat::Png).unwrap();
        let picture = |alt: &str| MdInline::Image {
            alt: alt.into(),
            data: data.get_ref().clone(),
            ext: "png".into(),
        };
        let link = |text: &str| MdInline::Link {
            url: "https://example.com/a".into(),
            children: vec![MdInline::Text(text.into())],
        };
        let text = |text: &str| MdInline::Text(text.into());
        let shown = word_text(
            vec![
                MdBlock::Paragraph(vec![text("a "), picture("Logo ] $1"), text(" b")]),
                MdBlock::Paragraph(vec![text("Go!"), link("here"), picture("Two")]),
                MdBlock::Paragraph(vec![MdInline::Code("vec![1, 2]; ![x](word/a.png)".into())]),
                MdBlock::Paragraph(vec![text("Thanks!"), MdInline::FootnoteRef("n".into())]),
                MdBlock::Table {
                    headers: vec![vec![text("H")]],
                    aligns: vec![],
                    rows: vec![vec![vec![picture("Cell")]]],
                },
            ],
            vec![MdFootnote {
                label: "n".into(),
                blocks: vec![MdBlock::Paragraph(vec![text("A note")])],
            }],
        );
        for part in [
            "a *\\[Picture: Logo \\] \\$1\\]* b",
            "Go\\![here](https://example.com/a)*\\[Picture: Two\\]*",
            "`vec![1, 2]; ![x](word/a.png)`",
            "Thanks![^1]",
            "*\\[Picture: Cell\\]*",
            "[^1]: A note",
        ] {
            assert!(shown.contains(part), "{part} in {shown}");
        }
        // The note is still one, and nothing but the code reads as an image.
        let (mut images, mut notes) = (0, 0);
        visit(&parsed(&shown, true).unwrap(), &mut |node| match node {
            Node::Image(_) | Node::ImageReference(_) => images += 1,
            Node::FootnoteReference(_) => notes += 1,
            _ => {}
        });
        assert_eq!((images, notes), (0, 1), "{shown}");
    }

    #[test]
    fn a_picture_behind_a_link_is_named_too() {
        let pictures = BTreeSet::from(["word/a.png".to_string()]);
        let markdown = "![x ![Logo](word/a.png) y](https://example.com)";
        assert_eq!(
            name_pictures(markdown.into(), &pictures, false),
            "\\![x *\\[Picture: Logo\\]* y](https://example.com)"
        );
    }

    #[test]
    fn code_keeps_its_dollars() {
        let shown = word_text(
            vec![
                MdBlock::Paragraph(vec![
                    MdInline::Text("Costs $5, run ".into()),
                    MdInline::Code("echo $HOME".into()),
                    MdInline::Text(" for $6".into()),
                ]),
                MdBlock::CodeBlock {
                    lang: None,
                    text: "echo $PATH\necho ![x]".into(),
                },
            ],
            vec![],
        );
        assert!(
            shown.contains("Costs \\$5, run `echo $HOME` for \\$6"),
            "{shown}"
        );
        assert!(shown.contains("```\necho $PATH\necho ![x]\n```"), "{shown}");
    }

    #[test]
    fn slides_tell_their_charts_and_diagrams() {
        let deck = PptxDeck::from_bytes(fixtures::pptx("", ""), Default::default()).unwrap();
        let series = |name: &str, values: [f64; 2]| ChartSeriesData {
            name: name.into(),
            categories: vec!["Q1".into(), "Q2".into()],
            values: values.map(Some).into(),
            ..Default::default()
        };
        let chart = PptxEdit::UpsertChart {
            slide_id: deck.slides()[0].slide_id,
            shape_id: None,
            xfrm: None,
            payload: Box::new(ChartEditPayload {
                kind: Some(ChartKind::Col),
                title: Some("Revenue".into()),
                workbook_bytes: Some(fixtures::xlsx(&[("A1", "Q1")])),
                series: Some(vec![series("North", [1., 2.5]), series("South", [3., 4.])]),
                ..Default::default()
            }),
        };
        let (patch, _) = deck.apply_edits(&[chart], &Default::default()).unwrap();
        let bytes = deck.save_patched_to_bytes(&patch).unwrap();
        let doc = loaded("a.pptx", &bytes).unwrap();
        let text = doc.text(0, 1000).text;
        assert!(
            text.contains("Revenue\nCategory | North | South\nQ1 | 1 | 3\nQ2 | 2.5 | 4"),
            "{text}"
        );
        assert_eq!(doc.summary()["slides"][0], "Revenue");

        let node = |text: &str| SmartArtNode {
            text: text.into(),
            ..Default::default()
        };
        let mut lines = Vec::new();
        frame_text(
            &GraphicFrameKind::SmartArt {
                rel_ids: vec![],
                fallback_drawing: None,
                nodes: vec![node("Plan"), node(" "), node("Build")],
                fallback_shapes: vec![],
            },
            &mut lines,
        );
        assert_eq!(lines, ["Plan", "Build"]);
    }
}
