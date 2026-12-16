//! Text-only import. No relationships, linked files, macros or network resources are opened.
use crate::{BudgetedZipReader, DraftChapter, ParsedBook, epub, split_txt};
use anyhow::{Context, Result, ensure};
use roxmltree::{Document, Node, ParsingOptions};
use std::{fs::File, io::Read, path::Path};

pub(crate) fn parse(path: &Path, ext: &str) -> Result<ParsedBook> {
    let limit = epub::MAX_DOC_BYTES;
    let bytes = match ext {
        "docx" | "odt" => {
            let member = if ext == "docx" {
                "word/document.xml"
            } else {
                "content.xml"
            };
            let mut archive =
                BudgetedZipReader::open(path, epub::MAX_TOTAL_EPUB_BYTES as u64, limit)?;
            archive.read(member, limit)?
        }
        _ => {
            let mut data = Vec::new();
            File::open(path)?
                .take(limit as u64 + 1)
                .read_to_end(&mut data)?;
            ensure!(data.len() <= limit, "Document exceeds 32 MiB");
            data
        }
    };
    parse_bytes(&bytes, ext)
}

pub(super) fn parse_bytes(bytes: &[u8], ext: &str) -> Result<ParsedBook> {
    if matches!(ext, "mobi" | "azw") {
        return crate::mobi::parse(bytes);
    }
    if ext == "rtf" {
        return crate::rtf::parse(bytes);
    }
    let xml = epub::decode_xml_utf8(bytes, ext)?;
    if matches!(ext, "html" | "htm" | "xhtml") {
        return epub::standalone_html(&xml);
    }
    let doc = Document::parse_with_options(
        &xml,
        ParsingOptions {
            nodes_limit: 1_000_000,
            allow_dtd: false,
            ..Default::default()
        },
    )?;
    let root = doc.root_element();
    let expected = match ext {
        "docx" => "document",
        "odt" => "document-content",
        _ => "FictionBook",
    };
    ensure!(
        root.tag_name().name() == expected,
        "Unexpected {ext} document root"
    );
    let title = if ext == "fb2" {
        root.descendants()
            .find(|n| n.has_tag_name("book-title"))
            .and_then(|n| n.text())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    } else {
        None
    };
    let mut parts = Sections::default();
    for body in root.children().filter(|n| n.has_tag_name("body")) {
        if ext == "fb2" && matches!(body.attribute("name"), Some("notes" | "comments")) {
            continue;
        }
        let content = if ext == "odt" {
            body.children()
                .find(|n| n.has_tag_name("text"))
                .context("Missing ODT text")?
        } else {
            body
        };
        paragraphs(content, ext, &mut parts, 0)?;
    }
    Ok(ParsedBook {
        author: None,
        chapters: parts.finish()?,
        title,
        cover: None,
        source_language: None,
    })
}

#[derive(Default)]
struct Sections {
    chapters: Vec<DraftChapter>,
    heading: Option<String>,
    text: String,
}
impl Sections {
    fn flush(&mut self) {
        if !self.text.is_empty() {
            self.chapters.push(DraftChapter {
                title: self.heading.take().unwrap_or_else(|| "Front Matter".into()),
                text: std::mem::take(&mut self.text),
                included: true,
            });
        }
    }
    fn push(&mut self, line: &str, heading: bool) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if heading {
            self.flush();
            self.heading = Some(line.chars().take(240).collect());
        }
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(line);
    }
    fn finish(mut self) -> Result<Vec<DraftChapter>> {
        if self.chapters.is_empty() && self.heading.is_none() {
            return split_txt(&self.text);
        }
        self.flush();
        Ok(self.chapters)
    }
}

fn skip(tag: &str) -> bool {
    matches!(
        tag,
        "del"
            | "moveFrom"
            | "annotation"
            | "tracked-changes"
            | "note"
            | "binary"
            | "script"
            | "style"
            | "drawing"
            | "object"
    )
}
fn paragraphs(body: Node<'_, '_>, ext: &str, sections: &mut Sections, depth: u32) -> Result<()> {
    ensure!(depth <= 128, "Excessive document nesting");
    for node in body.children().filter(Node::is_element) {
        let tag = node.tag_name().name();
        if skip(tag) {
            continue;
        }
        if matches!(tag, "p" | "h" | "v" | "subtitle" | "text-author") {
            let mut heading = tag == "h" || (ext == "fb2" && body.has_tag_name("title"));
            let mut line = String::new();
            collect_text(node, ext, &mut line, &mut heading, depth + 1)?;
            sections.push(&line, heading);
        } else {
            paragraphs(node, ext, sections, depth + 1)?;
        }
    }
    Ok(())
}
fn collect_text(
    parent: Node<'_, '_>,
    ext: &str,
    line: &mut String,
    heading: &mut bool,
    depth: u32,
) -> Result<()> {
    ensure!(depth <= 128, "Excessive document nesting");
    for node in parent.children() {
        let tag = node.tag_name().name();
        if skip(tag) {
            continue;
        }
        match tag {
            "pStyle" if ext == "docx" => {
                *heading = node.attributes().any(|a| {
                    a.name() == "val"
                        && matches!(
                            a.value().to_ascii_lowercase().as_str(),
                            "heading1" | "heading 1"
                        )
                })
            }
            "tab" | "s" => line.push(' '),
            "br" | "cr" | "line-break" => line.push('\n'),
            _ if node.is_text() && (ext != "docx" || parent.has_tag_name("t")) => {
                line.push_str(node.text().unwrap_or_default())
            }
            _ if node.is_element() => collect_text(node, ext, line, heading, depth + 1)?,
            _ => (),
        }
    }
    Ok(())
}
