//! Bounded pure-Rust text PDF parser with xref/ObjStm, FlateDecode, ToUnicode CMap, and encoding support.

use crate::DraftChapter;
use crate::txt::split_txt;
use anyhow::{Context, Result, bail, ensure};
use encoding_rs::WINDOWS_1252;
use flate2::read::{DeflateDecoder, ZlibDecoder};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

pub const MAX_PDF_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_PDF_PAGES: usize = 5000;
pub const MAX_PDF_TEXT_CHARS: usize = 64 * 1024 * 1024;

const MAX_STREAM_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;
const MAX_PDF_XREF_ENTRIES: usize = 500_000;
const MAX_PDF_DEPTH: usize = 32;

pub fn parse_pdf(path: &Path) -> Result<Vec<DraftChapter>> {
    parse_pdf_bytes(&read_pdf(path)?, path)
}

pub(super) fn read_pdf(path: &Path) -> Result<Vec<u8>> {
    ensure!(path.is_file(), "Story file not found: {}", path.display());
    let file =
        File::open(path).with_context(|| format!("Failed to read PDF: {}", path.display()))?;
    let len = file
        .metadata()
        .with_context(|| format!("Failed to read PDF: {}", path.display()))?
        .len();
    ensure!(
        len <= MAX_PDF_BYTES as u64,
        "PDF exceeds the size limit: {}",
        path.display()
    );

    let mut data = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    file.take((MAX_PDF_BYTES as u64) + 1)
        .read_to_end(&mut data)
        .with_context(|| format!("Failed to read PDF: {}", path.display()))?;
    ensure!(
        data.len() <= MAX_PDF_BYTES,
        "PDF exceeds the size limit: {}",
        path.display()
    );

    Ok(data)
}

#[cfg(windows)]
pub(super) fn validated_page_count(data: &[u8]) -> Result<usize> {
    // Apply the same trailer encryption checks and page-tree bounds before rendering.
    let mut doc = PdfDoc::parse(data)?;
    Ok(doc.collect_pages()?.len())
}

pub fn parse_pdf_bytes(data: &[u8], label_path: &Path) -> Result<Vec<DraftChapter>> {
    let header_scan = data.len().min(1024);
    let has_header = data[..header_scan].windows(5).any(|w| w == b"%PDF-");
    if !has_header {
        bail!("Invalid or malformed PDF: {}", label_path.display());
    }

    let mut doc = PdfDoc::parse(data)?;

    let pages = doc.collect_pages()?;

    if pages.is_empty() {
        bail!("PDF has no readable pages: {}", label_path.display());
    }
    if pages.len() > MAX_PDF_PAGES {
        bail!("PDF has too many pages ({} > {MAX_PDF_PAGES})", pages.len());
    }

    let mut texts: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    for page in &pages {
        let page_text = doc.extract_page_text(page)?;
        if page_text.trim().is_empty() {
            continue;
        }
        total_chars = total_chars.saturating_add(page_text.chars().count());
        if total_chars > MAX_PDF_TEXT_CHARS {
            bail!("PDF text content exceeds the safety limit");
        }
        texts.push(page_text);
    }

    if texts.is_empty() {
        bail!("PDF contains no extractable text (image-only/scanned PDF · PDF OCR off)");
    }

    split_txt(&texts.join("\n\n"))
}

#[derive(Debug, Clone, PartialEq)]
enum PdfObj {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Name(String),
    Str(Vec<u8>),
    Array(Vec<PdfObj>),
    Dict(HashMap<String, PdfObj>),
    Stream {
        dict: HashMap<String, PdfObj>,
        data: Vec<u8>,
    },
    Ref(u32, u16),
}

impl PdfObj {
    fn as_dict(&self) -> Option<&HashMap<String, PdfObj>> {
        match self {
            PdfObj::Dict(d) | PdfObj::Stream { dict: d, .. } => Some(d),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[PdfObj]> {
        match self {
            PdfObj::Array(a) => Some(a),
            _ => None,
        }
    }

    fn as_name(&self) -> Option<&str> {
        match self {
            PdfObj::Name(n) => Some(n),
            _ => None,
        }
    }

    fn as_int(&self) -> Option<i64> {
        match self {
            PdfObj::Int(i) => Some(*i),
            PdfObj::Real(f) if f.is_finite() => Some(*f as i64),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            PdfObj::Int(i) => Some(*i as f64),
            PdfObj::Real(f) => Some(*f),
            _ => None,
        }
    }

    fn as_ref(&self) -> Option<(u32, u16)> {
        match self {
            PdfObj::Ref(n, g) => Some((*n, *g)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum XrefEntry {
    Free,
    InUse(usize),
    Compressed { obj_stm: u32, index: usize },
}

struct PageNode {
    contents: Vec<(u32, u16)>,
    resources: HashMap<String, PdfObj>,
}

struct PdfDoc<'a> {
    data: &'a [u8],
    xref: HashMap<u32, XrefEntry>,
    root_ref: (u32, u16),
    obj_cache: HashMap<u32, PdfObj>,
    objstm_cache: HashMap<u32, HashMap<u32, PdfObj>>,
    font_cache: HashMap<(u32, u16), PdfFont>,
    unicode_maps: HashMap<(u32, u16), Arc<ToUnicodeCMap>>,
}

impl<'a> PdfDoc<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        let startxref = find_startxref(data).context("Invalid or malformed PDF")?;
        let mut xref: HashMap<u32, XrefEntry> = HashMap::new();
        let mut root_ref: Option<(u32, u16)> = None;
        let mut visited_xrefs: HashSet<usize> = HashSet::new();
        let mut cur_offset = Some(startxref);

        while let Some(offset) = cur_offset {
            ensure!(
                visited_xrefs.insert(offset),
                "Cyclic xref /Prev reference in PDF"
            );
            ensure!(offset < data.len(), "startxref out of bounds");

            let rest = skip_ws_and_comments(data, offset);
            if data[rest..].starts_with(b"xref") {
                let (entries, trailer) = parse_classic_xref(data, rest)?;
                for (num, entry) in entries {
                    xref.entry(num).or_insert(entry);
                    ensure!(
                        xref.len() <= MAX_PDF_XREF_ENTRIES,
                        "PDF xref limit exceeded"
                    );
                }
                if let Some(enc) = trailer.get("Encrypt")
                    && !matches!(enc, PdfObj::Null)
                {
                    bail!(
                        "PDF is password-protected; remove the password or export an unprotected copy"
                    );
                }
                if root_ref.is_none()
                    && let Some(r) = trailer.get("Root").and_then(PdfObj::as_ref)
                {
                    root_ref = Some(r);
                }
                cur_offset = trailer
                    .get("Prev")
                    .and_then(PdfObj::as_int)
                    .and_then(|v| usize::try_from(v).ok());
            } else {
                // Cross-reference stream object
                let (_, _, obj) = parse_indirect_obj(data, rest, None)?;
                let PdfObj::Stream {
                    dict,
                    data: raw_stream,
                } = obj
                else {
                    bail!("Expected xref table or xref stream at offset {offset}");
                };
                if let Some(enc) = dict.get("Encrypt")
                    && !matches!(enc, PdfObj::Null)
                {
                    bail!(
                        "PDF is password-protected; remove the password or export an unprotected copy"
                    );
                }
                ensure!(
                    dict.get("Type").and_then(PdfObj::as_name) == Some("XRef"),
                    "Invalid xref stream /Type"
                );
                if root_ref.is_none()
                    && let Some(r) = dict.get("Root").and_then(PdfObj::as_ref)
                {
                    root_ref = Some(r);
                }
                let decoded = decode_stream_bytes(&dict, &raw_stream)?;
                let entries = parse_xref_stream_entries(&dict, &decoded)?;
                for (num, entry) in entries {
                    xref.entry(num).or_insert(entry);
                    ensure!(
                        xref.len() <= MAX_PDF_XREF_ENTRIES,
                        "PDF xref limit exceeded"
                    );
                }
                cur_offset = dict
                    .get("Prev")
                    .and_then(PdfObj::as_int)
                    .and_then(|v| usize::try_from(v).ok());
            }
        }

        let root_ref = root_ref.context("Missing /Root in PDF trailer")?;
        Ok(Self {
            data,
            xref,
            root_ref,
            obj_cache: HashMap::new(),
            objstm_cache: HashMap::new(),
            font_cache: HashMap::new(),
            unicode_maps: HashMap::new(),
        })
    }

    fn get_object(&mut self, obj_num: u32, depth: usize) -> Result<PdfObj> {
        ensure!(
            depth <= MAX_PDF_DEPTH,
            "PDF indirect object recursion limit"
        );
        if let Some(cached) = self.obj_cache.get(&obj_num) {
            return Ok(cached.clone());
        }
        let Some(entry) = self.xref.get(&obj_num).copied() else {
            return Ok(PdfObj::Null);
        };
        let obj = match entry {
            XrefEntry::Free => PdfObj::Null,
            XrefEntry::InUse(offset) => {
                let mut length_hint: Option<usize> = None;
                // Peek if /Length is an indirect ref so we can resolve it safely.
                if let Ok((_, _, PdfObj::Dict(peek_dict))) =
                    parse_indirect_obj_header_only(self.data, offset)
                    && let Some(len_ref) = peek_dict.get("Length").and_then(PdfObj::as_ref)
                    && let Ok(PdfObj::Int(n)) = self.get_object(len_ref.0, depth + 1)
                    && let Ok(u) = usize::try_from(n)
                {
                    length_hint = Some(u);
                }
                let (_, _, parsed) = parse_indirect_obj(self.data, offset, length_hint)?;
                parsed
            }
            XrefEntry::Compressed { obj_stm, index } => {
                self.load_objstm(obj_stm, depth + 1)?;
                self.objstm_cache
                    .get(&obj_stm)
                    .and_then(|m| m.get(&obj_num))
                    .cloned()
                    .unwrap_or_else(|| {
                        let _ = index;
                        PdfObj::Null
                    })
            }
        };
        self.obj_cache.insert(obj_num, obj.clone());
        Ok(obj)
    }

    fn load_objstm(&mut self, stm_num: u32, depth: usize) -> Result<()> {
        if self.objstm_cache.contains_key(&stm_num) {
            return Ok(());
        }
        ensure!(depth <= MAX_PDF_DEPTH, "PDF ObjStm recursion limit");
        let obj = self.get_object(stm_num, depth)?;
        let PdfObj::Stream { dict, data } = obj else {
            bail!("Invalid /ObjStm {stm_num}");
        };
        let n = usize::try_from(dict.get("N").and_then(PdfObj::as_int).unwrap_or(0))?;
        let first = usize::try_from(dict.get("First").and_then(PdfObj::as_int).unwrap_or(0))?;
        let decoded = decode_stream_bytes(&dict, &data)?;
        ensure!(first <= decoded.len(), "Invalid /ObjStm /First offset");

        let mut header_lex = Lexer::new(&decoded[..first]);
        let mut pairs: Vec<(u32, usize)> = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let num = header_lex
                .next_token()?
                .and_then(|t| t.as_int())
                .and_then(|v| u32::try_from(v).ok())
                .context("Invalid ObjStm object number")?;
            let rel_off = header_lex
                .next_token()?
                .and_then(|t| t.as_int())
                .and_then(|v| usize::try_from(v).ok())
                .context("Invalid ObjStm object offset")?;
            pairs.push((num, first + rel_off));
        }

        let mut map = HashMap::with_capacity(pairs.len());
        for (idx, &(num, abs_off)) in pairs.iter().enumerate() {
            let end = pairs
                .get(idx + 1)
                .map(|&(_, next)| next)
                .unwrap_or(decoded.len())
                .min(decoded.len());
            if abs_off < end {
                let mut lex = Lexer::new(&decoded[abs_off..end]);
                if let Ok(parsed) = lex.parse_value() {
                    map.insert(num, parsed);
                }
            }
        }
        self.objstm_cache.insert(stm_num, map);
        Ok(())
    }

    fn resolve(&mut self, obj: &PdfObj, depth: usize) -> Result<PdfObj> {
        let mut current = obj.clone();
        let mut d = depth;
        while let PdfObj::Ref(n, _) = current {
            d += 1;
            ensure!(d <= MAX_PDF_DEPTH, "PDF reference recursion limit");
            current = self.get_object(n, d)?;
        }
        Ok(current)
    }

    fn collect_pages(&mut self) -> Result<Vec<PageNode>> {
        let catalog = self.get_object(self.root_ref.0, 0)?;
        let catalog_dict = catalog
            .as_dict()
            .context("PDF /Root is not a dictionary")?
            .clone();
        let pages_ref = catalog_dict
            .get("Pages")
            .and_then(PdfObj::as_ref)
            .context("PDF catalog missing /Pages")?;

        let mut pages = Vec::new();
        let mut visited = HashSet::new();
        self.walk_pages(pages_ref.0, &HashMap::new(), &mut visited, &mut pages, 0)?;
        Ok(pages)
    }

    fn walk_pages(
        &mut self,
        node_num: u32,
        inherited_resources: &HashMap<String, PdfObj>,
        visited: &mut HashSet<u32>,
        out: &mut Vec<PageNode>,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth <= MAX_PDF_DEPTH, "PDF /Pages tree too deep");
        ensure!(visited.insert(node_num), "Cyclic PDF /Pages tree");
        ensure!(
            out.len() <= MAX_PDF_PAGES,
            "PDF has too many pages (> {MAX_PDF_PAGES})"
        );

        let obj = self.get_object(node_num, 0)?;
        let dict = obj.as_dict().context("Invalid PDF page node")?.clone();

        let mut merged_resources = inherited_resources.clone();
        if let Some(res_obj) = dict.get("Resources") {
            let resolved_res = self.resolve(res_obj, 0)?;
            if let Some(res_dict) = resolved_res.as_dict() {
                for (k, v) in res_dict {
                    merged_resources.insert(k.clone(), v.clone());
                }
            }
        }

        let node_type = dict.get("Type").and_then(PdfObj::as_name);
        if node_type == Some("Pages") || dict.contains_key("Kids") {
            let kids_obj = dict.get("Kids").context("PDF /Pages node missing /Kids")?;
            let resolved_kids = self.resolve(kids_obj, 0)?;
            let kids = resolved_kids
                .as_array()
                .context("PDF /Kids is not an array")?;
            for kid in kids {
                if let Some((kid_num, _)) = kid.as_ref() {
                    self.walk_pages(kid_num, &merged_resources, visited, out, depth + 1)?;
                }
            }
            return Ok(());
        }

        let mut contents = Vec::new();
        if let Some(c_obj) = dict.get("Contents") {
            match c_obj {
                PdfObj::Ref(n, g) => contents.push((*n, *g)),
                PdfObj::Array(arr) => {
                    for item in arr {
                        let resolved_item = self.resolve(item, 0)?;
                        if let Some(r) = item.as_ref() {
                            contents.push(r);
                        } else if let PdfObj::Array(inner) = resolved_item {
                            for sub in inner {
                                if let Some(r) = sub.as_ref() {
                                    contents.push(r);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        out.push(PageNode {
            contents,
            resources: merged_resources,
        });
        Ok(())
    }

    fn extract_page_text(&mut self, page: &PageNode) -> Result<String> {
        if page.contents.is_empty() {
            return Ok(String::new());
        }
        let mut combined_stream = Vec::new();
        for &(num, _) in &page.contents {
            let obj = self.get_object(num, 0)?;
            if let PdfObj::Stream { dict, data } = obj {
                let decoded = decode_stream_bytes(&dict, &data)?;
                if !combined_stream.is_empty() {
                    combined_stream.push(b'\n');
                }
                combined_stream.extend_from_slice(&decoded);
                ensure!(
                    combined_stream.len() <= MAX_STREAM_DECOMPRESSED_BYTES,
                    "PDF page content stream exceeds safety limit"
                );
            }
        }

        let fonts = self.resolve_fonts(&page.resources)?;
        let xobjects = self.resolve_xobject_refs(&page.resources)?;

        let mut extractor = TextExtractor {
            doc: self,
            fonts,
            xobjects,
            output: String::new(),
            current_font: None,
            font_size: 12.0,
            leading: 14.0,
            line_x: 0.0,
            line_y: 0.0,
            has_emitted_text: false,
            last_emitted_y: 0.0,
            state_stack: Vec::new(),
            visited_forms: HashSet::new(),
        };
        extractor.run_stream(&combined_stream, 0)?;
        Ok(extractor.output)
    }

    fn resolve_fonts(
        &mut self,
        resources: &HashMap<String, PdfObj>,
    ) -> Result<HashMap<String, PdfFont>> {
        let mut map = HashMap::new();
        let Some(font_entry) = resources.get("Font") else {
            return Ok(map);
        };
        let resolved = self.resolve(font_entry, 0)?;
        let Some(font_dict) = resolved.as_dict() else {
            return Ok(map);
        };
        for (name, val) in font_dict {
            let font = if let Some((num, gen_num)) = val.as_ref() {
                if let Some(cached) = self.font_cache.get(&(num, gen_num)) {
                    cached.clone()
                } else {
                    let obj = self.get_object(num, 0)?;
                    let parsed = self.parse_font(&obj)?;
                    self.font_cache.insert((num, gen_num), parsed.clone());
                    parsed
                }
            } else {
                self.parse_font(val)?
            };
            map.insert(name.clone(), font);
        }
        Ok(map)
    }

    fn resolve_xobject_refs(
        &mut self,
        resources: &HashMap<String, PdfObj>,
    ) -> Result<HashMap<String, (u32, u16)>> {
        let mut map = HashMap::new();
        let Some(xo_entry) = resources.get("XObject") else {
            return Ok(map);
        };
        let resolved = self.resolve(xo_entry, 0)?;
        let Some(xo_dict) = resolved.as_dict() else {
            return Ok(map);
        };
        for (name, val) in xo_dict {
            if let Some(r) = val.as_ref() {
                map.insert(name.clone(), r);
            }
        }
        Ok(map)
    }

    fn parse_font(&mut self, obj: &PdfObj) -> Result<PdfFont> {
        let Some(dict) = obj.as_dict() else {
            return Ok(PdfFont::default());
        };
        let dict = dict.clone();

        let subtype = dict.get("Subtype").and_then(PdfObj::as_name).unwrap_or("");
        let is_type0 = subtype == "Type0";

        // Page-local font dictionaries can refer to the same ToUnicode stream.
        // Only share successfully decoded indirect maps within this document.
        let reference = dict.get("ToUnicode").and_then(PdfObj::as_ref);
        let mut to_unicode = reference.and_then(|key| self.unicode_maps.get(&key).cloned());
        if to_unicode.is_none()
            && let Some(tu_obj) = dict.get("ToUnicode")
            && let PdfObj::Stream {
                dict: tu_dict,
                data: tu_data,
            } = self.resolve(tu_obj, 0)?
            && let Ok(decoded) = decode_stream_bytes(&tu_dict, &tu_data)
        {
            let map = Arc::new(ToUnicodeCMap::parse(&decoded));
            if let Some(key) = reference {
                self.unicode_maps.insert(key, Arc::clone(&map));
            }
            to_unicode = Some(map);
        }

        let mut encoding_kind = BaseEncoding::WinAnsi;
        let mut differences: HashMap<u8, String> = HashMap::new();
        if let Some(enc_obj) = dict.get("Encoding") {
            let resolved_enc = self.resolve(enc_obj, 0)?;
            match resolved_enc {
                PdfObj::Name(name) => {
                    encoding_kind = BaseEncoding::from_name(&name);
                }
                PdfObj::Dict(enc_dict) => {
                    if let Some(base) = enc_dict.get("BaseEncoding").and_then(PdfObj::as_name) {
                        encoding_kind = BaseEncoding::from_name(base);
                    }
                    if let Some(diff_obj) = enc_dict.get("Differences")
                        && let PdfObj::Array(arr) = self.resolve(diff_obj, 0)?
                    {
                        let mut code: i64 = 0;
                        for item in arr {
                            match item {
                                PdfObj::Int(n) => code = n,
                                PdfObj::Name(glyph) => {
                                    if (0..=255).contains(&code)
                                        && let Some(ch) = adobe_glyph_to_str(&glyph)
                                    {
                                        differences.insert(code as u8, ch);
                                    }
                                    code += 1;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        } else if is_type0 {
            encoding_kind = BaseEncoding::IdentityH;
        }

        Ok(PdfFont {
            is_type0,
            encoding: encoding_kind,
            differences,
            to_unicode,
        })
    }
}

struct TextExtractor<'a, 'b> {
    doc: &'a mut PdfDoc<'b>,
    fonts: HashMap<String, PdfFont>,
    xobjects: HashMap<String, (u32, u16)>,
    output: String,
    current_font: Option<String>,
    font_size: f64,
    leading: f64,
    line_x: f64,
    line_y: f64,
    has_emitted_text: bool,
    last_emitted_y: f64,
    state_stack: Vec<(Option<String>, f64, f64)>,
    visited_forms: HashSet<u32>,
}

#[derive(Debug, Clone)]
enum StreamToken {
    Op(String),
    Val(PdfObj),
}

impl TextExtractor<'_, '_> {
    fn run_stream(&mut self, bytes: &[u8], depth: usize) -> Result<()> {
        ensure!(depth <= MAX_PDF_DEPTH, "PDF Form XObject recursion limit");
        let tokens = tokenize_content_stream(bytes)?;
        let mut operands: Vec<PdfObj> = Vec::new();

        for tok in tokens {
            match tok {
                StreamToken::Val(v) => {
                    if operands.len() < 256 {
                        operands.push(v);
                    }
                }
                StreamToken::Op(op) => {
                    self.exec_op(&op, &operands, depth)?;
                    operands.clear();
                }
            }
        }
        Ok(())
    }

    fn exec_op(&mut self, op: &str, args: &[PdfObj], depth: usize) -> Result<()> {
        match op {
            "q" => {
                self.state_stack
                    .push((self.current_font.clone(), self.font_size, self.leading));
            }
            "Q" => {
                if let Some((f, sz, ld)) = self.state_stack.pop() {
                    self.current_font = f;
                    self.font_size = sz;
                    self.leading = ld;
                }
            }
            "BT" => {
                self.line_x = 0.0;
                self.line_y = 0.0;
            }
            "ET" => {
                if self.has_emitted_text && !self.output.ends_with('\n') {
                    self.output.push('\n');
                }
            }
            "Tf" => {
                if args.len() >= 2
                    && let Some(name) = args[args.len() - 2].as_name()
                    && let Some(sz) = args[args.len() - 1].as_f64()
                {
                    self.current_font = Some(name.to_owned());
                    self.font_size = sz.abs().max(1.0);
                }
            }
            "TL" => {
                if let Some(ld) = args.last().and_then(PdfObj::as_f64) {
                    self.leading = ld;
                }
            }
            "Td" | "TD" => {
                if args.len() >= 2
                    && let (Some(tx), Some(ty)) =
                        (args[args.len() - 2].as_f64(), args[args.len() - 1].as_f64())
                {
                    if op == "TD" {
                        self.leading = -ty;
                    }
                    self.line_x += tx;
                    self.line_y += ty;
                    if ty.abs() > 0.1 {
                        self.emit_newline();
                    } else if tx > self.font_size * 0.25 {
                        self.emit_space();
                    }
                }
            }
            "T*" => {
                self.line_y -= self.leading;
                self.emit_newline();
            }
            "Tm" => {
                if args.len() >= 6
                    && let (Some(e), Some(f)) =
                        (args[args.len() - 2].as_f64(), args[args.len() - 1].as_f64())
                {
                    if self.has_emitted_text && (f - self.last_emitted_y).abs() > 0.5 {
                        self.emit_newline();
                    } else if self.has_emitted_text && (e - self.line_x) > self.font_size * 0.25 {
                        self.emit_space();
                    }
                    self.line_x = e;
                    self.line_y = f;
                }
            }
            "Tj" => {
                if let Some(PdfObj::Str(bytes)) = args.last() {
                    let s = self.decode_text(bytes);
                    self.emit_text(&s);
                }
            }
            "TJ" => {
                if let Some(PdfObj::Array(items)) = args.last() {
                    for item in items {
                        match item {
                            PdfObj::Str(bytes) => {
                                let s = self.decode_text(bytes);
                                self.emit_text(&s);
                            }
                            PdfObj::Int(n) if *n < -180 => {
                                self.emit_space();
                            }
                            PdfObj::Real(r) if *r < -180.0 => {
                                self.emit_space();
                            }
                            _ => {}
                        }
                    }
                }
            }
            "'" => {
                self.line_y -= self.leading;
                self.emit_newline();
                if let Some(PdfObj::Str(bytes)) = args.last() {
                    let s = self.decode_text(bytes);
                    self.emit_text(&s);
                }
            }
            "\"" => {
                self.line_y -= self.leading;
                self.emit_newline();
                if let Some(PdfObj::Str(bytes)) = args.last() {
                    let s = self.decode_text(bytes);
                    self.emit_text(&s);
                }
            }
            "Do" => {
                if let Some(name) = args.last().and_then(PdfObj::as_name)
                    && let Some(&(obj_num, _)) = self.xobjects.get(name)
                    // An image cannot contribute text. Repeated Do commands for cached
                    // backgrounds would otherwise copy the entire stream on each page.
                    && !matches!(self.doc.obj_cache.get(&obj_num), Some(PdfObj::Stream { dict, .. })
                        if dict.get("Subtype").and_then(PdfObj::as_name) == Some("Image"))
                    && self.visited_forms.insert(obj_num)
                {
                    let obj = self.doc.get_object(obj_num, 0)?;
                    if let PdfObj::Stream { dict, data } = obj
                        && dict.get("Subtype").and_then(PdfObj::as_name) == Some("Form")
                    {
                        let decoded = decode_stream_bytes(&dict, &data)?;
                        // A Form without local resources inherits both maps unchanged.
                        let mut saved = None;
                        if let Some(res_obj) = dict.get("Resources")
                            && let Some(res_dict) = self.doc.resolve(res_obj, 0)?.as_dict()
                        {
                            let new_fonts = self.doc.resolve_fonts(res_dict)?;
                            let new_xo = self.doc.resolve_xobject_refs(res_dict)?;
                            if !new_fonts.is_empty() || !new_xo.is_empty() {
                                saved = Some((self.fonts.clone(), self.xobjects.clone()));
                                self.fonts.extend(new_fonts);
                                self.xobjects.extend(new_xo);
                            }
                        }
                        let res = self.run_stream(&decoded, depth + 1);
                        if let Some((fonts, xobjects)) = saved {
                            self.fonts = fonts;
                            self.xobjects = xobjects;
                        }
                        self.visited_forms.remove(&obj_num);
                        res?;
                    } else {
                        self.visited_forms.remove(&obj_num);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn decode_text(&self, bytes: &[u8]) -> String {
        if let Some(font_name) = &self.current_font
            && let Some(font) = self.fonts.get(font_name)
        {
            return font.decode_bytes(bytes);
        }
        PdfFont::default().decode_bytes(bytes)
    }

    fn emit_newline(&mut self) {
        if self.has_emitted_text && !self.output.ends_with('\n') {
            self.output.push('\n');
        }
    }

    fn emit_space(&mut self) {
        if self.has_emitted_text && !self.output.ends_with([' ', '\n', '\t']) {
            self.output.push(' ');
        }
    }

    fn emit_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.output.push_str(text);
        self.has_emitted_text = true;
        self.last_emitted_y = self.line_y;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BaseEncoding {
    WinAnsi,
    MacRoman,
    Standard,
    PdfDoc,
    IdentityH,
}

impl BaseEncoding {
    fn from_name(name: &str) -> Self {
        match name {
            "MacRomanEncoding" => Self::MacRoman,
            "StandardEncoding" => Self::Standard,
            "PDFDocEncoding" => Self::PdfDoc,
            "Identity-H" | "Identity-V" => Self::IdentityH,
            _ => Self::WinAnsi,
        }
    }
}

#[derive(Debug, Clone)]
struct PdfFont {
    is_type0: bool,
    encoding: BaseEncoding,
    differences: HashMap<u8, String>,
    // Pages and nested forms clone fonts, but the decoded CMap can be large and is immutable.
    to_unicode: Option<Arc<ToUnicodeCMap>>,
}

impl Default for PdfFont {
    fn default() -> Self {
        Self {
            is_type0: false,
            encoding: BaseEncoding::WinAnsi,
            differences: HashMap::new(),
            to_unicode: None,
        }
    }
}

impl PdfFont {
    fn decode_bytes(&self, bytes: &[u8]) -> String {
        if let Some(cmap) = &self.to_unicode {
            return cmap.decode(
                bytes,
                self.is_type0 || self.encoding == BaseEncoding::IdentityH,
            );
        }
        if self.encoding == BaseEncoding::IdentityH && bytes.len().is_multiple_of(2) {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&c| u16::from_be_bytes(c))
                .collect();
            return String::from_utf16_lossy(&units);
        }
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            if let Some(diff) = self.differences.get(&b) {
                out.push_str(diff);
            } else {
                out.push(decode_single_byte(b, self.encoding));
            }
        }
        out
    }
}

fn decode_single_byte(b: u8, enc: BaseEncoding) -> char {
    match enc {
        BaseEncoding::WinAnsi | BaseEncoding::Standard | BaseEncoding::IdentityH => {
            let buf = [b];
            let (s, _, _) = WINDOWS_1252.decode(&buf);
            s.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER)
        }
        BaseEncoding::PdfDoc => match b {
            0x80 => '\u{2022}',
            0x81 => '\u{2020}',
            0x82 => '\u{2021}',
            0x83 => '\u{2026}',
            0x84 => '\u{2014}',
            0x85 => '\u{2013}',
            0x86 => '\u{0192}',
            0x87 => '\u{2044}',
            0x88 => '\u{2039}',
            0x89 => '\u{203A}',
            0x8A => '\u{2212}',
            0x8B => '\u{2030}',
            0x8C => '\u{201E}',
            0x8D => '\u{201C}',
            0x8E => '\u{201D}',
            0x8F => '\u{2018}',
            0x90 => '\u{2019}',
            0x91 => '\u{201A}',
            0x92 => '\u{2122}',
            0x93 => '\u{FB01}',
            0x94 => '\u{FB02}',
            0x95 => '\u{0141}',
            0x96 => '\u{0152}',
            0x97 => '\u{0160}',
            0x98 => '\u{0178}',
            0x99 => '\u{017D}',
            0x9A => '\u{0131}',
            0x9B => '\u{0142}',
            0x9C => '\u{0153}',
            0x9D => '\u{0161}',
            0x9E => '\u{017E}',
            0xA0 => '\u{20AC}',
            _ => b as char,
        },
        BaseEncoding::MacRoman => {
            if b < 128 {
                b as char
            } else {
                const MAC_HIGH: [char; 128] = [
                    'Ä', 'Å', 'Ç', 'É', 'Ñ', 'Ö', 'Ü', 'á', 'à', 'â', 'ä', 'ã', 'å', 'ç', 'é', 'è',
                    'ê', 'ë', 'í', 'ì', 'î', 'ï', 'ñ', 'ó', 'ò', 'ô', 'ö', 'õ', 'ú', 'ù', 'û', 'ü',
                    '†', '°', '¢', '£', '§', '•', '¶', 'ß', '®', '©', '™', '´', '¨', '≠', 'Æ', 'Ø',
                    '∞', '±', '≤', '≥', '¥', 'µ', '∂', '∑', '∏', 'π', '∫', 'ª', 'º', 'Ω', 'æ', 'ø',
                    '¿', '¡', '¬', '√', 'ƒ', '≈', '∆', '«', '»', '…', '\u{00A0}', 'À', 'Ã', 'Õ',
                    'Œ', 'œ', '–', '—', '“', '”', '‘', '’', '÷', '◊', 'ÿ', 'Ÿ', '⁄', '€', '‹', '›',
                    'ﬁ', 'ﬂ', '‡', '·', '‚', '„', '‰', 'Â', 'Ê', 'Á', 'Ë', 'È', 'Í', 'Î', 'Ï', 'Ì',
                    'Ó', 'Ô', '\u{F8FF}', 'Ò', 'Ú', 'Û', 'Ù', 'ı', 'ˆ', '˜', '¯', '˘', '˙', '˚',
                    '¸', '˝', '˛', 'ˇ',
                ];
                MAC_HIGH[usize::from(b - 128)]
            }
        }
    }
}

#[derive(Debug)]
struct ToUnicodeCMap {
    map: HashMap<Vec<u8>, String>,
    code_lengths: Vec<usize>,
}

impl ToUnicodeCMap {
    fn parse(data: &[u8]) -> Self {
        let mut map: HashMap<Vec<u8>, String> = HashMap::new();
        let mut lengths: HashSet<usize> = HashSet::new();
        let tokens = tokenize_cmap(data);
        let mut i = 0;

        while i < tokens.len() {
            match tokens[i].as_str() {
                "begincodespacerange" => {
                    i += 1;
                    while i < tokens.len() && tokens[i] != "endcodespacerange" {
                        if let Some(lo) = parse_cmap_hex(&tokens[i])
                            && !lo.is_empty()
                        {
                            lengths.insert(lo.len());
                        }
                        if i + 1 < tokens.len()
                            && tokens[i + 1] != "endcodespacerange"
                            && let Some(hi) = parse_cmap_hex(&tokens[i + 1])
                            && !hi.is_empty()
                        {
                            lengths.insert(hi.len());
                        }
                        i += 2;
                    }
                }
                "beginbfchar" => {
                    i += 1;
                    while i + 1 < tokens.len() && tokens[i] != "endbfchar" {
                        if let (Some(src), Some(dst)) =
                            (parse_cmap_hex(&tokens[i]), parse_cmap_hex(&tokens[i + 1]))
                            && !src.is_empty()
                        {
                            lengths.insert(src.len());
                            map.insert(src, decode_utf16be_hex(&dst));
                        }
                        i += 2;
                    }
                }
                "beginbfrange" => {
                    i += 1;
                    while i + 2 < tokens.len() && tokens[i] != "endbfrange" {
                        let lo = parse_cmap_hex(&tokens[i]);
                        let hi = parse_cmap_hex(&tokens[i + 1]);
                        if tokens[i + 2] == "[" {
                            let mut arr_i = i + 3;
                            let mut dst_items: Vec<Vec<u8>> = Vec::new();
                            while arr_i < tokens.len() && tokens[arr_i] != "]" {
                                if let Some(b) = parse_cmap_hex(&tokens[arr_i]) {
                                    dst_items.push(b);
                                }
                                arr_i += 1;
                            }
                            if let (Some(lo), Some(hi)) = (lo, hi)
                                && !lo.is_empty()
                                && lo.len() == hi.len()
                                && lo.len() <= 4
                            {
                                lengths.insert(lo.len());
                                let lo_val = bytes_to_u32(&lo);
                                let hi_val = bytes_to_u32(&hi);
                                if hi_val >= lo_val && (hi_val - lo_val) <= 65_536 {
                                    for (offset, dst) in dst_items.iter().enumerate() {
                                        let code = lo_val + offset as u32;
                                        if code > hi_val {
                                            break;
                                        }
                                        map.insert(
                                            u32_to_bytes(code, lo.len()),
                                            decode_utf16be_hex(dst),
                                        );
                                    }
                                }
                            }
                            i = arr_i + 1;
                        } else {
                            if let (Some(lo), Some(hi), Some(dst_start)) =
                                (lo, hi, parse_cmap_hex(&tokens[i + 2]))
                                && !lo.is_empty()
                                && lo.len() == hi.len()
                                && lo.len() <= 4
                            {
                                lengths.insert(lo.len());
                                let lo_val = bytes_to_u32(&lo);
                                let hi_val = bytes_to_u32(&hi);
                                if hi_val >= lo_val && (hi_val - lo_val) <= 65_536 {
                                    let mut cur_dst = dst_start;
                                    for code in lo_val..=hi_val {
                                        map.insert(
                                            u32_to_bytes(code, lo.len()),
                                            decode_utf16be_hex(&cur_dst),
                                        );
                                        increment_be_bytes(&mut cur_dst);
                                    }
                                }
                            }
                            i += 3;
                        }
                    }
                }
                _ => i += 1,
            }
        }

        let mut code_lengths: Vec<usize> = lengths.into_iter().collect();
        code_lengths.sort_unstable_by(|a, b| b.cmp(a));
        Self { map, code_lengths }
    }

    fn decode(&self, bytes: &[u8], prefer_two_byte: bool) -> String {
        let mut out = String::new();
        let mut i = 0;
        let default_step = if prefer_two_byte { 2 } else { 1 };
        while i < bytes.len() {
            let mut matched = false;
            for &len in &self.code_lengths {
                if i + len <= bytes.len()
                    && let Some(s) = self.map.get(&bytes[i..i + len])
                {
                    out.push_str(s);
                    i += len;
                    matched = true;
                    break;
                }
            }
            if !matched {
                if default_step == 2 && i + 2 <= bytes.len() {
                    let u = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
                    if let Some(ch) = char::from_u32(u32::from(u)) {
                        out.push(ch);
                    }
                    i += 2;
                } else {
                    out.push(decode_single_byte(bytes[i], BaseEncoding::WinAnsi));
                    i += 1;
                }
            }
        }
        out
    }
}

fn tokenize_cmap(data: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b'%' {
            while i < data.len() && data[i] != b'\n' && data[i] != b'\r' {
                i += 1;
            }
        } else if b == b'<' {
            let start = i;
            i += 1;
            if i < data.len() && data[i] == b'<' {
                i += 1;
                out.push("<<".to_owned());
            } else {
                while i < data.len() && data[i] != b'>' {
                    i += 1;
                }
                if i < data.len() {
                    i += 1;
                }
                out.push(String::from_utf8_lossy(&data[start..i]).into_owned());
            }
        } else if b == b'>' {
            i += 1;
            if i < data.len() && data[i] == b'>' {
                i += 1;
                out.push(">>".to_owned());
            }
        } else if b == b'[' || b == b']' {
            out.push((b as char).to_string());
            i += 1;
        } else {
            let start = i;
            while i < data.len()
                && !data[i].is_ascii_whitespace()
                && !matches!(data[i], b'<' | b'>' | b'[' | b']' | b'%')
            {
                i += 1;
            }
            out.push(String::from_utf8_lossy(&data[start..i]).into_owned());
        }
    }
    out
}

fn parse_cmap_hex(tok: &str) -> Option<Vec<u8>> {
    let inner = tok.strip_prefix('<')?.strip_suffix('>')?;
    let hex: String = inner.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if hex.is_empty() {
        return Some(Vec::new());
    }
    let padded = if hex.len().is_multiple_of(2) {
        hex
    } else {
        format!("{hex}0")
    };
    let mut bytes = Vec::with_capacity(padded.len() / 2);
    for pair in padded.as_bytes().as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).ok()?;
        bytes.push(u8::from_str_radix(s, 16).ok()?);
    }
    Some(bytes)
}

fn decode_utf16be_hex(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if bytes.len() == 1 {
        return (bytes[0] as char).to_string();
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_be_bytes(c))
        .collect();
    String::from_utf16_lossy(&units)
}

fn bytes_to_u32(bytes: &[u8]) -> u32 {
    let mut v = 0u32;
    for &b in bytes {
        v = (v << 8) | u32::from(b);
    }
    v
}

fn u32_to_bytes(val: u32, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for i in 0..len {
        out[len - 1 - i] = ((val >> (i * 8)) & 0xFF) as u8;
    }
    out
}

fn increment_be_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut().rev() {
        if *b < 0xFF {
            *b += 1;
            return;
        }
        *b = 0;
    }
}

fn adobe_glyph_to_str(name: &str) -> Option<String> {
    if let Some(rest) = name.strip_prefix("uni")
        && rest.len() >= 4
        && rest.len().is_multiple_of(4)
        && rest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let mut units = Vec::with_capacity(rest.len() / 4);
        for chunk in rest.as_bytes().as_chunks::<4>().0 {
            let hex = std::str::from_utf8(chunk).ok()?;
            units.push(u16::from_str_radix(hex, 16).ok()?);
        }
        return Some(String::from_utf16_lossy(&units));
    }
    if let Some(rest) = name.strip_prefix('u')
        && (4..=6).contains(&rest.len())
        && rest.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(code) = u32::from_str_radix(rest, 16)
        && let Some(ch) = char::from_u32(code)
    {
        return Some(ch.to_string());
    }
    let mapped = match name {
        "space" | "nbspace" => " ",
        "exclam" => "!",
        "quotedbl" => "\"",
        "numbersign" => "#",
        "dollar" => "$",
        "percent" => "%",
        "ampersand" => "&",
        "quotesingle" => "'",
        "parenleft" => "(",
        "parenright" => ")",
        "asterisk" => "*",
        "plus" => "+",
        "comma" => ",",
        "hyphen" | "minus" | "sfthyphen" => "-",
        "period" => ".",
        "slash" => "/",
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" => "3",
        "four" => "4",
        "five" => "5",
        "six" => "6",
        "seven" => "7",
        "eight" => "8",
        "nine" => "9",
        "colon" => ":",
        "semicolon" => ";",
        "less" => "<",
        "equal" => "=",
        "greater" => ">",
        "question" => "?",
        "at" => "@",
        "bracketleft" => "[",
        "backslash" => "\\",
        "bracketright" => "]",
        "asciicircum" => "^",
        "underscore" => "_",
        "grave" => "`",
        "braceleft" => "{",
        "bar" => "|",
        "braceright" => "}",
        "asciitilde" => "~",
        "endash" => "–",
        "emdash" => "—",
        "quoteleft" => "‘",
        "quoteright" => "’",
        "quotedblleft" => "“",
        "quotedblright" => "”",
        "bullet" => "•",
        "ellipsis" => "…",
        "guillemotleft" => "«",
        "guillemotright" => "»",
        "fi" => "fi",
        "fl" => "fl",
        "ff" => "ff",
        "ffi" => "ffi",
        "ffl" => "ffl",
        "Agrave" => "À",
        "Aacute" => "Á",
        "Acircumflex" => "Â",
        "Atilde" => "Ã",
        "Adieresis" => "Ä",
        "Ccedilla" => "Ç",
        "Egrave" => "È",
        "Eacute" => "É",
        "Ecircumflex" => "Ê",
        "Edieresis" => "Ë",
        "Igrave" => "Ì",
        "Iacute" => "Í",
        "Icircumflex" => "Î",
        "Idieresis" => "Ï",
        "Eth" | "Dcroat" => "Đ",
        "Ntilde" => "Ñ",
        "Ograve" => "Ò",
        "Oacute" => "Ó",
        "Ocircumflex" => "Ô",
        "Otilde" => "Õ",
        "Odieresis" => "Ö",
        "Ohorn" => "Ơ",
        "Ugrave" => "Ù",
        "Uacute" => "Ú",
        "Ucircumflex" => "Û",
        "Udieresis" => "Ü",
        "Uhorn" => "Ư",
        "Yacute" => "Ý",
        "agrave" => "à",
        "aacute" => "á",
        "acircumflex" => "â",
        "atilde" => "ã",
        "adieresis" => "ä",
        "ccedilla" => "ç",
        "egrave" => "è",
        "eacute" => "é",
        "ecircumflex" => "ê",
        "edieresis" => "ë",
        "igrave" => "ì",
        "iacute" => "í",
        "icircumflex" => "î",
        "idieresis" => "ï",
        "dcroat" => "đ",
        "ntilde" => "ñ",
        "ograve" => "ò",
        "oacute" => "ó",
        "ocircumflex" => "ô",
        "otilde" => "õ",
        "odieresis" => "ö",
        "ohorn" => "ơ",
        "ugrave" => "ù",
        "uacute" => "ú",
        "ucircumflex" => "û",
        "udieresis" => "ü",
        "uhorn" => "ư",
        "yacute" => "ý",
        "ydieresis" => "ÿ",
        _ if name.len() == 1 && name.is_ascii() => name,
        _ => return None,
    };
    Some(mapped.to_owned())
}

fn find_startxref(data: &[u8]) -> Result<usize> {
    let search_start = data.len().saturating_sub(4096);
    let tail = &data[search_start..];
    let pos = tail
        .windows(9)
        .rposition(|w| w == b"startxref")
        .context("Missing startxref")?;
    let mut lex = Lexer::new(&tail[pos + 9..]);
    let tok = lex.next_token()?.context("Missing startxref offset")?;
    let off = tok.as_int().context("Invalid startxref offset")?;
    usize::try_from(off).context("Negative startxref offset")
}

type ClassicXref = (Vec<(u32, XrefEntry)>, HashMap<String, PdfObj>);

fn parse_classic_xref(data: &[u8], offset: usize) -> Result<ClassicXref> {
    let mut lex = Lexer::new(&data[offset..]);
    let kw = lex.next_word()?;
    ensure!(kw.as_deref() == Some("xref"), "Expected xref keyword");

    let mut entries = Vec::new();
    loop {
        lex.skip_ws_and_comments();
        if lex.starts_with(b"trailer") {
            let _ = lex.next_word()?;
            break;
        }
        let first_num = lex
            .next_token()?
            .and_then(|t| t.as_int())
            .and_then(|v| u32::try_from(v).ok())
            .context("Invalid xref subsection start")?;
        let count = lex
            .next_token()?
            .and_then(|t| t.as_int())
            .and_then(|v| usize::try_from(v).ok())
            .context("Invalid xref subsection count")?;
        ensure!(
            entries.len() + count <= MAX_PDF_XREF_ENTRIES,
            "PDF xref limit exceeded"
        );
        for i in 0..count {
            let off_val = lex
                .next_token()?
                .and_then(|t| t.as_int())
                .context("Invalid xref entry offset")?;
            let _gen = lex
                .next_token()?
                .and_then(|t| t.as_int())
                .context("Invalid xref entry gen")?;
            let flag = lex.next_word()?.context("Invalid xref entry flag")?;
            let num = first_num + i as u32;
            if flag == "n" {
                let off = usize::try_from(off_val).context("Negative xref offset")?;
                entries.push((num, XrefEntry::InUse(off)));
            } else {
                entries.push((num, XrefEntry::Free));
            }
        }
    }

    let trailer_val = lex.parse_value()?;
    let trailer = trailer_val
        .as_dict()
        .context("PDF trailer is not a dictionary")?
        .clone();
    Ok((entries, trailer))
}

fn parse_xref_stream_entries(
    dict: &HashMap<String, PdfObj>,
    stream: &[u8],
) -> Result<Vec<(u32, XrefEntry)>> {
    let w_arr = dict
        .get("W")
        .and_then(PdfObj::as_array)
        .context("XRef stream missing /W")?;
    ensure!(w_arr.len() == 3, "XRef /W must have 3 elements");
    let w0 = usize::try_from(w_arr[0].as_int().context("Invalid /W[0]")?)?;
    let w1 = usize::try_from(w_arr[1].as_int().context("Invalid /W[1]")?)?;
    let w2 = usize::try_from(w_arr[2].as_int().context("Invalid /W[2]")?)?;
    let row_len = w0 + w1 + w2;
    ensure!(
        row_len > 0 && w0 <= 8 && w1 <= 8 && w2 <= 8,
        "Invalid /W widths"
    );

    let size = u32::try_from(dict.get("Size").and_then(PdfObj::as_int).unwrap_or(0))?;
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    if let Some(idx_arr) = dict.get("Index").and_then(PdfObj::as_array) {
        ensure!(idx_arr.len().is_multiple_of(2), "Invalid XRef /Index");
        for pair in idx_arr.as_chunks::<2>().0 {
            let start = u32::try_from(pair[0].as_int().context("Invalid /Index start")?)?;
            let count = u32::try_from(pair[1].as_int().context("Invalid /Index count")?)?;
            ranges.push((start, count));
        }
    } else {
        ranges.push((0, size));
    }

    let mut entries = Vec::new();
    let mut pos = 0usize;
    for (start, count) in ranges {
        for i in 0..count {
            ensure!(pos + row_len <= stream.len(), "Truncated XRef stream");
            let row = &stream[pos..pos + row_len];
            pos += row_len;
            let f0 = if w0 == 0 { 1 } else { read_be_u64(&row[..w0]) };
            let f1 = read_be_u64(&row[w0..w0 + w1]);
            let f2 = read_be_u64(&row[w0 + w1..]);
            let num = start + i;
            let entry = match f0 {
                0 => XrefEntry::Free,
                1 => XrefEntry::InUse(usize::try_from(f1)?),
                2 => XrefEntry::Compressed {
                    obj_stm: u32::try_from(f1)?,
                    index: usize::try_from(f2)?,
                },
                _ => XrefEntry::Free,
            };
            entries.push((num, entry));
            ensure!(
                entries.len() <= MAX_PDF_XREF_ENTRIES,
                "PDF xref limit exceeded"
            );
        }
    }
    Ok(entries)
}

fn read_be_u64(bytes: &[u8]) -> u64 {
    let mut v = 0u64;
    for &b in bytes {
        v = (v << 8) | u64::from(b);
    }
    v
}

fn parse_indirect_obj_header_only(data: &[u8], offset: usize) -> Result<(u32, u16, PdfObj)> {
    let mut lex = Lexer::new(&data[offset..]);
    let obj_num = u32::try_from(
        lex.next_token()?
            .and_then(|t| t.as_int())
            .context("Expected object number")?,
    )?;
    let gen_num = u16::try_from(
        lex.next_token()?
            .and_then(|t| t.as_int())
            .context("Expected generation number")?,
    )?;
    ensure!(lex.next_word()?.as_deref() == Some("obj"), "Expected obj");
    let val = lex.parse_value()?;
    Ok((obj_num, gen_num, val))
}

fn parse_indirect_obj(
    data: &[u8],
    offset: usize,
    length_hint: Option<usize>,
) -> Result<(u32, u16, PdfObj)> {
    let mut lex = Lexer::new(&data[offset..]);
    let obj_num = u32::try_from(
        lex.next_token()?
            .and_then(|t| t.as_int())
            .context("Expected object number")?,
    )?;
    let gen_num = u16::try_from(
        lex.next_token()?
            .and_then(|t| t.as_int())
            .context("Expected generation number")?,
    )?;
    ensure!(lex.next_word()?.as_deref() == Some("obj"), "Expected obj");

    let val = lex.parse_value()?;
    lex.skip_ws_and_comments();
    if matches!(val, PdfObj::Dict(_)) && lex.starts_with(b"stream") {
        let PdfObj::Dict(dict) = val else {
            unreachable!()
        };
        lex.pos += 6;
        if lex.pos < lex.data.len() && lex.data[lex.pos] == b'\r' {
            lex.pos += 1;
        }
        if lex.pos < lex.data.len() && lex.data[lex.pos] == b'\n' {
            lex.pos += 1;
        }
        let stream_start = lex.pos;
        let len = length_hint.or_else(|| {
            dict.get("Length")
                .and_then(PdfObj::as_int)
                .and_then(|n| usize::try_from(n).ok())
        });
        let stream_end = if let Some(l) = len {
            ensure!(
                stream_start
                    .checked_add(l)
                    .is_some_and(|e| e <= lex.data.len()),
                "PDF stream length out of bounds"
            );
            stream_start + l
        } else {
            let rel = lex.data[stream_start..]
                .windows(9)
                .position(|w| w == b"endstream")
                .context("Unterminated PDF stream")?;
            let mut end = stream_start + rel;
            if end > stream_start && lex.data[end - 1] == b'\n' {
                end -= 1;
                if end > stream_start && lex.data[end - 1] == b'\r' {
                    end -= 1;
                }
            }
            end
        };
        return Ok((
            obj_num,
            gen_num,
            PdfObj::Stream {
                dict,
                data: lex.data[stream_start..stream_end].to_vec(),
            },
        ));
    }

    Ok((obj_num, gen_num, val))
}

fn decode_stream_bytes(dict: &HashMap<String, PdfObj>, raw: &[u8]) -> Result<Vec<u8>> {
    let mut filters: Vec<&str> = Vec::new();
    if let Some(f) = dict.get("Filter") {
        match f {
            PdfObj::Name(n) => filters.push(n.as_str()),
            PdfObj::Array(arr) => {
                for item in arr {
                    if let Some(n) = item.as_name() {
                        filters.push(n);
                    }
                }
            }
            _ => {}
        }
    }

    let mut current = raw.to_vec();
    for (idx, filter) in filters.iter().enumerate() {
        current = match *filter {
            "FlateDecode" | "Fl" => {
                let decoded = inflate_bounded(&current)?;
                let parms = match dict.get("DecodeParms") {
                    Some(PdfObj::Dict(d)) => Some(d),
                    Some(PdfObj::Array(a)) => a.get(idx).and_then(PdfObj::as_dict),
                    _ => None,
                };
                if let Some(p) = parms {
                    apply_predictor(&decoded, p)?
                } else {
                    decoded
                }
            }
            "ASCIIHexDecode" | "AHx" => decode_ascii_hex(&current),
            "ASCII85Decode" | "A85" => decode_ascii85(&current)?,
            other => bail!("Unsupported PDF stream filter: {other}"),
        };
    }
    Ok(current)
}

fn inflate_bounded(raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut z = ZlibDecoder::new(raw).take((MAX_STREAM_DECOMPRESSED_BYTES as u64) + 1);
    if z.read_to_end(&mut out).is_err() {
        out.clear();
        let mut d = DeflateDecoder::new(raw).take((MAX_STREAM_DECOMPRESSED_BYTES as u64) + 1);
        d.read_to_end(&mut out)
            .context("Failed to decompress FlateDecode PDF stream")?;
    }
    ensure!(
        out.len() <= MAX_STREAM_DECOMPRESSED_BYTES,
        "Decompressed PDF stream exceeds safety limit"
    );
    Ok(out)
}

fn apply_predictor(data: &[u8], parms: &HashMap<String, PdfObj>) -> Result<Vec<u8>> {
    let predictor = parms.get("Predictor").and_then(PdfObj::as_int).unwrap_or(1);
    if predictor <= 1 {
        return Ok(data.to_vec());
    }
    let columns = usize::try_from(parms.get("Columns").and_then(PdfObj::as_int).unwrap_or(1))?;
    let colors = usize::try_from(parms.get("Colors").and_then(PdfObj::as_int).unwrap_or(1))?;
    let bpc = usize::try_from(
        parms
            .get("BitsPerComponent")
            .and_then(PdfObj::as_int)
            .unwrap_or(8),
    )?;
    ensure!(
        bpc == 8 && columns > 0 && colors > 0,
        "Unsupported PDF predictor parameters"
    );
    let bpp = colors;
    let row_bytes = columns * bpp;

    if predictor >= 10 {
        let stride = row_bytes + 1;
        ensure!(
            stride > 1 && data.len().is_multiple_of(stride),
            "Invalid PNG predictor stream"
        );
        let rows = data.len() / stride;
        let mut out = Vec::with_capacity(rows * row_bytes);
        let mut prev_row = vec![0u8; row_bytes];
        for r in 0..rows {
            let src = &data[r * stride..(r + 1) * stride];
            let filter_type = src[0];
            let payload = &src[1..];
            let mut cur_row = vec![0u8; row_bytes];
            for i in 0..row_bytes {
                let left = if i >= bpp { cur_row[i - bpp] } else { 0 };
                let up = prev_row[i];
                let up_left = if i >= bpp { prev_row[i - bpp] } else { 0 };
                cur_row[i] = match filter_type {
                    0 => payload[i],
                    1 => payload[i].wrapping_add(left),
                    2 => payload[i].wrapping_add(up),
                    3 => payload[i].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                    4 => payload[i].wrapping_add(paeth_predictor(left, up, up_left)),
                    other => bail!("Unsupported PNG predictor filter {other}"),
                };
            }
            out.extend_from_slice(&cur_row);
            prev_row = cur_row;
        }
        return Ok(out);
    }

    if predictor == 2 {
        ensure!(
            data.len().is_multiple_of(row_bytes),
            "Invalid TIFF predictor stream"
        );
        let mut out = data.to_vec();
        for row in out.chunks_exact_mut(row_bytes) {
            for i in bpp..row_bytes {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        return Ok(out);
    }

    bail!("Unsupported PDF predictor {predictor}")
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = i32::from(a);
    let b = i32::from(b);
    let c = i32::from(c);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

fn decode_ascii_hex(raw: &[u8]) -> Vec<u8> {
    let mut nibbles = Vec::new();
    for &b in raw {
        if b == b'>' {
            break;
        }
        if let Some(d) = (b as char).to_digit(16) {
            nibbles.push(d as u8);
        }
    }
    if nibbles.len() % 2 == 1 {
        nibbles.push(0);
    }
    nibbles
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| (c[0] << 4) | c[1])
        .collect()
}

fn decode_ascii85(raw: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut group = [0u32; 5];
    let mut count = 0usize;
    let mut i = 0;
    if raw.starts_with(b"<~") {
        i = 2;
    }
    while i < raw.len() {
        let b = raw[i];
        i += 1;
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'~' {
            break;
        }
        if b == b'z' {
            ensure!(count == 0, "Invalid 'z' inside ASCII85 group");
            out.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        ensure!((b'!'..=b'u').contains(&b), "Invalid ASCII85 byte");
        group[count] = u32::from(b - b'!');
        count += 1;
        if count == 5 {
            let val = group.iter().fold(0u64, |acc, &d| acc * 85 + u64::from(d));
            let v = u32::try_from(val).context("ASCII85 overflow")?;
            out.extend_from_slice(&v.to_be_bytes());
            count = 0;
        }
    }
    if count > 0 {
        ensure!(count >= 2, "Truncated ASCII85 group");
        for item in group.iter_mut().skip(count) {
            *item = 84;
        }
        let val = group.iter().fold(0u64, |acc, &d| acc * 85 + u64::from(d));
        let v = u32::try_from(val).context("ASCII85 overflow")?;
        let bytes = v.to_be_bytes();
        out.extend_from_slice(&bytes[..count - 1]);
    }
    Ok(out)
}

fn skip_ws_and_comments(data: &[u8], mut pos: usize) -> usize {
    while pos < data.len() {
        let b = data[pos];
        if b.is_ascii_whitespace() {
            pos += 1;
        } else if b == b'%' {
            while pos < data.len() && data[pos] != b'\n' && data[pos] != b'\r' {
                pos += 1;
            }
        } else {
            break;
        }
    }
    pos
}

struct Lexer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn skip_ws_and_comments(&mut self) {
        self.pos = skip_ws_and_comments(self.data, self.pos);
    }

    fn starts_with(&self, prefix: &[u8]) -> bool {
        self.data[self.pos..].starts_with(prefix)
    }

    fn next_word(&mut self) -> Result<Option<String>> {
        self.skip_ws_and_comments();
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        let start = self.pos;
        while self.pos < self.data.len() && !is_pdf_delim_or_ws(self.data[self.pos]) {
            self.pos += 1;
        }
        if self.pos == start {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&self.data[start..self.pos]).into_owned(),
        ))
    }

    fn next_token(&mut self) -> Result<Option<PdfObj>> {
        self.skip_ws_and_comments();
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        Ok(Some(self.parse_value()?))
    }

    fn parse_value(&mut self) -> Result<PdfObj> {
        self.parse_value_depth(0)
    }

    fn parse_value_depth(&mut self, depth: usize) -> Result<PdfObj> {
        ensure!(depth <= 64, "PDF object nesting limit");
        self.skip_ws_and_comments();
        ensure!(self.pos < self.data.len(), "Unexpected EOF in PDF object");

        match self.data[self.pos] {
            b'/' => self.parse_name(),
            b'(' => self.parse_literal_string(),
            b'<' => {
                if self.starts_with(b"<<") {
                    self.parse_dict(depth + 1)
                } else {
                    self.parse_hex_string()
                }
            }
            b'[' => self.parse_array(depth + 1),
            _ => {
                let word = self
                    .next_word()?
                    .context("Unexpected delimiter in PDF object")?;
                match word.as_str() {
                    "true" => Ok(PdfObj::Bool(true)),
                    "false" => Ok(PdfObj::Bool(false)),
                    "null" => Ok(PdfObj::Null),
                    _ => {
                        if let Ok(i) = word.parse::<i64>() {
                            // Check for indirect reference: `N G R`
                            let saved = self.pos;
                            if let Ok(Some(gen_word)) = self.next_word()
                                && let Ok(gen_num) = gen_word.parse::<u16>()
                                && let Ok(Some(r_word)) = self.next_word()
                                && r_word == "R"
                                && let Ok(obj_num) = u32::try_from(i)
                            {
                                return Ok(PdfObj::Ref(obj_num, gen_num));
                            }
                            self.pos = saved;
                            Ok(PdfObj::Int(i))
                        } else if let Ok(f) = word.parse::<f64>() {
                            Ok(PdfObj::Real(f))
                        } else {
                            Ok(PdfObj::Name(word))
                        }
                    }
                }
            }
        }
    }

    fn parse_name(&mut self) -> Result<PdfObj> {
        self.pos += 1; // skip '/'
        let mut bytes = Vec::new();
        while self.pos < self.data.len() && !is_pdf_delim_or_ws(self.data[self.pos]) {
            if self.data[self.pos] == b'#'
                && self.pos + 2 < self.data.len()
                && let Ok(hex) = std::str::from_utf8(&self.data[self.pos + 1..self.pos + 3])
                && let Ok(val) = u8::from_str_radix(hex, 16)
            {
                bytes.push(val);
                self.pos += 3;
            } else {
                bytes.push(self.data[self.pos]);
                self.pos += 1;
            }
        }
        Ok(PdfObj::Name(String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn parse_literal_string(&mut self) -> Result<PdfObj> {
        self.pos += 1; // skip '('
        let mut out = Vec::new();
        let mut paren_depth = 1usize;
        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            match b {
                b'(' => {
                    paren_depth += 1;
                    out.push(b'(');
                }
                b')' => {
                    paren_depth -= 1;
                    if paren_depth == 0 {
                        return Ok(PdfObj::Str(out));
                    }
                    out.push(b')');
                }
                b'\\' => {
                    if self.pos >= self.data.len() {
                        break;
                    }
                    let esc = self.data[self.pos];
                    self.pos += 1;
                    match esc {
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'b' => out.push(0x08),
                        b'f' => out.push(0x0C),
                        b'(' => out.push(b'('),
                        b')' => out.push(b')'),
                        b'\\' => out.push(b'\\'),
                        b'\r' => {
                            if self.pos < self.data.len() && self.data[self.pos] == b'\n' {
                                self.pos += 1;
                            }
                        }
                        b'\n' => {}
                        b'0'..=b'7' => {
                            let mut val = esc - b'0';
                            for _ in 0..2 {
                                if self.pos < self.data.len()
                                    && (b'0'..=b'7').contains(&self.data[self.pos])
                                {
                                    val = val
                                        .wrapping_mul(8)
                                        .wrapping_add(self.data[self.pos] - b'0');
                                    self.pos += 1;
                                } else {
                                    break;
                                }
                            }
                            out.push(val);
                        }
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        bail!("Unterminated PDF literal string")
    }

    fn parse_hex_string(&mut self) -> Result<PdfObj> {
        self.pos += 1; // skip '<'
        let mut nibbles = Vec::new();
        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            if b == b'>' {
                if nibbles.len() % 2 == 1 {
                    nibbles.push(0);
                }
                let bytes = nibbles
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| (c[0] << 4) | c[1])
                    .collect();
                return Ok(PdfObj::Str(bytes));
            }
            if b.is_ascii_whitespace() {
                continue;
            }
            let d = (b as char)
                .to_digit(16)
                .context("Invalid digit in PDF hex string")?;
            nibbles.push(d as u8);
        }
        bail!("Unterminated PDF hex string")
    }

    fn parse_array(&mut self, depth: usize) -> Result<PdfObj> {
        self.pos += 1; // skip '['
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments();
            ensure!(self.pos < self.data.len(), "Unterminated PDF array");
            if self.data[self.pos] == b']' {
                self.pos += 1;
                return Ok(PdfObj::Array(items));
            }
            items.push(self.parse_value_depth(depth)?);
        }
    }

    fn parse_dict(&mut self, depth: usize) -> Result<PdfObj> {
        self.pos += 2; // skip '<<'
        let mut map = HashMap::new();
        loop {
            self.skip_ws_and_comments();
            ensure!(self.pos < self.data.len(), "Unterminated PDF dictionary");
            if self.starts_with(b">>") {
                self.pos += 2;
                return Ok(PdfObj::Dict(map));
            }
            let PdfObj::Name(key) = self.parse_value_depth(depth)? else {
                bail!("PDF dictionary key must be a name");
            };
            let val = self.parse_value_depth(depth)?;
            map.insert(key, val);
        }
    }
}

fn tokenize_content_stream(bytes: &[u8]) -> Result<Vec<StreamToken>> {
    let mut lex = Lexer::new(bytes);
    let mut out = Vec::new();
    loop {
        lex.skip_ws_and_comments();
        if lex.pos >= lex.data.len() {
            break;
        }
        match lex.data[lex.pos] {
            b'/' => out.push(StreamToken::Val(lex.parse_name()?)),
            b'(' => out.push(StreamToken::Val(lex.parse_literal_string()?)),
            b'<' => {
                if lex.starts_with(b"<<") {
                    out.push(StreamToken::Val(lex.parse_dict(0)?));
                } else {
                    out.push(StreamToken::Val(lex.parse_hex_string()?));
                }
            }
            b'[' => out.push(StreamToken::Val(lex.parse_array(0)?)),
            b'\'' | b'"' => {
                let op = (lex.data[lex.pos] as char).to_string();
                lex.pos += 1;
                out.push(StreamToken::Op(op));
            }
            _ => {
                let Some(word) = lex.next_word()? else {
                    lex.pos += 1;
                    continue;
                };
                match word.as_str() {
                    "true" => out.push(StreamToken::Val(PdfObj::Bool(true))),
                    "false" => out.push(StreamToken::Val(PdfObj::Bool(false))),
                    "null" => out.push(StreamToken::Val(PdfObj::Null)),
                    _ => {
                        if let Ok(i) = word.parse::<i64>() {
                            out.push(StreamToken::Val(PdfObj::Int(i)));
                        } else if let Ok(f) = word.parse::<f64>() {
                            out.push(StreamToken::Val(PdfObj::Real(f)));
                        } else {
                            out.push(StreamToken::Op(word));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

fn is_pdf_delim_or_ws(b: u8) -> bool {
    b.is_ascii_whitespace()
        || matches!(
            b,
            b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_fonts_share_indirect_cmaps_but_keep_distinct_inline_maps() {
        fn font(cmap: &[u8]) -> PdfObj {
            let stream = PdfObj::Stream {
                dict: HashMap::new(),
                data: cmap.to_vec(),
            };
            PdfObj::Dict(HashMap::from([("ToUnicode".into(), stream)]))
        }
        let mut doc = PdfDoc {
            data: &[],
            xref: HashMap::new(),
            root_ref: (1, 0),
            obj_cache: HashMap::from([
                (2, font(b"1 beginbfchar <41> <03B1> endbfchar")),
                (3, font(b"1 beginbfchar <41> <03B2> endbfchar")),
            ]),
            objstm_cache: HashMap::new(),
            font_cache: HashMap::new(),
            unicode_maps: HashMap::new(),
        };
        let mut resolve = |num| {
            let fonts = PdfObj::Dict(HashMap::from([("F1".into(), PdfObj::Ref(num, 0))]));
            doc.resolve_fonts(&HashMap::from([("Font".into(), fonts)]))
                .unwrap()
                .remove("F1")
                .unwrap()
        };
        let first = resolve(2);
        let other = resolve(3);
        let repeated = resolve(2);
        assert!(Arc::ptr_eq(
            first.to_unicode.as_ref().unwrap(),
            repeated.to_unicode.as_ref().unwrap(),
        ));
        assert_eq!(other.decode_bytes(b"A"), "β");
        assert_eq!(repeated.decode_bytes(b"A"), "α");
        assert!(doc.unicode_maps.is_empty());
        doc.obj_cache.insert(
            4,
            PdfObj::Stream {
                dict: HashMap::new(),
                data: b"1 beginbfchar <41> <03B3> endbfchar".to_vec(),
            },
        );
        let shared = PdfObj::Dict(HashMap::from([("ToUnicode".into(), PdfObj::Ref(4, 0))]));
        let a = doc.parse_font(&shared).unwrap();
        let b = doc.parse_font(&shared).unwrap();
        assert_eq!(b.decode_bytes(b"A"), "γ");
        assert!(Arc::ptr_eq(
            a.to_unicode.as_ref().unwrap(),
            b.to_unicode.as_ref().unwrap()
        ));
    }
}
