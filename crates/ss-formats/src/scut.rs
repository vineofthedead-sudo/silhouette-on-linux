//! Sure Cuts A Lot and Craft Edge eCAL files: `.scut`, `.scut2` … `.scut6` and `.ecal`.
//!
//! These are XML documents wrapped in a few quirks seen in real files:
//!
//! * They open with `<xml version="1.0">` (an ordinary element, closed by `</xml>` or not at
//!   all) instead of an XML declaration, so a strict parser refuses them. The reader here is a small
//!   tolerant tokenizer that takes any tag as an element and repairs unbalanced close tags.
//! * The `<preview data="…"/>` attribute is a large base64 thumbnail. Attribute values are borrowed
//!   slices of the input, so it is never copied or decoded.
//! * Newer files can be gzip or ZIP wrapped; both are unwrapped.
//! * The model is stored twice: `<scal2_data>` carries the full document and the legacy
//!   `<scal_data>` is a copy. `scal2_data` wins; `scal_data` is read only when it is the only one.
//!
//! Model, as read from real SCAL 2 files:
//!
//! * `<pages>/<page>/<layers>` holds `<layer>` and `<layer_folder>` elements, nested to any depth. Each
//!   becomes one layer (name, `visible`, `locked`, `color`). Every page is imported; later pages are placed
//!   to the right of the mat so nothing is lost.
//! * A layer's `<objects>` hold `<shape>`, `<shape_svg>`, `<glyph>`, `<group>` and `<group_text>`. A group lists
//!   its members inline or as `<obj id=…/>` references to shapes stored in nested layers.
//! * `<transform a b c d e f g h i/>` is a row-vector matrix: `x' = a·x + d·y + g`, `y' = b·x + e·y + h`.
//! * `<outlines><path><pt x y t/></path></outlines>`: `t="co"` points are curve controls and every other
//!   point is on the curve. Two controls between on-curve points make a cubic, one makes a quadratic
//!   (raised to a cubic), none a line. All `<path>` elements of one shape form a single even-odd path.
//! * Colors (`fill_color`, `stroke_color`, layer `color`) are 24-bit Windows `COLORREF` integers, `0xBBGGRR`.
//!   In real files `fill_color="6864890"` is the `#FABF68` of the matching SVG export, and the default
//!   first layer color `221` is red.
//! * Lengths: a document with `mat_wu` has `mat_wu` ÷ mat width in inches units per inch (1000 for
//!   eCAL mils) and a shape's `base_unit`, when given, overrides that (`mm = v · 25.4 / base_unit`).
//!   A SCAL 2 document without `mat_wu` is 96 units per inch throughout; there `base_unit="72"` is
//!   ignored, because real files (`cow.scut`, `1 Dad Beer.scut2`) only fit their mat at 96.
//!
//! SCAL 2.3+, SCAL 3 and Craft Edge eCAL files offset `<pt x y>` coordinates using the integer
//! attributes `<outlines emx>` and `<path i s>` (with 1-based path and point indices). Those
//! offsets are removed before applying shape/group transforms and unit scaling. If a file's decoded
//! points still contradict its own declared path bounds, [`import`] reports [`ScutError::Scrambled`]
//! instead of returning distorted geometry.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::Read as _;

use ss_doc::{CutAction, Document, Layer, LayerId, Object, ObjectKind, Rgba, Style};
use ss_geom::{Affine, BezPath, Point};

/// File extensions of this format family, lowercase, without the dot.
pub const EXTENSIONS: &[&str] = &["scut", "scut2", "scut3", "scut4", "scut5", "scut6", "ecal"];

const MM_PER_IN: f64 = 25.4;
/// Units per inch of a document that gives no `mat_wu` (SCAL 2). Measured on real files: the
/// 12 in mat of `cow.scut` is 1152 units across, and its shapes (including `shape_svg` ones that
/// say `base_unit="72"`) fill it only at 96 units per inch.
const DEFAULT_UNITS_PER_INCH: f64 = 96.0;
/// Gap between imported pages, mm.
const PAGE_GAP_MM: f64 = 10.0;
const MAX_DEPTH: usize = 256;
const MAX_UNPACKED: u64 = 1 << 30;

#[derive(Debug, thiserror::Error)]
pub enum ScutError {
    #[error("not a Sure Cuts A Lot / eCAL file")]
    NotScut,
    #[error("the file holds no design data")]
    NoData,
    #[error("malformed file: {0}")]
    Malformed(String),
    #[error("cannot unpack the file: {0}")]
    Container(String),
    #[error(
        "the shape points in this file do not match its own declared bounds, so the geometry is scrambled or protected and cannot be imported"
    )]
    Scrambled,
}

#[derive(Debug, Clone, Copy)]
pub struct ImportOptions {
    /// Refuse files whose points contradict their declared path bounds (see the module docs).
    pub reject_scrambled: bool,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self { reject_scrambled: true }
    }
}

/// True when `head` (lowercase text from the start of a file) is a SCAL / eCAL document.
pub fn detect(head: &str) -> bool {
    head.contains("<sure_cuts_alot")
}

/// True for the extensions in [`EXTENSIONS`] (any case).
pub fn is_scut_extension(ext: &str) -> bool {
    EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext))
}

/// True when `data` is a ZIP archive.
pub fn is_zip(data: &[u8]) -> bool {
    data.starts_with(b"PK\x03\x04")
}

pub fn import(data: &[u8]) -> Result<Document, ScutError> {
    import_with(data, &ImportOptions::default())
}

pub fn import_with(data: &[u8], opts: &ImportOptions) -> Result<Document, ScutError> {
    let unpacked = unpack(data)?;
    let text = String::from_utf8_lossy(&unpacked);
    let root = parse_tree(&text)?;
    let scut = root.find("sure_cuts_alot").ok_or(ScutError::NotScut)?;
    let section = scut.child("scal2_data").or_else(|| scut.child("scal_data")).unwrap_or(scut);
    let (page_w, page_h, doc_k, honor_base_unit) = page_setup(section);
    let mut ctx = Ctx { doc_k, honor_base_unit, ..Ctx::default() };

    let mut doc = Document { page: crate::studio::page_for_size(page_w, page_h), ..Document::default() };
    let pages: Vec<&Node> = section.child("pages").map_or_else(Vec::new, |p| p.named("page").collect());
    let direct = section.child("layers");
    if pages.is_empty() && direct.is_none() {
        return Err(ScutError::NoData);
    }
    let multi = pages.len() > 1;
    let mut layers = Vec::new();
    let mut objects = Vec::new();
    for (n, page) in pages.iter().enumerate() {
        let name = multi.then(|| page.attr("name").map_or_else(|| format!("Page {}", n + 1), |s| unescape(s).into_owned()));
        let offset = n as f64 * (doc.page.width_mm + PAGE_GAP_MM);
        if let Some(l) = page.child("layers") {
            build_page(l, &mut ctx, name.as_deref(), offset, &mut layers, &mut objects);
        }
    }
    if pages.is_empty() && let Some(l) = direct {
        build_page(l, &mut ctx, None, 0.0, &mut layers, &mut objects);
    }
    if opts.reject_scrambled && ctx.bounds_checked > 0 && ctx.bounds_bad * 2 > ctx.bounds_checked {
        return Err(ScutError::Scrambled);
    }
    if !layers.is_empty() {
        doc.layers = layers;
    }
    doc.objects = objects;
    Ok(doc)
}

// ---------------------------------------------------------------------------------------------
// Containers

fn unpack(data: &[u8]) -> Result<Cow<'_, [u8]>, ScutError> {
    if data.starts_with(b"\x1f\x8b") {
        let mut out = Vec::new();
        let n = flate2::read::MultiGzDecoder::new(data)
            .take(MAX_UNPACKED)
            .read_to_end(&mut out)
            .map_err(|e| ScutError::Container(e.to_string()))?;
        if n as u64 >= MAX_UNPACKED {
            return Err(ScutError::Container("unpacked data is too large".into()));
        }
        return unpack(&out).map(|c| Cow::Owned(c.into_owned()));
    }
    if is_zip(data) {
        return unzip(data).map(Cow::Owned);
    }
    Ok(Cow::Borrowed(data))
}

fn le16(d: &[u8], at: usize) -> Option<usize> {
    Some(usize::from(u16::from_le_bytes(d.get(at..at + 2)?.try_into().ok()?)))
}

fn le32(d: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?)).ok()
}

/// Reads one entry of a ZIP archive through its central directory: the first one named like a
/// design file, else the first file.
fn unzip(d: &[u8]) -> Result<Vec<u8>, ScutError> {
    let bad = || ScutError::Container("damaged ZIP archive".into());
    let eocd = (0..=d.len().saturating_sub(22)).rev().take(70_000).find(|&i| d[i..].starts_with(b"PK\x05\x06")).ok_or_else(bad)?;
    let count = le16(d, eocd + 10).ok_or_else(bad)?;
    let mut at = le32(d, eocd + 16).ok_or_else(bad)?;
    let mut chosen = None;
    for _ in 0..count {
        if !d.get(at..).is_some_and(|r| r.starts_with(b"PK\x01\x02")) {
            return Err(bad());
        }
        let (method, csize, usize_, nlen, xlen, clen, local) = (
            le16(d, at + 10).ok_or_else(bad)?,
            le32(d, at + 20).ok_or_else(bad)?,
            le32(d, at + 24).ok_or_else(bad)?,
            le16(d, at + 28).ok_or_else(bad)?,
            le16(d, at + 30).ok_or_else(bad)?,
            le16(d, at + 32).ok_or_else(bad)?,
            le32(d, at + 42).ok_or_else(bad)?,
        );
        let name = String::from_utf8_lossy(d.get(at + 46..at + 46 + nlen).ok_or_else(bad)?).to_ascii_lowercase();
        at += 46 + nlen + xlen + clen;
        if name.ends_with('/') {
            continue;
        }
        let preferred = name.rsplit('.').next().is_some_and(|e| e == "xml" || is_scut_extension(e));
        if chosen.is_none() || preferred {
            chosen = Some((method, csize, usize_, local));
            if preferred {
                break;
            }
        }
    }
    let (method, csize, usize_, local) = chosen.ok_or(ScutError::NoData)?;
    if usize_ as u64 > MAX_UNPACKED {
        return Err(ScutError::Container("unpacked data is too large".into()));
    }
    if !d.get(local..).is_some_and(|r| r.starts_with(b"PK\x03\x04")) {
        return Err(bad());
    }
    let start = local + 30 + le16(d, local + 26).ok_or_else(bad)? + le16(d, local + 28).ok_or_else(bad)?;
    let body = d.get(start..start + csize).ok_or_else(bad)?;
    match method {
        0 => Ok(body.to_vec()),
        8 => {
            let mut out = Vec::with_capacity(usize_);
            flate2::read::DeflateDecoder::new(body)
                .take(MAX_UNPACKED)
                .read_to_end(&mut out)
                .map_err(|e| ScutError::Container(e.to_string()))?;
            Ok(out)
        }
        m => Err(ScutError::Container(format!("unsupported ZIP compression method {m}"))),
    }
}

// ---------------------------------------------------------------------------------------------
// Tolerant XML tree

struct Node<'a> {
    name: &'a str,
    attrs: Vec<(&'a str, &'a str)>,
    children: Vec<Node<'a>>,
}

impl<'a> Node<'a> {
    fn new(name: &'a str) -> Self {
        Self { name, attrs: Vec::new(), children: Vec::new() }
    }

    fn attr(&self, key: &str) -> Option<&'a str> {
        self.attrs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    fn num(&self, key: &str) -> Option<f64> {
        self.attr(key)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
    }

    fn int(&self, key: &str) -> Option<u64> {
        self.attr(key)?.trim().parse::<u64>().ok()
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        match self.attr(key).map(|v| v.trim().to_ascii_lowercase()) {
            Some(v) if v == "true" || v == "1" || v == "yes" => true,
            Some(v) if v == "false" || v == "0" || v == "no" => false,
            _ => default,
        }
    }

    fn child(&self, name: &str) -> Option<&Node<'a>> {
        self.children.iter().find(|c| c.name == name)
    }

    fn named<'s>(&'s self, name: &'s str) -> impl Iterator<Item = &'s Node<'a>> {
        self.children.iter().filter(move |c| c.name == name)
    }

    fn find(&self, name: &str) -> Option<&Node<'a>> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(name))
    }
}

fn unescape(s: &str) -> Cow<'_, str> {
    if !s.contains('&') {
        return Cow::Borrowed(s);
    }
    Cow::Owned(s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&"))
}

fn close_top<'a>(stack: &mut Vec<Node<'a>>) {
    if stack.len() > 1 && let Some(n) = stack.pop() && let Some(parent) = stack.last_mut() {
        parent.children.push(n);
    }
}

fn parse_tree(s: &str) -> Result<Node<'_>, ScutError> {
    let mut stack = vec![Node::new("#root")];
    let mut i = 0;
    while let Some(off) = s[i..].find('<') {
        i += off;
        let rest = &s[i..];
        let skip_to = |end: &str| rest.find(end).map_or(rest.len(), |e| e + end.len());
        if rest.starts_with("<!--") {
            i += skip_to("-->");
        } else if rest.starts_with("<![CDATA[") {
            i += skip_to("]]>");
        } else if rest.starts_with("<?") {
            i += skip_to("?>");
        } else if rest.starts_with("<!") {
            i += skip_to(">");
        } else if let Some(tail) = rest.strip_prefix("</") {
            let end = tail.find('>').unwrap_or(tail.len());
            let name = tail[..end].trim();
            i += (2 + end + 1).min(rest.len());
            // A stray close tag closes nothing; a late one closes the elements left open inside it.
            if let Some(pos) = stack.iter().rposition(|n| n.name == name).filter(|&p| p > 0) {
                while stack.len() > pos {
                    close_top(&mut stack);
                }
            }
        } else {
            let bytes = rest.as_bytes();
            let name_end = rest[1..].find(|c: char| c.is_whitespace() || c == '/' || c == '>').map_or(rest.len(), |e| e + 1);
            let mut node = Node::new(&rest[1..name_end]);
            let mut p = name_end;
            let mut self_closing = false;
            loop {
                while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                    p += 1;
                }
                match bytes.get(p) {
                    None => break,
                    Some(b'>') => {
                        p += 1;
                        break;
                    }
                    Some(b'/') => {
                        self_closing = true;
                        p += 1;
                        continue;
                    }
                    _ => {}
                }
                let key_start = p;
                while p < bytes.len() && !bytes[p].is_ascii_whitespace() && !matches!(bytes[p], b'=' | b'>' | b'/') {
                    p += 1;
                }
                let key = &rest[key_start..p];
                while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                    p += 1;
                }
                let mut value = "";
                if bytes.get(p) == Some(&b'=') {
                    p += 1;
                    while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    match bytes.get(p) {
                        Some(&q) if q == b'"' || q == b'\'' => {
                            let from = p + 1;
                            let len = rest[from..].find(q as char).unwrap_or(rest.len() - from);
                            value = &rest[from..from + len];
                            p = (from + len + 1).min(rest.len());
                        }
                        _ => {
                            let from = p;
                            while p < bytes.len() && !bytes[p].is_ascii_whitespace() && bytes[p] != b'>' {
                                p += 1;
                            }
                            value = &rest[from..p];
                        }
                    }
                }
                if key.is_empty() {
                    p += 1;
                } else {
                    node.attrs.push((key, value));
                }
            }
            i += p.min(rest.len());
            if self_closing {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(node);
                }
            } else {
                if stack.len() > MAX_DEPTH {
                    return Err(ScutError::Malformed("elements are nested too deeply".into()));
                }
                stack.push(node);
            }
        }
    }
    while stack.len() > 1 {
        close_top(&mut stack);
    }
    stack.pop().ok_or_else(|| ScutError::Malformed("empty document".into()))
}

// ---------------------------------------------------------------------------------------------
// Document

#[derive(Default)]
struct Ctx {
    /// Whether a shape's `base_unit` overrides the document scale (only with an explicit `mat_wu`).
    honor_base_unit: bool,
    /// Millimeters per native unit for shapes without `base_unit`.
    doc_k: f64,
    bounds_checked: usize,
    bounds_bad: usize,
}

/// Page width and height in mm, mm per native unit, and whether `mat_wu` fixed the scale.
fn page_setup(section: &Node) -> (f64, f64, f64, bool) {
    let mm_per_unit = match section.attr("mat_units").map(|u| u.trim().to_ascii_lowercase()).as_deref() {
        Some("mm") => 1.0,
        Some("cm") => 10.0,
        _ => MM_PER_IN,
    };
    let from_size = section.attr("mat_size").and_then(|s| {
        let (w, h) = s.split_once(['x', 'X', '\u{00D7}'])?;
        Some((w.trim().parse::<f64>().ok()?, h.trim().parse::<f64>().ok()?))
    });
    let mat_w = section.num("mat_w").or(from_size.map(|s| s.0));
    let mat_h = section.num("mat_h").or(from_size.map(|s| s.1));
    let mat_w_mm = mat_w.map(|w| w * mm_per_unit);
    let mat_h_mm = mat_h.map(|h| h * mm_per_unit);
    let valid = |v: f64| v.is_finite() && v > 0.0;

    let (upi, explicit) = match (section.num("mat_wu"), mat_w_mm) {
        (Some(wu), Some(w)) if valid(wu) && valid(w) => (wu / (w / MM_PER_IN), true),
        _ => (DEFAULT_UNITS_PER_INCH, false),
    };
    let k = MM_PER_IN / upi;
    let page = |wu: &str, hu: &str| Some((section.num(wu).filter(|v| valid(*v))? * k, section.num(hu).filter(|v| valid(*v))? * k));
    let (w, h) = if section.num("mat_wu").is_some() {
        page("material_wu", "material_hu").or_else(|| page("mat_wu", "mat_hu"))
    } else {
        None
    }
    .or(mat_w_mm.zip(mat_h_mm))
    .filter(|&(w, h)| valid(w) && valid(h))
    .unwrap_or((12.0 * MM_PER_IN, 12.0 * MM_PER_IN));
    (w, h, k, explicit)
}

/// `COLORREF` (`0xBBGGRR`) to color.
fn colorref(v: Option<&str>) -> Option<Rgba> {
    let n = v?.trim().parse::<i64>().ok()?;
    Some(Rgba::rgb((n & 0xFF) as u8, ((n >> 8) & 0xFF) as u8, ((n >> 16) & 0xFF) as u8))
}

struct Entry {
    id: Option<u64>,
    obj: Option<Object>,
    /// Members of a group stored elsewhere, by id.
    refs: Vec<u64>,
}

fn node_id(n: &Node) -> Option<u64> {
    n.attr("id")?.trim().parse().ok()
}

fn build_page(
    layers_node: &Node,
    ctx: &mut Ctx,
    page_name: Option<&str>,
    x_offset: f64,
    layers: &mut Vec<Layer>,
    objects: &mut Vec<Object>,
) {
    let mut entries = Vec::new();
    walk_layers(layers_node, ctx, page_name, layers, &mut entries, 0);
    let ids: HashMap<u64, usize> = entries.iter().enumerate().filter_map(|(i, e)| Some((e.id?, i))).collect();
    for i in 0..entries.len() {
        resolve(i, &mut entries, &ids);
    }
    let shift = Affine::translate((x_offset, 0.0));
    objects.extend(entries.into_iter().filter_map(|e| e.obj).map(|mut o| {
        if x_offset != 0.0 {
            o.transform = shift * o.transform;
        }
        o
    }));
}

/// Moves the objects a group refers to into it. Each object has one home, so cycles end.
fn resolve(i: usize, entries: &mut [Entry], ids: &HashMap<u64, usize>) {
    for r in std::mem::take(&mut entries[i].refs) {
        let Some(&j) = ids.get(&r).filter(|&&j| j != i) else { continue };
        resolve(j, entries, ids);
        if !matches!(entries[i].obj.as_ref().map(|o| &o.kind), Some(ObjectKind::Group { .. })) {
            continue;
        }
        if let Some(child) = entries[j].obj.take()
            && let Some(Object { kind: ObjectKind::Group { children }, .. }) = entries[i].obj.as_mut()
        {
            children.push(child);
        }
    }
}

fn walk_layers(node: &Node, ctx: &mut Ctx, page: Option<&str>, layers: &mut Vec<Layer>, entries: &mut Vec<Entry>, depth: usize) {
    for child in &node.children {
        walk_layer(child, ctx, page, layers, entries, depth);
    }
}

/// One `<layer>` or `<layer_folder>`: a layer of its own, then its objects and nested layers in
/// file order.
fn walk_layer(node: &Node, ctx: &mut Ctx, page: Option<&str>, layers: &mut Vec<Layer>, entries: &mut Vec<Entry>, depth: usize) {
    if depth > MAX_DEPTH || !matches!(node.name, "layer" | "layer_folder") {
        return;
    }
    let name = node.attr("name").map(|n| unescape(n).into_owned()).unwrap_or_default();
    let name = match (page, name.is_empty()) {
        (Some(p), false) => format!("{p}: {name}"),
        (Some(p), true) => p.to_string(),
        (None, false) => name,
        (None, true) => format!("Layer {}", layers.len() + 1),
    };
    let mut layer = Layer::new(name);
    layer.visible = node.flag("visible", true);
    layer.locked = node.flag("locked", false);
    if let Some(c) = colorref(node.attr("color")) {
        layer.color = c;
    }
    let id = layer.id;
    layers.push(layer);
    for part in &node.children {
        match part.name {
            "objects" => entries.extend(part.children.iter().filter_map(|o| object_entry(o, ctx, id))),
            "layers" => walk_layers(part, ctx, page, layers, entries, depth + 1),
            "layer" | "layer_folder" => walk_layer(part, ctx, page, layers, entries, depth + 1),
            _ => {}
        }
    }
}

fn object_entry(node: &Node, ctx: &mut Ctx, layer: LayerId) -> Option<Entry> {
    match node.name {
        "shape" | "shape_svg" | "glyph" => Some(Entry { id: node_id(node), obj: Some(shape_object(node, ctx, layer)?), refs: Vec::new() }),
        "group" | "group_text" => {
            let mut children = Vec::new();
            let mut refs = Vec::new();
            collect_members(node, ctx, layer, &mut children, &mut refs);
            let mut g = Object::path(node.attr("name").map_or_else(|| "Group".to_string(), |n| unescape(n).into_owned()), layer, BezPath::new());
            g.kind = ObjectKind::Group { children };
            apply_common(&mut g, node, ctx.doc_k);
            Some(Entry { id: node_id(node), obj: Some(g), refs })
        }
        _ => None,
    }
}

fn collect_members(node: &Node, ctx: &mut Ctx, layer: LayerId, children: &mut Vec<Object>, refs: &mut Vec<u64>) {
    for c in &node.children {
        match c.name {
            "obj" => refs.extend(node_id(c)),
            "shape" | "shape_svg" | "glyph" => children.extend(shape_object(c, ctx, layer)),
            "group" | "group_text" => {
                if let Some(Entry { obj: Some(g), refs: r, .. }) = object_entry(c, ctx, layer) {
                    children.push(g);
                    refs.extend(r);
                }
            }
            _ => {}
        }
    }
}

fn transform_of(node: &Node, k: f64) -> Affine {
    let Some(t) = node.child("transform") else { return Affine::IDENTITY };
    let n = |key: &str, default: f64| t.num(key).unwrap_or(default);
    // Row-vector convention: x' = a x + d y + g, y' = b x + e y + h; kurbo takes [a b c d e f] for
    // x' = a x + c y + e, y' = b x + d y + f. The projective column (c, f, i) is ignored.
    Affine::new([n("a", 1.0), n("b", 0.0), n("d", 0.0), n("e", 1.0), n("g", 0.0) * k, n("h", 0.0) * k])
}

fn apply_common(o: &mut Object, node: &Node, k: f64) {
    o.visible = node.flag("visible", true);
    o.locked = node.flag("locked", false);
    o.transform = transform_of(node, k);
}

fn style_of(node: &Node) -> (Style, CutAction) {
    let mut style = Style::default();
    let fill = colorref(node.attr("fill_color"));
    style.fill = match node.attr("fill_type").map(str::trim) {
        Some("none") => None,
        _ => fill,
    };
    if node.attr("stroke_type").map(str::trim) == Some("color")
        && let Some(c) = colorref(node.attr("stroke_color"))
    {
        style.stroke = c;
    }
    let cut = match node.attr("cutdraw_type").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("draw" | "pen" | "sketch") => CutAction::Sketch,
        Some("print" | "none" | "nocut" | "no_cut") => CutAction::NoCut,
        _ => CutAction::Cut,
    };
    (style, cut)
}

#[derive(Clone, Copy)]
struct Pt {
    x: f64,
    y: f64,
    on: bool,
}

fn near(a: Pt, b: Pt) -> bool {
    (a.x - b.x).abs() < 1e-4 && (a.y - b.y).abs() < 1e-4
}

/// Coordinate offset added to `<pt x y>` values in SCAL 2.3+ / SCAL 3 / eCAL files when
/// `<outlines>` carries `emx` and `<path>` carries `s`.
///
/// `path_i` and `pt_i` are 1-based (`path_i` defaults to `1`, `pt_i` to `1..=n`). Each successive
/// subpath doubles the bit-shift applied to `emx`/`s` (`1 << (path_i - 1)`, which equals `1` for
/// path 1, `2` for path 2, `4` for path 3, etc., vanishing past shift 11 under the 11/12-bit masks).
fn decode_offset(emx: u64, path_i: u64, s: u64, pt_i: u64) -> (f64, f64) {
    let shift = path_i.saturating_sub(1);
    let scaled = |v: u64| if shift < 64 { v.wrapping_shl(shift as u32) } else { 0 };
    let kx = scaled(emx).wrapping_add(s);
    let ky = emx.wrapping_add(scaled(s));
    let x_off = ((kx << 1) & 0x7FF) + (pt_i.wrapping_shl((emx & 0xF) as u32) & 0xFFF);
    let y_off = ((ky << 1) & 0xF7F) + ((emx.wrapping_add(s) >> (pt_i % 16)) & 0xFFF);
    (x_off as f64, y_off as f64)
}

fn shape_object(node: &Node, ctx: &mut Ctx, layer: LayerId) -> Option<Object> {
    let base = node.num("base_unit").filter(|b| *b > 0.0).filter(|_| ctx.honor_base_unit);
    let k = base.map_or(ctx.doc_k, |b| MM_PER_IN / b);
    let outlines = node.child("outlines")?;
    let emx = outlines.int("emx");
    let (style, cut) = style_of(node);
    let mut path = BezPath::new();
    let mut seen: Option<[f64; 4]> = None;
    let mut declared: Option<[f64; 4]> = None;
    for p in outlines.named("path") {
        let path_i = p.int("i").unwrap_or(1);
        let path_s = p.int("s");
        let pts: Vec<Pt> = p
            .named("pt")
            .enumerate()
            .filter_map(|(idx, pt)| {
                let (raw_x, raw_y) = (pt.num("x")?, pt.num("y")?);
                let (x, y) = if let (Some(emx), Some(s)) = (emx, path_s) {
                    let pt_i = pt.int("i").unwrap_or((idx + 1) as u64);
                    let (x_off, y_off) = decode_offset(emx, path_i, s, pt_i);
                    (raw_x - x_off, raw_y - y_off)
                } else {
                    (raw_x, raw_y)
                };
                Some(Pt { x, y, on: pt.attr("t").map(str::trim) != Some("co") })
            })
            .collect();
        for q in &pts {
            let b = seen.get_or_insert([q.x, q.y, q.x, q.y]);
            *b = [b[0].min(q.x), b[1].min(q.y), b[2].max(q.x), b[3].max(q.y)];
        }
        if let (Some(x0), Some(x1), Some(y0), Some(y1)) = (p.num("xmin"), p.num("xmax"), p.num("ymin"), p.num("ymax"))
            && x0 <= x1
            && y0 <= y1
        {
            let d = declared.get_or_insert([x0, y0, x1, y1]);
            *d = [d[0].min(x0), d[1].min(y0), d[2].max(x1), d[3].max(y1)];
        }
        subpath(&pts, k, style.fill.is_some() || p.flag("closed", false), &mut path);
    }
    if let (Some(s), Some(d)) = (seen, declared) {
        let tol = 0.05 * (d[2] - d[0]).max(d[3] - d[1]) + 1.0;
        ctx.bounds_checked += 1;
        if s[0] < d[0] - tol || s[1] < d[1] - tol || s[2] > d[2] + tol || s[3] > d[3] + tol {
            ctx.bounds_bad += 1;
        }
    }
    if path.elements().is_empty() {
        return None;
    }
    let name = node.attr("name").map_or_else(|| node.name.to_string(), |n| unescape(n).into_owned());
    let mut o = Object::path(name, layer, path);
    o.style = style;
    o.cut = cut;
    apply_common(&mut o, node, k);
    Some(o)
}

/// Appends one subpath. A path that starts on a control point is a closed curve; the points are
/// rotated to start on the curve.
fn subpath(pts: &[Pt], k: f64, fill: bool, out: &mut BezPath) {
    let Some(start) = pts.iter().position(|p| p.on) else { return };
    let v: Vec<Pt> = pts[start..].iter().chain(&pts[..start]).copied().collect();
    let first = v[0];
    let last = v[v.len() - 1];
    let closed = start > 0 || fill || (v.len() > 2 && last.on && near(first, last));
    let pt = |p: Pt| Point::new(p.x * k, p.y * k);
    out.move_to(pt(first));
    let (mut cur, mut i) = (first, 1);
    while i < v.len() {
        let mut ctrl = Vec::new();
        while i < v.len() && !v[i].on {
            ctrl.push(v[i]);
            i += 1;
        }
        let end = if i < v.len() {
            i += 1;
            v[i - 1]
        } else if closed {
            first
        } else {
            break;
        };
        match ctrl.len() {
            0 => {
                // Closing the subpath draws the return line, so a line back to the start is dropped.
                if !near(cur, end) && !(closed && i >= v.len() && near(end, first)) {
                    out.line_to(pt(end));
                }
            }
            1 => {
                let q = ctrl[0];
                let third = |a: f64, b: f64| a + (b - a) * 2.0 / 3.0;
                let c1 = Pt { x: third(cur.x, q.x), y: third(cur.y, q.y), on: false };
                let c2 = Pt { x: third(end.x, q.x), y: third(end.y, q.y), on: false };
                out.curve_to(pt(c1), pt(c2), pt(end));
            }
            n => out.curve_to(pt(ctrl[0]), pt(ctrl[n - 1]), pt(end)),
        }
        cur = end;
    }
    if closed {
        out.close_path();
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use ss_geom::PathEl;

    use super::*;

    const MM: f64 = MM_PER_IN;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// A stand-in for the real base64 thumbnail, large enough to prove it is skipped cheaply.
    fn preview() -> String {
        format!("<preview data=\"{}\" />", "iVBORw0KGgoAAAANSUhEUgAA".repeat(20_000))
    }

    /// SCAL 2 as written by the real application: unclosed-style `<xml>` wrapper, `scal_data`
    /// with a 12x12 in mat, and a `shape_svg` that says `base_unit="72"` but sits in a 96 units per
    /// inch document.
    fn scal2() -> String {
        format!(
            r#"<xml version="1.0">
<sure_cuts_alot version_major="2" version_minor="30">
{}
<scal_data mat_size="12x12" mat_w="12" mat_h="12" mat_orientation="horizontal" mat_units="in" tool_type="arrow" >
<pages current="0">
<page id="1" name="Page 1" color="255" >
<selection><select id="5" /></selection><layers current="1" >
<layer id="1" stype="shape" name="Cut" color="221" selected="false" visible="true" locked="false" expanded="false" >
<objects>
<shape_svg  id="5" name="box" fill_color="6864890" style="normal" visible="true" locked="false" base_unit="72" >
<transform a="1" b="0" c="0" d="0" e="1" f="0" g="96" h="192" i="1" />
<outlines emw="1" emh="1" >
<path i="1" t="u" xmin="0" xmax="96" ymin="0" ymax="192" >
<pt i="1" x="0" y="0" t="l" />
<pt i="2" x="96" y="0" t="l" />
<pt i="3" x="96" y="192" t="l" />
<pt i="4" x="0" y="192" t="l" />
<pt i="5" x="0" y="0" t="l" />
</path>
</outlines>
</shape_svg>
</objects>
</layer>
</layers>
</page>
</pages>
</scal_data>
</sure_cuts_alot>
"#,
            preview()
        )
    }

    /// SCAL 3 / eCAL: 1000 units per inch, a 24x12 mat holding a 12x12 material, a layer folder
    /// with a nested layer, a group referring to its members by id, a cubic, a quadratic and a
    /// compound path.
    fn ecal() -> String {
        format!(
            r#"<xml version="1.0">
<sure_cuts_alot version_major="5" version_minor="1" product="ecal">
{}
<scal2_data mat_size="24x12" mat_wu="24000" mat_hu="12000" material_wu="12000" material_hu="12000" mat_units="in" >
<pages current="0">
<page id="1" name="Page 1" color="255" >
<layers current="2" >
<layer_folder id="1" stype="group" name="Folder" color="221" visible="true" locked="false" >
<objects>
<group id="100" name="Pair" visible="true" locked="true" >
<transform a="1" b="0" c="0" d="0" e="1" f="0" g="1000" h="0" i="1" />
<obj id="11" />
<obj id="12" />
</group>
</objects>
<layers>
<layer id="2" stype="shape" name="Inner" color="56576" visible="false" locked="true" >
<objects>
<shape id="11" name="curve" fill_type="color" fill_color="13685458" stroke_type="color" stroke_color="221" cutdraw_type="cut" visible="true" locked="false" >
<transform a="1" b="0" c="0" d="0" e="1" f="0" g="0" h="0" i="1" />
<outlines>
<path i="1" xmin="0" xmax="2000" ymin="0" ymax="2000" >
<pt i="1" x="0" y="0" t="c" />
<pt i="2" x="0" y="1000" t="co" />
<pt i="3" x="1000" y="2000" t="co" />
<pt i="4" x="2000" y="2000" t="c" />
<pt i="5" x="2000" y="0" t="l" />
<pt i="6" x="0" y="0" t="l" />
</path>
</outlines>
</shape>
<shape id="12" name="quad" fill_type="color" fill_color="56576" cutdraw_type="draw" visible="true" locked="false" >
<transform a="1" b="0" c="0" d="0" e="1" f="0" g="0" h="3000" i="1" />
<outlines>
<path i="1" xmin="0" xmax="1000" ymin="0" ymax="1000" >
<pt i="1" x="0" y="0" t="c" />
<pt i="2" x="500" y="1000" t="co" />
<pt i="3" x="1000" y="0" t="c" />
</path>
<path i="2" xmin="0" xmax="1000" ymin="0" ymax="1000" >
<pt i="1" x="200" y="100" t="c" />
<pt i="2" x="800" y="100" t="l" />
<pt i="3" x="500" y="300" t="l" />
</path>
</outlines>
</shape>
</objects>
</layer>
</layers>
</layer_folder>
</layers>
</page>
</pages>
</scal2_data>
<scal_data mat_size="24x12" mat_units="in" ><pages><page id="1" name="Legacy"><layers><layer id="9" name="Legacy copy" /></layers></page></pages></scal_data>
</sure_cuts_alot>
</xml>
"#,
            preview()
        )
    }

    fn bounds(o: &Object) -> [f64; 4] {
        let r = o.bounds().unwrap();
        [r.x0, r.y0, r.x1, r.y1]
    }

    fn path_of(o: &Object) -> &BezPath {
        match &o.kind {
            ObjectKind::Path { path, .. } => path,
            _ => panic!("not a path"),
        }
    }

    fn group_children(o: &Object) -> &[Object] {
        match &o.kind {
            ObjectKind::Group { children } => children,
            _ => panic!("not a group"),
        }
    }

    #[test]
    fn scal2_units_page_and_color() {
        let doc = import(scal2().as_bytes()).unwrap();
        assert!(close(doc.page.width_mm, 12.0 * MM) && close(doc.page.height_mm, 12.0 * MM));
        assert_eq!(doc.page.media, "12x12");
        assert_eq!(doc.layers.len(), 1);
        assert_eq!(doc.layers[0].name, "Cut");
        // 221 is red as a COLORREF, the first default layer color.
        assert_eq!(doc.layers[0].color, Rgba::rgb(0xDD, 0, 0));
        assert_eq!(doc.objects.len(), 1);
        let o = &doc.objects[0];
        assert_eq!(o.name, "box");
        // 96 x 192 units at 96 per inch is 1 x 2 in, moved by 1 in right and 2 in down.
        let b = bounds(o);
        assert!(close(b[0], MM) && close(b[1], 2.0 * MM) && close(b[2], 2.0 * MM) && close(b[3], 4.0 * MM), "{b:?}");
        // 6864890 is the #FABF68 of the same shape in the matching SVG export (0xBBGGRR).
        assert_eq!(o.style.fill, Some(Rgba::rgb(0xFA, 0xBF, 0x68)));
        assert_eq!(o.cut, CutAction::Cut);
        // Filled and returning to the start: one closed rectangle with no zero-length edge.
        let els = path_of(o).elements();
        assert_eq!(els.len(), 5, "{els:?}");
        assert!(matches!(els[4], PathEl::ClosePath));
    }

    #[test]
    fn ecal_page_hierarchy_and_groups() {
        let doc = import(ecal().as_bytes()).unwrap();
        // material_wu wins over the 24 in mat.
        assert!(close(doc.page.width_mm, 12.0 * MM) && close(doc.page.height_mm, 12.0 * MM));
        let names: Vec<_> = doc.layers.iter().map(|l| (l.name.as_str(), l.visible, l.locked)).collect();
        assert_eq!(names, [("Folder", true, false), ("Inner", false, true)], "legacy scal_data is ignored");
        assert_eq!(doc.layers[1].color, Rgba::rgb(0, 0xDD, 0));
        assert_eq!(doc.objects.len(), 1, "members live in the group, not beside it");
        let g = &doc.objects[0];
        assert_eq!((g.name.as_str(), g.locked, g.layer), ("Pair", true, doc.layers[0].id));
        let kids = group_children(g);
        assert_eq!(kids.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(), ["curve", "quad"]);
        assert!(kids.iter().all(|k| k.layer == doc.layers[1].id));
        // The group moves its members by 1000 units, 1 in.
        assert!(close(g.transform.translation().x, MM) && close(g.transform.translation().y, 0.0));
        let b = bounds(g);
        assert!(close(b[0], MM) && close(b[1], 0.0) && close(b[2], 3.0 * MM) && close(b[3], 3.5 * MM), "{b:?}");
        // Colors: 13685458 = 0xD0D2D2 as 0xBBGGRR; cut/draw type decides the action.
        assert_eq!(kids[0].style.fill, Some(Rgba::rgb(0xD2, 0xD2, 0xD0)));
        assert_eq!(kids[0].style.stroke, Rgba::rgb(0xDD, 0, 0));
        assert_eq!(kids[0].cut, CutAction::Cut);
        assert_eq!(kids[1].style.fill, Some(Rgba::rgb(0, 0xDD, 0)));
        assert_eq!(kids[1].cut, CutAction::Sketch);
    }

    #[test]
    fn cubic_quadratic_and_compound_paths() {
        let doc = import(ecal().as_bytes()).unwrap();
        let kids = group_children(&doc.objects[0]);
        // c, co, co, c is one cubic; the closing line back to the start is left to ClosePath.
        let p = |x: f64, y: f64| Point::new(x * MM / 1000.0, y * MM / 1000.0);
        let same = |a: Point, b: Point| close(a.x, b.x) && close(a.y, b.y);
        let els = path_of(&kids[0]).elements();
        assert_eq!(els.len(), 4, "{els:?}");
        assert!(matches!(els[0], PathEl::MoveTo(a) if same(a, p(0.0, 0.0))));
        assert!(
            matches!(els[1], PathEl::CurveTo(a, b, c) if same(a, p(0.0, 1000.0)) && same(b, p(1000.0, 2000.0)) && same(c, p(2000.0, 2000.0))),
            "{els:?}"
        );
        assert!(matches!(els[2], PathEl::LineTo(a) if same(a, p(2000.0, 0.0))));
        assert!(matches!(els[3], PathEl::ClosePath));
        // One control point is a quadratic raised to a cubic; two paths make one compound path.
        let els = path_of(&kids[1]).elements();
        let PathEl::CurveTo(c1, c2, end) = els[1] else { panic!("{els:?}") };
        assert!(close(c1.x, 1000.0 / 3.0 * MM / 1000.0) && close(c1.y, 2000.0 / 3.0 * MM / 1000.0));
        assert!(close(c2.x, 2000.0 / 3.0 * MM / 1000.0) && close(c2.y, 2000.0 / 3.0 * MM / 1000.0));
        assert!(same(end, p(1000.0, 0.0)));
        assert_eq!(els.iter().filter(|e| matches!(e, PathEl::MoveTo(_))).count(), 2);
        assert_eq!(els.iter().filter(|e| matches!(e, PathEl::ClosePath)).count(), 2);
        assert!(matches!(&kids[1].kind, ObjectKind::Path { fill_rule: ss_geom::FillRule::EvenOdd, .. }));
        // Local bounds of the quadratic: apex at half the control height.
        let b = bounds(&kids[1]);
        assert!(close(b[1], 3.0 * MM) && close(b[3], 3.0 * MM + 500.0 * MM / 1000.0), "{b:?}");
    }

    #[test]
    fn transform_is_a_row_vector_matrix() {
        let xml = r#"<sure_cuts_alot><scal_data mat_size="12x12" mat_units="in"><pages><page><layers>
<layer name="L"><objects><shape_svg id="1" base_unit="72" fill_color="0">
<transform a="2" b="0.5" c="0" d="0.25" e="3" f="0" g="10" h="20" i="1" />
<outlines><path><pt x="72" y="0" t="l"/><pt x="0" y="72" t="l"/><pt x="0" y="0" t="l"/></path></outlines>
</shape_svg></objects></layer></layers></page></pages></scal_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        let o = &doc.objects[0];
        let k = MM / 96.0;
        // (72, 0) -> (a*72 + g, b*72 + h); (0, 72) -> (d*72 + g, e*72 + h).
        let moved = o.transform * Point::new(72.0 * k, 0.0);
        assert!(close(moved.x, (2.0 * 72.0 + 10.0) * k) && close(moved.y, (0.5 * 72.0 + 20.0) * k), "{moved:?}");
        let moved = o.transform * Point::new(0.0, 72.0 * k);
        assert!(close(moved.x, (0.25 * 72.0 + 10.0) * k) && close(moved.y, (3.0 * 72.0 + 20.0) * k), "{moved:?}");
    }

    #[test]
    fn scal2_without_mat_wu_is_96_units_per_inch_whatever_base_unit_says() {
        // Numbers from the real `cow.scut` (version 2.5, 12x12 mat): a unit square scaled by
        // 3.41143 and moved to x = 857.3 ends at 1102.92 units, which is 11.49 in at 96 per inch.
        let xml = r#"<xml version="1.0"><sure_cuts_alot version_major="2" version_minor="5"><scal_data mat_size="12x12" mat_orientation="horizontal" mat_units="in"><pages><page id="56" name="Page 1"><layers>
<layer id="1" name="Layer 1"><objects>
<shape id="3362" name="" style="normal"><transform a="3.41143" b="0" c="0" d="0" e="2.57692" f="0" g="857.3" h="37.3666" i="1" />
<outlines emw="1" emh="1"><path t="u" xmin="0" xmax="72" ymin="0" ymax="72"><pt x="0" y="0" t="l"/><pt x="72" y="0" t="l"/><pt x="72" y="72" t="l"/><pt x="0" y="72" t="l"/></path></outlines></shape>
<shape_svg id="3352" base_unit="72"><transform a="1" b="0" c="0" d="0" e="1" f="0" g="0" h="0" i="1" />
<outlines emw="1" emh="1"><path t="u" xmin="0" xmax="96" ymin="0" ymax="96"><pt x="0" y="0" t="l"/><pt x="96" y="0" t="l"/><pt x="96" y="96" t="l"/></path></outlines></shape_svg>
</objects></layer></layers></page></pages></scal_data></sure_cuts_alot></xml>"#;
        let doc = import(xml.as_bytes()).unwrap();
        let right = (857.3 + 3.41143 * 72.0) * MM / 96.0;
        let b = bounds(&doc.objects[0]);
        assert!(close(b[2], right) && right < doc.page.width_mm, "{b:?} vs {right}");
        assert!((right - 291.815).abs() < 0.01, "{right}");
        // base_unit="72" does not rescale shape_svg: 96 units are 1 in.
        let b = bounds(&doc.objects[1]);
        assert!(close(b[2], MM) && close(b[3], MM), "{b:?}");
    }

    #[test]
    fn base_unit_still_overrides_when_mat_wu_fixes_the_scale() {
        let xml = r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_w="12" mat_h="12" mat_wu="12000" mat_hu="12000" mat_units="in"><pages><page><layers>
<layer name="L"><objects><shape_svg id="1" base_unit="72"><outlines><path><pt x="0" y="0" t="l"/><pt x="72" y="0" t="l"/></path></outlines></shape_svg></objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#;
        let b = bounds(&import(xml.as_bytes()).unwrap().objects[0]);
        assert!(close(b[2], MM), "{b:?}");
    }
    #[test]
    fn closed_curve_starting_on_a_control_point() {
        let xml = r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_units="in" mat_wu="12000" mat_hu="12000"><pages><page><layers>
<layer name="L"><objects><shape id="1"><outlines><path>
<pt x="0" y="500" t="co"/><pt x="500" y="0" t="c"/><pt x="1000" y="500" t="c"/><pt x="500" y="1000" t="c"/>
</path></outlines></shape></objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        let els = path_of(&doc.objects[0]).elements();
        assert!(matches!(els.last(), Some(PathEl::ClosePath)), "{els:?}");
        assert!(matches!(els[0], PathEl::MoveTo(p) if close(p.x, 500.0 * MM / 1000.0) && close(p.y, 0.0)));
        // The loop back to the start passes through the leading control point.
        assert!(els.iter().any(|e| matches!(e, PathEl::QuadTo(..) | PathEl::CurveTo(..))));
    }

    #[test]
    fn units_come_from_mat_wu_not_a_fixed_1000() {
        // 2000 units per inch: 12 in is 24000 units wide.
        let xml = r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_w="12" mat_h="12" mat_wu="24000" mat_hu="24000" mat_units="in"><pages><page><layers>
<layer name="L"><objects><shape id="1"><outlines><path><pt x="0" y="0" t="l"/><pt x="2000" y="0" t="l"/><pt x="2000" y="2000" t="l"/></path></outlines></shape></objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        assert!(close(doc.page.width_mm, 12.0 * MM));
        let b = bounds(&doc.objects[0]);
        assert!(close(b[2], MM) && close(b[3], MM), "{b:?}");
    }

    #[test]
    fn metric_mats_and_missing_styles() {
        let xml = r#"<sure_cuts_alot><scal_data mat_size="300x200" mat_units="mm"><pages><page><layers>
<layer name="L"><objects><shape_svg id="1" base_unit="72"><outlines><path><pt x="0" y="0" t="l"/><pt x="72" y="0" t="l"/></path></outlines></shape_svg></objects></layer></layers></page></pages></scal_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        assert!(close(doc.page.width_mm, 300.0) && close(doc.page.height_mm, 200.0));
        let o = &doc.objects[0];
        // Neither fill nor stroke given: an unfilled, visible cut line that stays open.
        assert_eq!(o.style.fill, None);
        assert_eq!(o.style.stroke, Style::default().stroke);
        assert!(o.visible && !o.locked);
        assert!(!path_of(o).elements().iter().any(|e| matches!(e, PathEl::ClosePath)));
    }

    #[test]
    fn multiple_pages_sit_side_by_side() {
        let xml = r#"<sure_cuts_alot><scal_data mat_size="12x12" mat_units="in"><pages>
<page name="A"><layers><layer name="L"><objects><shape_svg id="1" base_unit="72"><outlines><path><pt x="0" y="0" t="l"/><pt x="72" y="0" t="l"/></path></outlines></shape_svg></objects></layer></layers></page>
<page name="B"><layers><layer name="L"><objects><shape_svg id="2" base_unit="72"><outlines><path><pt x="0" y="0" t="l"/><pt x="72" y="0" t="l"/></path></outlines></shape_svg></objects></layer></layers></page>
</pages></scal_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        assert_eq!(doc.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["A: L", "B: L"]);
        let dx = bounds(&doc.objects[1])[0] - bounds(&doc.objects[0])[0];
        assert!(close(dx, 12.0 * MM + PAGE_GAP_MM), "{dx}");
    }

    #[test]
    fn tolerates_unbalanced_xml_wrapper() {
        // No closing </xml> and a stray close tag.
        let mut xml = scal2().replace("</sure_cuts_alot>", "</sure_cuts_alot></nothing>");
        assert!(xml.contains("<xml version=\"1.0\">"));
        xml = xml.trim_end().to_string();
        assert_eq!(import(xml.as_bytes()).unwrap().objects.len(), 1);
        // Truncated in the middle of the last shape: what was read is kept.
        let cut = xml.find("<pt i=\"4\"").unwrap();
        let doc = import(&xml.as_bytes()[..cut]).unwrap();
        assert_eq!(doc.objects.len(), 1);
        assert!(matches!(import(b"<html></html>"), Err(ScutError::NotScut)));
    }

    #[test]
    fn gzip_and_zip_wrappers() {
        let xml = ecal();
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(xml.as_bytes()).unwrap();
        let gz = gz.finish().unwrap();
        assert_eq!(import(&gz).unwrap().layers.len(), 2);

        for deflate in [false, true] {
            let zip = make_zip("design.xml", xml.as_bytes(), deflate);
            assert!(is_zip(&zip));
            let doc = import(&zip).unwrap();
            assert_eq!(doc.layers.len(), 2, "deflate={deflate}");
        }
        assert!(matches!(import(b"PK\x03\x04 not really a zip"), Err(ScutError::Container(_))));
    }

    /// One-entry ZIP archive; the CRC is left zero because the reader does not use it.
    fn make_zip(name: &str, data: &[u8], deflate: bool) -> Vec<u8> {
        let body = if deflate {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        } else {
            data.to_vec()
        };
        let method: u16 = if deflate { 8 } else { 0 };
        let mut z = Vec::new();
        let mut local = b"PK\x03\x04".to_vec();
        for v in [20u16, 0, method, 0, 0] {
            local.extend(v.to_le_bytes());
        }
        local.extend(0u32.to_le_bytes());
        local.extend((body.len() as u32).to_le_bytes());
        local.extend((data.len() as u32).to_le_bytes());
        local.extend((name.len() as u16).to_le_bytes());
        local.extend(0u16.to_le_bytes());
        local.extend(name.as_bytes());
        z.extend(&local);
        z.extend(&body);
        let cd_at = z.len();
        z.extend(b"PK\x01\x02");
        for v in [20u16, 20, 0, method, 0, 0] {
            z.extend(v.to_le_bytes());
        }
        z.extend(0u32.to_le_bytes());
        z.extend((body.len() as u32).to_le_bytes());
        z.extend((data.len() as u32).to_le_bytes());
        z.extend((name.len() as u16).to_le_bytes());
        z.extend([0u8; 12]);
        z.extend(0u32.to_le_bytes());
        z.extend(name.as_bytes());
        let cd_len = z.len() - cd_at;
        z.extend(b"PK\x05\x06");
        z.extend([0u8; 4]);
        z.extend(1u16.to_le_bytes());
        z.extend(1u16.to_le_bytes());
        z.extend((cd_len as u32).to_le_bytes());
        z.extend((cd_at as u32).to_le_bytes());
        z.extend(0u16.to_le_bytes());
        z
    }

    #[test]
    fn decodes_emx_coordinate_offsets_before_transform_and_bounds_check() {
        // Encode a 2-path shape (1x2 in rect + 0.5x0.5 in inner square) and a 12th subpath using
        // real-world emx/s values, with a group/shape scale + translation.
        let emx = 23_196u64;
        let encode_path = |path_i: u64, s: u64, omit_indices: bool, pts: &[(f64, f64)]| {
            let mut out = if omit_indices {
                format!(r#"<path t="u" s="{s}" xmin="0" xmax="96" ymin="0" ymax="192">"#)
            } else {
                format!(r#"<path i="{path_i}" t="u" s="{s}" xmin="0" xmax="96" ymin="0" ymax="192">"#)
            };
            for (idx, &(x, y)) in pts.iter().enumerate() {
                let pt_i = (idx + 1) as u64;
                let (xo, yo) = decode_offset(emx, path_i, s, pt_i);
                if omit_indices {
                    out.push_str(&format!(r#"<pt x="{}" y="{}" t="l"/>"#, x + xo, y + yo));
                } else {
                    out.push_str(&format!(r#"<pt i="{pt_i}" x="{}" y="{}" t="l"/>"#, x + xo, y + yo));
                }
            }
            out.push_str("</path>");
            out
        };
        let p1 = encode_path(1, 3641, true, &[(0.0, 0.0), (96.0, 0.0), (96.0, 192.0), (0.0, 192.0)]);
        let p2 = encode_path(2, 4051, false, &[(24.0, 24.0), (72.0, 24.0), (72.0, 72.0), (24.0, 72.0)]);
        let p3 = encode_path(3, 86, false, &[(10.0, 10.0), (20.0, 10.0), (20.0, 20.0)]);
        let p12 = encode_path(12, 1357, false, &[(30.0, 30.0), (40.0, 30.0), (40.0, 40.0)]);
        let xml = format!(
            r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_w="12" mat_h="12" mat_units="in"><pages><page><layers>
<layer name="L"><objects>
<shape_svg id="1" name="encoded" fill_color="6864890" base_unit="72">
<transform a="1" b="0" c="0" d="0" e="1" f="0" g="96" h="48" i="1" />
<outlines emw="1" emh="1" emx="{emx}">{p1}{p2}{p3}{p12}</outlines>
</shape_svg>
</objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#
        );
        let doc = import(xml.as_bytes()).unwrap();
        assert_eq!(doc.objects.len(), 1);
        let b = bounds(&doc.objects[0]);
        // Decoded 0..96 x 0..192 shifted by (96, 48) at 96 units/in = [1..2 in] x [0.5..2.5 in].
        assert!(close(b[0], MM) && close(b[1], 0.5 * MM) && close(b[2], 2.0 * MM) && close(b[3], 2.5 * MM), "{b:?}");
    }

    #[test]
    fn uninitialized_sentinel_bounds_are_ignored() {
        // Real SCAL 2/3 files leave uncomputed paths with xmin="999999" ymin="999999" xmax="0" ymax="0".
        let xml = r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_units="in"><pages><page><layers>
<layer name="L"><objects>
<shape id="1"><outlines><path xmin="999999" xmax="0" ymin="999999" ymax="0"><pt x="0" y="0" t="l"/><pt x="72" y="72" t="l"/></path></outlines></shape>
</objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#;
        let doc = import(xml.as_bytes()).unwrap();
        assert_eq!(doc.objects.len(), 1);
    }

    #[test]
    fn points_that_contradict_declared_bounds_are_refused() {
        // Declared bounds 0..10 but points near 5000: the geometry cannot be trusted.
        let xml = r#"<sure_cuts_alot><scal_data mat_size="12x12" mat_units="in"><pages><page><layers>
<layer name="L"><objects>
<shape_svg id="1" base_unit="72"><outlines><path xmin="0" xmax="10" ymin="0" ymax="10"><pt x="5000" y="5000" t="l"/><pt x="5100" y="5200" t="l"/></path></outlines></shape_svg>
</objects></layer></layers></page></pages></scal_data></sure_cuts_alot>"#;
        assert!(matches!(import(xml.as_bytes()), Err(ScutError::Scrambled)));
        let doc = import_with(xml.as_bytes(), &ImportOptions { reject_scrambled: false }).unwrap();
        assert_eq!(doc.objects.len(), 1);
        // Even with emx/s present, genuinely bogus decoded points are still refused.
        let bogus_emx = r#"<sure_cuts_alot><scal2_data mat_size="12x12" mat_units="in"><pages><page><layers>
<layer name="L"><objects>
<shape_svg id="1"><outlines emx="100"><path i="1" s="50" xmin="0" xmax="10" ymin="0" ymax="10"><pt i="1" x="90000" y="90000" t="l"/><pt i="2" x="90100" y="90200" t="l"/></path></outlines></shape_svg>
</objects></layer></layers></page></pages></scal2_data></sure_cuts_alot>"#;
        assert!(matches!(import(bogus_emx.as_bytes()), Err(ScutError::Scrambled)));
        // The honest fixtures declare bounds that hold their points.
        assert!(import(scal2().as_bytes()).is_ok() && import(ecal().as_bytes()).is_ok());
    }

    #[test]
    fn detection_and_open_bytes() {
        assert_eq!(crate::detect(scal2().as_bytes(), Some(std::path::Path::new("a.scut2"))), Some(crate::FileKind::Scut));
        assert_eq!(crate::detect(scal2().as_bytes(), None), Some(crate::FileKind::Scut));
        let zip = make_zip("a.xml", ecal().as_bytes(), true);
        for ext in EXTENSIONS {
            let path = std::path::PathBuf::from(format!("design.{ext}"));
            assert_eq!(crate::detect(&zip, Some(&path)), Some(crate::FileKind::Scut), "{ext}");
            assert_eq!(crate::open_bytes(&zip, Some(&path)).unwrap().layers.len(), 2, "{ext}");
        }
        assert_eq!(crate::detect(&zip, Some(std::path::Path::new("design.zip"))), None);
        let doc = crate::open_bytes(ecal().as_bytes(), Some(std::path::Path::new("x.ECAL"))).unwrap();
        assert_eq!(doc.objects.len(), 1);
    }
}
