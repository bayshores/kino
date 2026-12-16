//! OpenType color font table reader and SVG color glyph sanitizer.
//!
//! Ported 1:1 from `engine/colorFontTables.js`, `engine/colorGlyphSvg.js`, and
//! `engine/colorGlyphs.js`.
//! Supports:
//! - `COLR` v0 + `CPAL` layered color outlines (and detects `COLR` v1 as unsupported)
//! - `CBDT`/`CBLC` embedded PNG bitmaps (image formats 17, 18, 19; index formats 1..=5)
//! - `sbix` Apple PNG bitmaps (including `dupe` indirection)
//! - `SVG ` table (plain and gzip-compressed via `flate2`, safely sanitized via `roxmltree`)

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;

use flate2::read::GzDecoder;
use read_fonts::{FontRef, TableProvider, types::Tag};
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};

use crate::TextError;

const MAX_TABLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
const MAX_PNG_AXIS: u32 = 8_192;
const MAX_SVG_BYTES: usize = 8 * 1024 * 1024;
const MAX_SOURCE_ELEMENTS: usize = 100_000;
const MAX_TREE_DEPTH: usize = 64;
const MAX_DEPENDENCY_ELEMENTS: usize = 2_048;
const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
const MAX_ATTRIBUTE_LENGTH: usize = 512 * 1024;
const MAX_COORDINATE: f64 = 1_000_000.0;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const PNG_SIGNATURE: [u8; 8] = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];

/// Color font table formats recognized by kino.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorFontFormat {
    Svg,
    Cbdt,
    Sbix,
    ColrV0,
    ColrV1,
}

/// Metrics in font design units needed to construct a color SVG glyph viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorGlyphMetrics {
    pub units_per_em: f64,
    pub ascent: f64,
    pub descent: f64,
    pub advance_width: f64,
}

/// One COLR v0 layer: a glyph ID and RGBA color `[r, g, b, a]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColrLayer {
    pub glyph_id: u16,
    /// `[r, g, b, a]` in `0..=255`. Foreground (`0xFFFF`) resolves to opaque black `[0, 0, 0, 255]`.
    pub color: [u8; 4],
}

/// Resolved color glyph payload returned by `ColorFontTables::glyph`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ColorGlyphData {
    /// Layered COLR v0 glyph outlines + CPAL palette colors.
    Layers { layers: Vec<ColrLayer> },
    /// Embedded PNG bitmap from `CBDT`/`CBLC` or `sbix` with design-unit geometry.
    Bitmap {
        png: Vec<u8>,
        pixel_width: u32,
        pixel_height: u32,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// Sanitized SVG document from the `SVG ` table with design-unit geometry.
    Svg {
        document_id: String,
        svg: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    },
    /// Explicitly unsupported color glyph (e.g. COLR v1-only glyph or unsafe SVG).
    Unsupported { message: String },
}

fn fail_table(msg: impl Into<String>) -> TextError {
    TextError::ColorFont(format!("Invalid color font table: {}", msg.into()))
}

fn fail_svg(msg: impl Into<String>) -> TextError {
    TextError::ColorFont(format!("Unsafe color glyph SVG: {}", msg.into()))
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    label: &'static str,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8], label: &'static str) -> Self {
        Self { bytes, label }
    }

    fn check(&self, offset: usize, len: usize) -> Result<(), TextError> {
        offset
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .map(|_| ())
            .ok_or_else(|| fail_table(format!("{} is outside its table", self.label)))
    }

    fn u8(&self, offset: usize) -> Result<u8, TextError> {
        self.check(offset, 1)?;
        Ok(self.bytes[offset])
    }

    fn i8(&self, offset: usize) -> Result<i8, TextError> {
        Ok(self.u8(offset)? as i8)
    }

    fn u16(&self, offset: usize) -> Result<u16, TextError> {
        self.check(offset, 2)?;
        Ok(u16::from_be_bytes([
            self.bytes[offset],
            self.bytes[offset + 1],
        ]))
    }

    fn i16(&self, offset: usize) -> Result<i16, TextError> {
        self.check(offset, 2)?;
        Ok(i16::from_be_bytes([
            self.bytes[offset],
            self.bytes[offset + 1],
        ]))
    }

    fn u32(&self, offset: usize) -> Result<u32, TextError> {
        self.check(offset, 4)?;
        Ok(u32::from_be_bytes([
            self.bytes[offset],
            self.bytes[offset + 1],
            self.bytes[offset + 2],
            self.bytes[offset + 3],
        ]))
    }

    fn slice(&self, offset: usize, len: usize) -> Result<&'a [u8], TextError> {
        self.check(offset, len)?;
        Ok(&self.bytes[offset..offset + len])
    }
}

#[derive(Debug, Clone)]
struct SvgRecord {
    start: u16,
    end: u16,
    doc_at: usize,
    doc_len: usize,
}

#[derive(Debug, Clone)]
struct SvgTableData {
    bytes: Vec<u8>,
    records: Vec<SvgRecord>,
}

#[derive(Debug, Clone)]
struct ColrBase {
    glyph_id: u16,
    first_layer: u16,
    count: u16,
}

#[derive(Debug, Clone)]
struct ColrLayerRec {
    glyph_id: u16,
    palette_index: u16,
}

#[derive(Debug, Clone)]
struct ColrV0Data {
    bases: Vec<ColrBase>,
    layers: Vec<ColrLayerRec>,
    palette: Vec<[u8; 4]>,
}

#[derive(Debug, Clone)]
struct ColrTableData {
    v0: Option<ColrV0Data>,
    has_v1: bool,
    v1_glyph_ids: HashSet<u16>,
}

#[derive(Debug, Clone, Copy)]
struct BitmapMetrics {
    height: u8,
    width: u8,
    bearing_x: i8,
    bearing_y: i8,
}

#[derive(Debug, Clone)]
struct CbdtEntry {
    glyph_id: u16,
    data_at: usize,
    data_len: usize,
    image_format: u16,
    shared_metrics: Option<BitmapMetrics>,
}

#[derive(Debug, Clone)]
struct CbdtSubtable {
    first: u16,
    last: u16,
    supported_image: bool,
    entries: Vec<CbdtEntry>,
}

#[derive(Debug, Clone)]
struct CbdtStrike {
    ppem_x: u8,
    ppem_y: u8,
    subtables: Vec<CbdtSubtable>,
}

#[derive(Debug, Clone)]
struct CbdtTableData {
    strikes: Vec<CbdtStrike>,
    data: Vec<u8>,
    supported: bool,
}

#[derive(Debug, Clone, Copy)]
struct SbixGlyphLoc {
    start: usize,
    len: usize,
}

#[derive(Debug, Clone)]
struct SbixStrike {
    ppem: u16,
    glyphs: Vec<SbixGlyphLoc>,
}

#[derive(Debug, Clone)]
struct SbixTableData {
    bytes: Vec<u8>,
    strikes: Vec<SbixStrike>,
    num_glyphs: usize,
}

/// Parsed OpenType color font tables for a single font face.
#[derive(Debug, Clone, Default)]
pub struct ColorFontTables {
    formats: Vec<ColorFontFormat>,
    num_glyphs: Option<u16>,
    svg: Option<SvgTableData>,
    cbdt: Option<CbdtTableData>,
    sbix: Option<SbixTableData>,
    colr: Option<ColrTableData>,
}

impl ColorFontTables {
    /// Parses color font tables (`SVG `, `CBDT`/`CBLC`, `sbix`, `COLR`/`CPAL`) from raw SFNT bytes.
    pub fn parse(font_bytes: &[u8]) -> Result<Self, TextError> {
        let Ok(font) = FontRef::new(font_bytes) else {
            return Ok(Self::default());
        };

        let num_glyphs = font.maxp().ok().map(|m| m.num_glyphs());

        let get_table = |tag: &[u8; 4]| -> Result<Option<&[u8]>, TextError> {
            let t = Tag::new(tag);
            match font.table_data(t) {
                Some(data) => {
                    let slice = data.as_bytes();
                    if slice.len() > MAX_TABLE_BYTES {
                        return Err(fail_table(format!(
                            "{} table exceeds the 16 MB limit",
                            std::str::from_utf8(tag).unwrap_or("????")
                        )));
                    }
                    Ok(Some(slice))
                }
                None => Ok(None),
            }
        };

        let svg = match get_table(b"SVG ")? {
            Some(bytes) => Some(parse_svg_table(bytes)?),
            None => None,
        };

        let cblc_bytes = get_table(b"CBLC")?;
        let cbdt_bytes = get_table(b"CBDT")?;
        if cblc_bytes.is_some() != cbdt_bytes.is_some() {
            return Err(fail_table("CBLC and CBDT must both be present"));
        }
        let cbdt = match (cblc_bytes, cbdt_bytes) {
            (Some(l), Some(d)) => Some(parse_cbdt(l, d, num_glyphs)?),
            _ => None,
        };

        let sbix = match get_table(b"sbix")? {
            Some(bytes) => Some(parse_sbix(bytes, num_glyphs)?),
            None => None,
        };

        let palette = match get_table(b"CPAL")? {
            Some(bytes) => Some(parse_cpal(bytes)?),
            None => None,
        };
        let colr = match get_table(b"COLR")? {
            Some(bytes) => Some(parse_colr(bytes, palette.as_deref(), num_glyphs)?),
            None => None,
        };

        let mut formats = Vec::new();
        if svg.is_some() {
            formats.push(ColorFontFormat::Svg);
        }
        if cbdt.as_ref().is_some_and(|c| c.supported) {
            formats.push(ColorFontFormat::Cbdt);
        }
        if sbix.is_some() {
            formats.push(ColorFontFormat::Sbix);
        }
        if colr.as_ref().is_some_and(|c| c.v0.is_some()) {
            formats.push(ColorFontFormat::ColrV0);
        }
        if colr.as_ref().is_some_and(|c| c.has_v1) {
            formats.push(ColorFontFormat::ColrV1);
        }

        Ok(Self {
            formats,
            num_glyphs,
            svg,
            cbdt,
            sbix,
            colr,
        })
    }

    /// Lists available color formats in this font.
    pub fn formats(&self) -> &[ColorFontFormat] {
        &self.formats
    }

    /// True if this font has any color font tables.
    pub fn has_color_tables(&self) -> bool {
        !self.formats.is_empty()
    }

    /// Returns true if `glyph_id` is only defined in `COLR` v1 (not supported).
    pub fn is_unsupported_colr_v1(&self, glyph_id: u16) -> bool {
        if let Some(n) = self.num_glyphs
            && glyph_id >= n
        {
            return false;
        }
        let Some(ref colr) = self.colr else {
            return false;
        };
        colr.v1_glyph_ids.contains(&glyph_id) && !has_colr_v0_glyph(colr, glyph_id)
    }

    /// Looks up a color glyph in kino's standard priority order:
    /// `SVG -> CBDT -> sbix -> COLR-v0`, returning `Unsupported` for COLR v1-only glyphs.
    pub fn glyph(
        &self,
        glyph_id: u16,
        ppem: f64,
        metrics: ColorGlyphMetrics,
    ) -> Option<ColorGlyphData> {
        if self.formats.is_empty() {
            return None;
        }
        if let Some(n) = self.num_glyphs
            && glyph_id >= n
        {
            return None;
        }
        let clamped_ppem = ppem.clamp(1.0, f64::from(MAX_PNG_AXIS)).ceil();
        let mut last_error: Option<String> = None;

        if let Some(ref svg) = self.svg
            && let Some(rec) = find_svg_record(svg, glyph_id)
        {
            let raw_doc = &svg.bytes[rec.doc_at..rec.doc_at + rec.doc_len];
            let doc_id = format!("{}:{}", rec.doc_at, rec.doc_len);
            match decompress_svg_if_gzip(raw_doc)
                .and_then(|src| sanitize_color_glyph_svg(&src, glyph_id, metrics))
            {
                Ok(sanitized) => {
                    return Some(ColorGlyphData::Svg {
                        document_id: doc_id,
                        svg: sanitized.svg,
                        x: sanitized.x,
                        y: sanitized.y,
                        width: sanitized.width,
                        height: sanitized.height,
                    });
                }
                Err(e) => last_error = Some(e.to_string()),
            }
        }

        if let Some(ref cbdt) = self.cbdt {
            match cbdt_glyph(cbdt, glyph_id, metrics.units_per_em, clamped_ppem) {
                Ok(Some(data)) => return Some(data),
                Ok(None) => {}
                Err(e) => last_error = Some(e.to_string()),
            }
        }

        if let Some(ref sbix) = self.sbix {
            match sbix_glyph(sbix, glyph_id, metrics.units_per_em, clamped_ppem) {
                Ok(Some(data)) => return Some(data),
                Ok(None) => {}
                Err(e) => last_error = Some(e.to_string()),
            }
        }

        if let Some(ref colr) = self.colr
            && let Some(layers) = colr_v0_glyph(colr, glyph_id)
        {
            return Some(ColorGlyphData::Layers { layers });
        }

        if self.is_unsupported_colr_v1(glyph_id) {
            return Some(ColorGlyphData::Unsupported {
                message: "This glyph uses unsupported COLR version 1 paints.".to_string(),
            });
        }

        last_error.map(|message| ColorGlyphData::Unsupported { message })
    }
}

fn parse_svg_table(bytes: &[u8]) -> Result<SvgTableData, TextError> {
    let r = ByteReader::new(bytes, "SVG table");
    if bytes.len() < 10 {
        return Err(fail_table("truncated SVG header"));
    }
    if r.u16(0)? != 0 || r.u32(6)? != 0 {
        return Err(fail_table("unsupported SVG table header"));
    }
    let index_offset = r.u32(2)? as usize;
    if index_offset < 10 {
        return Err(fail_table("invalid SVG document index offset"));
    }
    let count = r.u16(index_offset)? as usize;
    let records_start = index_offset + 2;
    r.check(records_start, count.saturating_mul(12))?;

    let mut records = Vec::with_capacity(count);
    let mut prior_end: i32 = -1;
    for i in 0..count {
        let at = records_start + i * 12;
        let start = r.u16(at)?;
        let end = r.u16(at + 2)?;
        let doc_offset = r.u32(at + 4)? as usize;
        let doc_len = r.u32(at + 8)? as usize;
        if start > end || i32::from(start) <= prior_end {
            return Err(fail_table("SVG glyph ranges are not sorted and disjoint"));
        }
        if doc_len == 0 || doc_len > MAX_TABLE_BYTES {
            return Err(fail_table("invalid SVG document length"));
        }
        let doc_at = index_offset
            .checked_add(doc_offset)
            .ok_or_else(|| fail_table("SVG document offset overflow"))?;
        r.check(doc_at, doc_len)?;
        records.push(SvgRecord {
            start,
            end,
            doc_at,
            doc_len,
        });
        prior_end = i32::from(end);
    }

    Ok(SvgTableData {
        bytes: bytes.to_vec(),
        records,
    })
}

fn find_svg_record(svg: &SvgTableData, glyph_id: u16) -> Option<&SvgRecord> {
    let mut low = 0usize;
    let mut high = svg.records.len();
    while low < high {
        let mid = (low + high) / 2;
        let rec = &svg.records[mid];
        if glyph_id < rec.start {
            high = mid;
        } else if glyph_id > rec.end {
            low = mid + 1;
        } else {
            return Some(rec);
        }
    }
    None
}

fn parse_cpal(bytes: &[u8]) -> Result<Vec<[u8; 4]>, TextError> {
    let r = ByteReader::new(bytes, "CPAL table");
    if bytes.len() < 12 {
        return Err(fail_table("truncated CPAL header"));
    }
    let version = r.u16(0)?;
    let num_entries = r.u16(2)? as usize;
    let num_palettes = r.u16(4)? as usize;
    let num_colors = r.u16(6)? as usize;
    let color_offset = r.u32(8)? as usize;
    if version > 1 || num_entries == 0 || num_palettes == 0 || num_entries > num_colors {
        return Err(fail_table("invalid CPAL counts or version"));
    }
    r.check(12, num_palettes * 2)?;
    if version == 1 {
        let extra_at = 12 + num_palettes * 2;
        r.check(extra_at, 12)?;
        for off_idx in 0..3 {
            let opt = r.u32(extra_at + off_idx * 4)? as usize;
            if opt != 0 {
                r.check(opt, 1)?;
            }
        }
    }
    r.check(color_offset, num_colors * 4)?;
    let first_record = r.u16(12)? as usize;
    if first_record + num_entries > num_colors {
        return Err(fail_table("first CPAL palette exceeds the color records"));
    }
    let mut palette = Vec::with_capacity(num_entries);
    for i in 0..num_entries {
        let at = color_offset + (first_record + i) * 4;
        let b = r.u8(at)?;
        let g = r.u8(at + 1)?;
        let red = r.u8(at + 2)?;
        let alpha = r.u8(at + 3)?;
        palette.push([red, g, b, alpha]);
    }
    Ok(palette)
}

fn parse_colr(
    bytes: &[u8],
    palette: Option<&[[u8; 4]]>,
    num_glyphs: Option<u16>,
) -> Result<ColrTableData, TextError> {
    let r = ByteReader::new(bytes, "COLR table");
    if bytes.len() < 14 {
        return Err(fail_table("truncated COLR header"));
    }
    let version = r.u16(0)?;
    if version > 1 {
        return Err(fail_table(format!("unsupported COLR version {version}")));
    }
    let base_count = r.u16(2)? as usize;
    let base_offset = r.u32(4)? as usize;
    let layer_offset = r.u32(8)? as usize;
    let layer_count = r.u16(12)? as usize;
    if base_count > 0 {
        r.check(base_offset, base_count * 6)?;
    }
    if layer_count > 0 {
        r.check(layer_offset, layer_count * 4)?;
    }
    if (base_count > 0 || layer_count > 0) && palette.is_none() {
        return Err(fail_table("COLR records require a CPAL palette"));
    }

    let palette_len = palette.map_or(0, |p| p.len());
    let mut layers = Vec::with_capacity(layer_count);
    for i in 0..layer_count {
        let at = layer_offset + i * 4;
        let glyph_id = r.u16(at)?;
        let palette_index = r.u16(at + 2)?;
        if let Some(n) = num_glyphs
            && glyph_id >= n
        {
            return Err(fail_table("COLR layer glyph exceeds maxp"));
        }
        if palette_index != 0xffff && usize::from(palette_index) >= palette_len {
            return Err(fail_table("COLR palette index is out of range"));
        }
        layers.push(ColrLayerRec {
            glyph_id,
            palette_index,
        });
    }

    let mut bases = Vec::with_capacity(base_count);
    let mut prev_glyph: i32 = -1;
    for i in 0..base_count {
        let at = base_offset + i * 6;
        let glyph_id = r.u16(at)?;
        let first_layer = r.u16(at + 2)?;
        let count = r.u16(at + 4)?;
        if i32::from(glyph_id) <= prev_glyph || num_glyphs.is_some_and(|n| glyph_id >= n) {
            return Err(fail_table("COLR base glyph records are invalid"));
        }
        if usize::from(first_layer) + usize::from(count) > layer_count {
            return Err(fail_table("COLR base glyph layer range is invalid"));
        }
        bases.push(ColrBase {
            glyph_id,
            first_layer,
            count,
        });
        prev_glyph = i32::from(glyph_id);
    }

    let mut has_v1 = false;
    let mut v1_glyph_ids = HashSet::new();
    if version == 1 {
        if bytes.len() < 34 {
            return Err(fail_table("truncated COLR version 1 header"));
        }
        has_v1 = true;
        for at in [14usize, 18, 22, 26, 30] {
            let off = r.u32(at)? as usize;
            if off != 0 {
                if off < 34 {
                    return Err(fail_table("COLR version 1 offset overlaps its header"));
                }
                r.check(off, 1)?;
            }
        }
        let base_list_off = r.u32(14)? as usize;
        if base_list_off != 0 {
            let count = r.u32(base_list_off)? as usize;
            if count > 65_536 {
                return Err(fail_table(
                    "COLR version 1 has too many base glyph paint records",
                ));
            }
            let records_at = base_list_off + 4;
            r.check(records_at, count * 6)?;
            let mut prior_glyph: i32 = -1;
            for i in 0..count {
                let at = records_at + i * 6;
                let glyph_id = r.u16(at)?;
                let paint_off = r.u32(at + 2)? as usize;
                if i32::from(glyph_id) <= prior_glyph || num_glyphs.is_some_and(|n| glyph_id >= n) {
                    return Err(fail_table("COLR version 1 base glyph IDs are invalid"));
                }
                if paint_off < 4 + count * 6 {
                    return Err(fail_table(
                        "COLR version 1 paint offset overlaps the base glyph list",
                    ));
                }
                r.check(base_list_off + paint_off, 1)?;
                v1_glyph_ids.insert(glyph_id);
                prior_glyph = i32::from(glyph_id);
            }
        }
    }

    let v0 = match palette {
        Some(pal) if !bases.is_empty() && layer_count > 0 => Some(ColrV0Data {
            bases,
            layers,
            palette: pal.to_vec(),
        }),
        _ => None,
    };

    Ok(ColrTableData {
        v0,
        has_v1,
        v1_glyph_ids,
    })
}

fn has_colr_v0_glyph(colr: &ColrTableData, glyph_id: u16) -> bool {
    let Some(ref v0) = colr.v0 else {
        return false;
    };
    v0.bases
        .binary_search_by_key(&glyph_id, |b| b.glyph_id)
        .ok()
        .is_some_and(|idx| v0.bases[idx].count > 0)
}

fn colr_v0_glyph(colr: &ColrTableData, glyph_id: u16) -> Option<Vec<ColrLayer>> {
    let v0 = colr.v0.as_ref()?;
    let idx = v0
        .bases
        .binary_search_by_key(&glyph_id, |b| b.glyph_id)
        .ok()?;
    let base = &v0.bases[idx];
    let start = usize::from(base.first_layer);
    let end = start + usize::from(base.count);
    let mut out = Vec::with_capacity(usize::from(base.count));
    for rec in &v0.layers[start..end] {
        let color = if rec.palette_index == 0xffff {
            [0, 0, 0, 255]
        } else {
            v0.palette[usize::from(rec.palette_index)]
        };
        out.push(ColrLayer {
            glyph_id: rec.glyph_id,
            color,
        });
    }
    Some(out)
}

fn parse_big_metrics(r: &ByteReader<'_>, offset: usize) -> Result<BitmapMetrics, TextError> {
    r.check(offset, 8)?;
    Ok(BitmapMetrics {
        height: r.u8(offset)?,
        width: r.u8(offset + 1)?,
        bearing_x: r.i8(offset + 2)?,
        bearing_y: r.i8(offset + 3)?,
    })
}

fn parse_small_metrics(r: &ByteReader<'_>, offset: usize) -> Result<BitmapMetrics, TextError> {
    r.check(offset, 5)?;
    Ok(BitmapMetrics {
        height: r.u8(offset)?,
        width: r.u8(offset + 1)?,
        bearing_x: r.i8(offset + 2)?,
        bearing_y: r.i8(offset + 3)?,
    })
}

fn parse_cbdt(
    cblc_bytes: &[u8],
    cbdt_bytes: &[u8],
    num_glyphs: Option<u16>,
) -> Result<CbdtTableData, TextError> {
    let l = ByteReader::new(cblc_bytes, "CBLC table");
    let d = ByteReader::new(cbdt_bytes, "CBDT table");
    if cblc_bytes.len() < 8 || cbdt_bytes.len() < 4 {
        return Err(fail_table("truncated CBLC/CBDT header"));
    }
    if l.u16(0)? != 3 || l.u16(2)? != 0 || d.u16(0)? != 3 || d.u16(2)? != 0 {
        return Err(fail_table("unsupported CBLC/CBDT version"));
    }
    let strike_count = l.u32(4)? as usize;
    if strike_count == 0 || strike_count > 2048 {
        return Err(fail_table("invalid CBLC strike count"));
    }
    l.check(8, strike_count * 48)?;

    let mut strikes = Vec::with_capacity(strike_count);
    for si in 0..strike_count {
        let at = 8 + si * 48;
        let array_offset = l.u32(at)? as usize;
        let index_tables_size = l.u32(at + 4)? as usize;
        let subtable_count = l.u32(at + 8)? as usize;
        let start_glyph = l.u16(at + 40)?;
        let end_glyph = l.u16(at + 42)?;
        let ppem_x = l.u8(at + 44)?;
        let ppem_y = l.u8(at + 45)?;

        if start_glyph > end_glyph || ppem_x == 0 || ppem_y == 0 {
            return Err(fail_table("invalid CBLC strike range or ppem"));
        }
        if num_glyphs.is_some_and(|n| end_glyph >= n) {
            return Err(fail_table("CBLC strike exceeds maxp"));
        }
        if subtable_count > 4096 {
            return Err(fail_table("too many CBLC index subtables"));
        }
        l.check(array_offset, index_tables_size)?;
        if index_tables_size < subtable_count * 8 {
            return Err(fail_table("CBLC index array is too short"));
        }
        let index_end = array_offset + index_tables_size;

        let mut index_records = Vec::with_capacity(subtable_count);
        let mut prev_end: i32 = -1;
        for ti in 0..subtable_count {
            let rec_at = array_offset + ti * 8;
            let first = l.u16(rec_at)?;
            let last = l.u16(rec_at + 2)?;
            let additional = l.u32(rec_at + 4)? as usize;
            if first > last
                || first < start_glyph
                || last > end_glyph
                || i32::from(first) <= prev_end
            {
                return Err(fail_table(
                    "CBLC index subtable ranges overlap or exceed strike",
                ));
            }
            let sub_at = array_offset
                .checked_add(additional)
                .ok_or_else(|| fail_table("CBLC subtable offset overflow"))?;
            if sub_at < array_offset + subtable_count * 8 || sub_at >= index_end {
                return Err(fail_table("CBLC index subtable offset is invalid"));
            }
            if let Some(&(_, _, prev_sub_at)) = index_records.last()
                && sub_at <= prev_sub_at
            {
                return Err(fail_table("CBLC index subtable offsets are not increasing"));
            }
            index_records.push((first, last, sub_at));
            prev_end = i32::from(last);
        }

        let mut subtables = Vec::with_capacity(index_records.len());
        for (ti, &(first, last, sub_at)) in index_records.iter().enumerate() {
            let sub_end = index_records
                .get(ti + 1)
                .map_or(index_end, |&(_, _, next_at)| next_at);
            if sub_end.saturating_sub(sub_at) < 8 {
                return Err(fail_table("truncated CBLC index subtable"));
            }
            let sub = ByteReader::new(&cblc_bytes[sub_at..sub_end], "CBLC index subtable");
            let index_format = sub.u16(0)?;
            let image_format = sub.u16(2)?;
            let image_data_offset = sub.u32(4)? as usize;
            let span = usize::from(last - first) + 1;

            let mut raw_entries: Vec<(u16, usize, Option<usize>)> = Vec::new();
            let mut fixed_image_size: Option<usize> = None;
            let mut shared_metrics: Option<BitmapMetrics> = None;

            match index_format {
                1 | 3 => {
                    let item_size = if index_format == 1 { 4 } else { 2 };
                    let offsets_at = 8;
                    sub.check(offsets_at, (span + 1) * item_size)?;
                    let mut offsets = Vec::with_capacity(span + 1);
                    let mut prior: usize = 0;
                    for i in 0..=span {
                        let val = if item_size == 4 {
                            sub.u32(offsets_at + i * 4)? as usize
                        } else {
                            sub.u16(offsets_at + i * 2)? as usize
                        };
                        if i > 0 && val < prior {
                            return Err(fail_table("CBLC glyph offsets are not monotonic"));
                        }
                        prior = val;
                        offsets.push(val);
                    }
                    for i in 0..span {
                        raw_entries.push((first + i as u16, offsets[i], Some(offsets[i + 1])));
                    }
                }
                2 => {
                    let fixed = sub.u32(8)? as usize;
                    if fixed == 0 {
                        return Err(fail_table("CBLC fixed image size is zero"));
                    }
                    shared_metrics = Some(parse_big_metrics(&sub, 12)?);
                    fixed_image_size = Some(fixed);
                    for i in 0..span {
                        raw_entries.push((first + i as u16, i * fixed, None));
                    }
                }
                4 => {
                    let count = sub.u32(8)? as usize;
                    if count == 0 || count > span || count > 65_536 {
                        return Err(fail_table("invalid sparse CBLC glyph count"));
                    }
                    let pairs_at = 12;
                    sub.check(pairs_at, (count + 1) * 4)?;
                    let mut pairs = Vec::with_capacity(count + 1);
                    let mut prior_g: i32 = -1;
                    let mut prior_off: i32 = -1;
                    for i in 0..=count {
                        let gid = sub.u16(pairs_at + i * 4)?;
                        let off = sub.u16(pairs_at + i * 4 + 2)?;
                        if i32::from(gid) <= prior_g || i32::from(off) < prior_off {
                            return Err(fail_table("CBLC sparse glyph pairs are not monotonic"));
                        }
                        if i < count
                            && (gid < first || gid > last || num_glyphs.is_some_and(|n| gid >= n))
                        {
                            return Err(fail_table("CBLC sparse glyph ID is out of range"));
                        }
                        pairs.push((gid, usize::from(off)));
                        prior_g = i32::from(gid);
                        prior_off = i32::from(off);
                    }
                    for i in 0..count {
                        raw_entries.push((pairs[i].0, pairs[i].1, Some(pairs[i + 1].1)));
                    }
                }
                5 => {
                    let fixed = sub.u32(8)? as usize;
                    shared_metrics = Some(parse_big_metrics(&sub, 12)?);
                    let count = sub.u32(20)? as usize;
                    if fixed == 0 || count == 0 || count > span {
                        return Err(fail_table("invalid fixed sparse CBLC index"));
                    }
                    fixed_image_size = Some(fixed);
                    let glyphs_at = 24;
                    sub.check(glyphs_at, count * 2)?;
                    let mut prev: i32 = -1;
                    for i in 0..count {
                        let gid = sub.u16(glyphs_at + i * 2)?;
                        if i32::from(gid) <= prev
                            || gid < first
                            || gid > last
                            || num_glyphs.is_some_and(|n| gid >= n)
                        {
                            return Err(fail_table("CBLC sparse glyph IDs are invalid"));
                        }
                        raw_entries.push((gid, i * fixed, None));
                        prev = i32::from(gid);
                    }
                }
                other => {
                    return Err(fail_table(format!("unsupported CBLC index format {other}")));
                }
            }

            let supported_image = matches!(image_format, 17..=19);
            if image_format == 19 && shared_metrics.is_none() {
                return Err(fail_table(
                    "CBDT image format 19 requires shared CBLC metrics",
                ));
            }

            let mut entries = Vec::with_capacity(raw_entries.len());
            for (gid, off, end_off) in raw_entries {
                let len = match end_off {
                    Some(e) => e - off,
                    None => fixed_image_size.unwrap_or(0),
                };
                let data_at = image_data_offset
                    .checked_add(off)
                    .ok_or_else(|| fail_table("CBDT data offset overflow"))?;
                d.check(data_at, len)?;
                entries.push(CbdtEntry {
                    glyph_id: gid,
                    data_at,
                    data_len: len,
                    image_format,
                    shared_metrics,
                });
            }

            subtables.push(CbdtSubtable {
                first,
                last,
                supported_image,
                entries,
            });
        }

        strikes.push(CbdtStrike {
            ppem_x,
            ppem_y,
            subtables,
        });
    }

    let supported = strikes
        .iter()
        .any(|s| s.subtables.iter().any(|st| st.supported_image));

    Ok(CbdtTableData {
        strikes,
        data: cbdt_bytes.to_vec(),
        supported,
    })
}

fn png_info(bytes: &[u8]) -> Result<(u32, u32), TextError> {
    if bytes.len() < 33 || bytes.len() > MAX_PNG_BYTES {
        return Err(fail_table("PNG image exceeds bounds or is truncated"));
    }
    if bytes[..8] != PNG_SIGNATURE {
        return Err(fail_table("bitmap is not PNG data"));
    }
    let r = ByteReader::new(bytes, "PNG header");
    if r.u32(8)? != 13 || r.u32(12)? != 0x4948_4452 {
        return Err(fail_table("PNG does not begin with IHDR"));
    }
    let width = r.u32(16)?;
    let height = r.u32(20)?;
    if width == 0 || height == 0 || width > MAX_PNG_AXIS || height > MAX_PNG_AXIS {
        return Err(fail_table("PNG dimensions exceed limits"));
    }
    Ok((width, height))
}

fn cbdt_glyph(
    table: &CbdtTableData,
    glyph_id: u16,
    units_per_em: f64,
    ppem: f64,
) -> Result<Option<ColorGlyphData>, TextError> {
    let mut candidates: Vec<(&CbdtStrike, &CbdtEntry)> = Vec::new();
    for strike in &table.strikes {
        for sub in &strike.subtables {
            if !sub.supported_image || glyph_id < sub.first || glyph_id > sub.last {
                continue;
            }
            if let Some(entry) = sub
                .entries
                .iter()
                .find(|e| e.glyph_id == glyph_id && e.data_len > 0)
            {
                candidates.push((strike, entry));
                break;
            }
        }
    }
    candidates.sort_by(|(a, _), (b, _)| {
        let da = (f64::from(a.ppem_y) - ppem).abs();
        let db = (f64::from(b.ppem_y) - ppem).abs();
        da.total_cmp(&db)
    });

    let d = ByteReader::new(&table.data, "CBDT table");
    for (strike, entry) in candidates {
        let start = entry.data_at;
        let len = entry.data_len;
        let (metrics, png_at, png_len) = match entry.image_format {
            17 => {
                let m = parse_small_metrics(&d, start)?;
                let plen = d.u32(start + 5)? as usize;
                (Some(m), start + 9, plen)
            }
            18 => {
                let m = parse_big_metrics(&d, start)?;
                let plen = d.u32(start + 8)? as usize;
                (Some(m), start + 12, plen)
            }
            19 => {
                let plen = d.u32(start)? as usize;
                (entry.shared_metrics, start + 4, plen)
            }
            _ => continue,
        };
        if png_len > MAX_PNG_BYTES || png_len > len.saturating_sub(png_at - start) {
            return Err(fail_table("CBDT PNG length is invalid"));
        }
        let png = d.slice(png_at, png_len)?;
        let (pw, ph) = png_info(png)?;
        let Some(m) = metrics else {
            continue;
        };
        if pw != u32::from(m.width) || ph != u32::from(m.height) {
            return Err(fail_table("CBDT PNG dimensions do not match glyph metrics"));
        }
        if m.width == 0 || m.height == 0 {
            continue;
        }
        let scale_x = units_per_em / f64::from(strike.ppem_x);
        let scale_y = units_per_em / f64::from(strike.ppem_y);
        return Ok(Some(ColorGlyphData::Bitmap {
            png: png.to_vec(),
            pixel_width: pw,
            pixel_height: ph,
            x: f64::from(m.bearing_x) * scale_x,
            y: -f64::from(m.bearing_y) * scale_y,
            width: f64::from(m.width) * scale_x,
            height: f64::from(m.height) * scale_y,
        }));
    }
    Ok(None)
}

fn parse_sbix(bytes: &[u8], num_glyphs: Option<u16>) -> Result<SbixTableData, TextError> {
    let r = ByteReader::new(bytes, "sbix table");
    if bytes.len() < 8 {
        return Err(fail_table("truncated sbix header"));
    }
    if r.u16(0)? != 1 {
        return Err(fail_table("unsupported sbix version"));
    }
    let strike_count = r.u32(4)? as usize;
    if strike_count == 0 || strike_count > 2048 {
        return Err(fail_table("invalid sbix strike count"));
    }
    r.check(8, strike_count * 4)?;
    let num_glyphs =
        usize::from(num_glyphs.ok_or_else(|| fail_table("sbix requires maxp glyph count"))?);

    let mut offsets = Vec::with_capacity(strike_count);
    let mut previous = 8 + strike_count * 4 - 1;
    for i in 0..strike_count {
        let off = r.u32(8 + i * 4)? as usize;
        if off <= previous || off >= bytes.len() {
            return Err(fail_table("sbix strike offsets are invalid"));
        }
        offsets.push(off);
        previous = off;
    }

    let mut strikes = Vec::with_capacity(strike_count);
    for (idx, &offset) in offsets.iter().enumerate() {
        let end = offsets.get(idx + 1).copied().unwrap_or(bytes.len());
        let header_size = 4 + (num_glyphs + 1) * 4;
        if end.saturating_sub(offset) < header_size {
            return Err(fail_table("truncated sbix strike"));
        }
        let ppem = r.u16(offset)?;
        if ppem == 0 {
            return Err(fail_table("invalid sbix ppem"));
        }
        let max_delta = end - offset;
        let mut rel_offsets = Vec::with_capacity(num_glyphs + 1);
        for gid in 0..=num_glyphs {
            let delta = r.u32(offset + 4 + gid * 4)? as usize;
            if delta < header_size
                || delta > max_delta
                || rel_offsets.last().is_some_and(|&prev| delta < prev)
            {
                return Err(fail_table("sbix glyph offsets are invalid"));
            }
            rel_offsets.push(delta);
        }
        let mut glyphs = Vec::with_capacity(num_glyphs);
        for gid in 0..num_glyphs {
            let start = offset + rel_offsets[gid];
            let len = rel_offsets[gid + 1] - rel_offsets[gid];
            if len > 0 {
                r.check(start, len)?;
                if start + len > end {
                    return Err(fail_table("sbix glyph record exceeds strike"));
                }
                if len < 8 {
                    return Err(fail_table("truncated sbix glyph record"));
                }
            }
            glyphs.push(SbixGlyphLoc { start, len });
        }
        strikes.push(SbixStrike { ppem, glyphs });
    }

    Ok(SbixTableData {
        bytes: bytes.to_vec(),
        strikes,
        num_glyphs,
    })
}

fn sbix_glyph(
    table: &SbixTableData,
    glyph_id: u16,
    units_per_em: f64,
    ppem: f64,
) -> Result<Option<ColorGlyphData>, TextError> {
    let gid = usize::from(glyph_id);
    let mut candidates: Vec<&SbixStrike> = table
        .strikes
        .iter()
        .filter(|s| s.glyphs.get(gid).is_some_and(|g| g.len > 0))
        .collect();
    candidates.sort_by(|a, b| {
        let da = (f64::from(a.ppem) - ppem).abs();
        let db = (f64::from(b.ppem) - ppem).abs();
        da.total_cmp(&db)
    });

    let r = ByteReader::new(&table.bytes, "sbix table");
    for strike in candidates {
        let orig = strike.glyphs[gid];
        let orig_x = r.i16(orig.start)?;
        let orig_y = r.i16(orig.start + 2)?;
        let mut current = gid;
        let mut seen = HashSet::new();
        loop {
            if !seen.insert(current) || seen.len() > 10 {
                break;
            }
            let Some(&rec) = strike.glyphs.get(current) else {
                break;
            };
            if rec.len < 8 {
                break;
            }
            let tag = r.slice(rec.start + 4, 4)?;
            if tag == b"dupe" {
                if rec.len != 10 {
                    break;
                }
                current = usize::from(r.u16(rec.start + 8)?);
                if current >= table.num_glyphs {
                    break;
                }
                continue;
            }
            if tag != b"png " {
                break;
            }
            let png = r.slice(rec.start + 8, rec.len - 8)?;
            let (pw, ph) = png_info(png)?;
            let scale = units_per_em / f64::from(strike.ppem);
            return Ok(Some(ColorGlyphData::Bitmap {
                png: png.to_vec(),
                pixel_width: pw,
                pixel_height: ph,
                x: f64::from(orig_x) * scale,
                y: -f64::from(orig_y) * scale - f64::from(ph) * scale,
                width: f64::from(pw) * scale,
                height: f64::from(ph) * scale,
            }));
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Gzip decompression + safe SVG color glyph sanitizer (colorGlyphSvg.js)
// ---------------------------------------------------------------------------

/// Decompresses an `SVG ` table payload if it starts with the gzip magic header (`1f 8b`),
/// enforcing `MAX_SVG_BYTES` strictly during streaming inflation.
pub fn decompress_svg_if_gzip(bytes: &[u8]) -> Result<String, TextError> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(fail_svg("SVG payload exceeds 8 MB limit"));
    }
    let decoded = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        if bytes.len() < 18 {
            return Err(fail_svg("compressed color glyph SVG is incomplete"));
        }
        let trailer_size = u32::from_le_bytes([
            bytes[bytes.len() - 4],
            bytes[bytes.len() - 3],
            bytes[bytes.len() - 2],
            bytes[bytes.len() - 1],
        ]) as usize;
        if trailer_size > MAX_SVG_BYTES {
            return Err(fail_svg(
                "compressed color glyph exceeds decompression limit",
            ));
        }
        let mut decoder = GzDecoder::new(bytes);
        let mut out = Vec::with_capacity(trailer_size.min(64 * 1024));
        let mut buf = [0u8; 4096];
        loop {
            let n = decoder
                .read(&mut buf)
                .map_err(|e| fail_svg(format!("gzip decompression failed: {e}")))?;
            if n == 0 {
                break;
            }
            if out.len() + n > MAX_SVG_BYTES {
                return Err(fail_svg("decompressed color glyph exceeds 8 MB limit"));
            }
            out.extend_from_slice(&buf[..n]);
        }
        if out.len() != trailer_size {
            return Err(fail_svg("compressed color glyph length mismatch"));
        }
        out
    } else {
        bytes.to_vec()
    };

    String::from_utf8(decoded).map_err(|_| fail_svg("SVG payload is not valid UTF-8"))
}

/// Output of `sanitize_color_glyph_svg`.
#[derive(Debug, Clone, PartialEq)]
pub struct SanitizedColorGlyphSvg {
    pub svg: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

fn is_forbidden_element(name: &str) -> bool {
    matches!(
        name,
        "script"
            | "foreignObject"
            | "style"
            | "image"
            | "text"
            | "tspan"
            | "textPath"
            | "switch"
            | "a"
            | "view"
            | "symbol"
            | "marker"
            | "mask"
            | "filter"
            | "pattern"
            | "feBlend"
            | "feColorMatrix"
            | "feComponentTransfer"
            | "feComposite"
            | "feConvolveMatrix"
            | "feDiffuseLighting"
            | "feDisplacementMap"
            | "feDistantLight"
            | "feDropShadow"
            | "feFlood"
            | "feFuncA"
            | "feFuncB"
            | "feFuncG"
            | "feFuncR"
            | "feGaussianBlur"
            | "feImage"
            | "feMerge"
            | "feMergeNode"
            | "feMorphology"
            | "feOffset"
            | "fePointLight"
            | "feSpecularLighting"
            | "feSpotLight"
            | "feTile"
            | "feTurbulence"
            | "animate"
            | "animateMotion"
            | "animateTransform"
            | "set"
            | "discard"
            | "mpath"
            | "color-profile"
    )
}

fn is_presentation_attr(key: &str) -> bool {
    matches!(
        key,
        "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-opacity"
            | "opacity"
            | "color"
            | "display"
            | "visibility"
            | "clip-path"
            | "clip-rule"
            | "paint-order"
            | "vector-effect"
            | "shape-rendering"
    )
}

fn is_allowed_element_attr(elem: &str, key: &str) -> bool {
    match elem {
        "svg" => {
            is_presentation_attr(key) || matches!(key, "id" | "transform" | "overflow" | "version")
        }
        "defs" => key == "id",
        "g" => is_presentation_attr(key) || matches!(key, "id" | "transform"),
        "use" => {
            is_presentation_attr(key)
                || matches!(
                    key,
                    "id" | "transform" | "x" | "y" | "width" | "height" | "href" | "xlink:href"
                )
        }
        "path" => is_presentation_attr(key) || matches!(key, "id" | "transform" | "d"),
        "rect" => {
            is_presentation_attr(key)
                || matches!(
                    key,
                    "id" | "transform" | "x" | "y" | "width" | "height" | "rx" | "ry"
                )
        }
        "circle" => {
            is_presentation_attr(key) || matches!(key, "id" | "transform" | "cx" | "cy" | "r")
        }
        "ellipse" => {
            is_presentation_attr(key)
                || matches!(key, "id" | "transform" | "cx" | "cy" | "rx" | "ry")
        }
        "line" => {
            is_presentation_attr(key)
                || matches!(key, "id" | "transform" | "x1" | "y1" | "x2" | "y2")
        }
        "polyline" | "polygon" => {
            is_presentation_attr(key) || matches!(key, "id" | "transform" | "points")
        }
        "linearGradient" => matches!(
            key,
            "id" | "x1"
                | "y1"
                | "x2"
                | "y2"
                | "gradientUnits"
                | "gradientTransform"
                | "spreadMethod"
                | "href"
                | "xlink:href"
        ),
        "radialGradient" => matches!(
            key,
            "id" | "cx"
                | "cy"
                | "r"
                | "fx"
                | "fy"
                | "fr"
                | "gradientUnits"
                | "gradientTransform"
                | "spreadMethod"
                | "href"
                | "xlink:href"
        ),
        "stop" => matches!(key, "id" | "offset" | "stop-color" | "stop-opacity"),
        "clipPath" => matches!(key, "id" | "clipPathUnits" | "transform"),
        _ => false,
    }
}

fn is_safe_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if id.len() > 128 || !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

fn is_glyph_id_name(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("glyph") else {
        return false;
    };
    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
}

fn parse_svg_number(value: &str, path: &str) -> Result<f64, TextError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(fail_svg(format!(
            "{path} must use plain SVG design-unit numbers"
        )));
    }
    let n: f64 = trimmed
        .parse()
        .map_err(|_| fail_svg(format!("{path} must use plain SVG design-unit numbers")))?;
    if !n.is_finite() || n.abs() > MAX_COORDINATE {
        return Err(fail_svg(format!("{path} is outside safe numeric limits")));
    }
    Ok(n)
}

fn validate_number_list(
    value: &str,
    path: &str,
    allow_percent: bool,
    max_items: usize,
) -> Result<usize, TextError> {
    let parts: Vec<&str> = value
        .trim()
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() || parts.len() > max_items {
        return Err(fail_svg(format!("{path} has an invalid number list")));
    }
    for part in &parts {
        if allow_percent && part.ends_with('%') {
            let n: f64 = part[..part.len() - 1]
                .parse()
                .map_err(|_| fail_svg(format!("{path} has an invalid percentage")))?;
            if !n.is_finite() || n.abs() > 100_000.0 {
                return Err(fail_svg(format!("{path} is outside safe numeric limits")));
            }
        } else {
            parse_svg_number(part, path)?;
        }
    }
    Ok(parts.len())
}

fn validate_transform(value: &str, path: &str) -> Result<(), TextError> {
    let mut rest = value.trim();
    if rest.is_empty() {
        return Err(fail_svg(format!("{path} uses an unsupported transform")));
    }
    while !rest.is_empty() {
        let open = rest
            .find('(')
            .ok_or_else(|| fail_svg(format!("{path} uses an unsupported transform")))?;
        let close = rest[open + 1..]
            .find(')')
            .map(|i| open + 1 + i)
            .ok_or_else(|| fail_svg(format!("{path} uses an unsupported transform")))?;
        let fname = rest[..open].trim();
        let args_str = rest[open + 1..close].trim();
        let args: Vec<&str> = args_str
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .collect();
        let ok_arity = match fname {
            "matrix" => args.len() == 6,
            "translate" | "scale" => args.len() == 1 || args.len() == 2,
            "rotate" => args.len() == 1 || args.len() == 3,
            "skewX" | "skewY" => args.len() == 1,
            _ => false,
        };
        if !ok_arity {
            return Err(fail_svg(format!(
                "{path} has invalid {fname} transform or arguments"
            )));
        }
        for arg in args {
            parse_svg_number(arg, path)?;
        }
        rest = rest[close + 1..].trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }
    Ok(())
}

fn validate_color(value: &str, path: &str, allow_url: bool) -> Result<(), TextError> {
    let trimmed = value.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("url") && lower[3..].trim_start().starts_with('(') {
        if allow_url {
            return Ok(());
        }
        return Err(fail_svg(format!("{path} cannot use a paint-server URL")));
    }
    if lower == "none" || lower == "transparent" {
        return Ok(());
    }
    if let Some(hex) = trimmed.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(());
        }
        return Err(fail_svg(format!("{path} uses an unsupported color value")));
    }
    if trimmed.bytes().all(|b| b.is_ascii_alphabetic()) && !trimmed.is_empty() {
        if matches!(
            lower.as_str(),
            "currentcolor"
                | "context-fill"
                | "context-stroke"
                | "inherit"
                | "initial"
                | "unset"
                | "revert"
                | "revert-layer"
        ) {
            return Err(fail_svg(format!("{path} uses an unsupported color value")));
        }
        return Ok(());
    }
    if (lower.starts_with("rgb(") || lower.starts_with("rgba(")) && trimmed.ends_with(')') {
        let inside = &trimmed[trimmed.find('(').unwrap() + 1..trimmed.len() - 1];
        if inside.bytes().all(|b| {
            b.is_ascii_digit() || matches!(b, b'.' | b'%' | b'+' | b'-' | b',' | b' ' | b'\t')
        }) {
            return Ok(());
        }
    }
    Err(fail_svg(format!("{path} uses an unsupported color value")))
}

#[derive(Debug, Clone)]
struct SvgRef {
    id: String,
    is_href: bool,
    attribute: String,
}

fn extract_url_references(value: &str, attr: &str, path: &str) -> Result<Vec<SvgRef>, TextError> {
    let lower = value.to_ascii_lowercase();
    if lower.contains("http:")
        || lower.contains("https:")
        || lower.contains("data:")
        || lower.contains("javascript:")
        || lower.contains("file:")
        || lower.contains("//")
    {
        return Err(fail_svg(format!("{path} contains an external URL")));
    }
    let mut refs = Vec::new();
    let mut cursor = 0usize;
    while let Some(pos) = lower[cursor..].find("url(") {
        let start = cursor + pos + 4;
        let close = value[start..]
            .find(')')
            .map(|i| start + i)
            .ok_or_else(|| fail_svg(format!("{path} contains a malformed URL reference")))?;
        let mut inner = value[start..close].trim();
        if (inner.starts_with('"') && inner.ends_with('"'))
            || (inner.starts_with('\'') && inner.ends_with('\''))
        {
            inner = &inner[1..inner.len() - 1];
        }
        let Some(id) = inner.strip_prefix('#') else {
            return Err(fail_svg(format!(
                "{path} contains an external or invalid URL reference"
            )));
        };
        if !is_safe_id(id) {
            return Err(fail_svg(format!(
                "{path} contains an invalid URL target ID"
            )));
        }
        refs.push(SvgRef {
            id: id.to_string(),
            is_href: false,
            attribute: attr.to_string(),
        });
        cursor = close + 1;
    }
    Ok(refs)
}

fn validate_attr_value(elem: &str, name: &str, value: &str, path: &str) -> Result<(), TextError> {
    if value.len() > MAX_ATTRIBUTE_LENGTH {
        return Err(fail_svg(format!("{path} is too long")));
    }
    if value.chars().any(|c| {
        let u = c as u32;
        u <= 0x08 || u == 0x0b || u == 0x0c || (0x0e..=0x1f).contains(&u)
    }) {
        return Err(fail_svg(format!("{path} contains control characters")));
    }
    match name {
        "id" => {
            if !is_safe_id(value) {
                return Err(fail_svg(format!("{path} is not a safe local ID")));
            }
        }
        "transform" | "gradientTransform" => validate_transform(value, path)?,
        "points" => {
            let count = validate_number_list(value, path, false, 4096)?;
            if count % 2 != 0 {
                return Err(fail_svg(format!("{path} must contain coordinate pairs")));
            }
        }
        "d" => {
            if value.trim().is_empty()
                || !value.chars().all(|c| {
                    c.is_ascii_digit()
                        || c.is_ascii_whitespace()
                        || matches!(
                            c,
                            'M' | 'm'
                                | 'Z'
                                | 'z'
                                | 'L'
                                | 'l'
                                | 'H'
                                | 'h'
                                | 'V'
                                | 'v'
                                | 'C'
                                | 'c'
                                | 'S'
                                | 's'
                                | 'Q'
                                | 'q'
                                | 'T'
                                | 't'
                                | 'A'
                                | 'a'
                                | 'e'
                                | 'E'
                                | '+'
                                | '-'
                                | '.'
                                | ','
                        )
                })
            {
                return Err(fail_svg(format!("{path} has invalid path data")));
            }
        }
        "fill" | "stroke" | "stop-color" => {
            validate_color(value, path, name == "fill" || name == "stroke")?;
        }
        "clip-path" => {
            let trimmed = value.trim();
            if trimmed != "none" {
                let refs = extract_url_references(trimmed, name, path)?;
                if refs.len() != 1 {
                    return Err(fail_svg(format!(
                        "{path} must be none or a local clip path"
                    )));
                }
            }
        }
        "gradientUnits" | "clipPathUnits" => {
            if value != "userSpaceOnUse" && value != "objectBoundingBox" {
                return Err(fail_svg(format!("{path} has an unsupported unit mode")));
            }
        }
        "spreadMethod" => {
            if !matches!(value, "pad" | "reflect" | "repeat") {
                return Err(fail_svg(format!("{path} has an unsupported spreadMethod")));
            }
        }
        "offset" => {
            validate_number_list(value, path, true, 1)?;
            let trimmed = value.trim();
            let (num_str, max_v) = match trimmed.strip_suffix('%') {
                Some(s) => (s, 100.0),
                None => (trimmed, 1.0),
            };
            let n: f64 = num_str.parse().unwrap_or(f64::NAN);
            if !(0.0..=max_v).contains(&n) {
                return Err(fail_svg(format!(
                    "{path} must be from 0 to 1 or 0% to 100%"
                )));
            }
        }
        "x" | "y" | "width" | "height" | "rx" | "ry" | "cx" | "cy" | "r" | "x1" | "y1" | "x2"
        | "y2" | "fx" | "fy" | "fr" | "stroke-width" | "stroke-miterlimit"
        | "stroke-dashoffset" | "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" => {
            let grad_coord = matches!(elem, "linearGradient" | "radialGradient")
                && matches!(
                    name,
                    "x1" | "y1" | "x2" | "y2" | "cx" | "cy" | "r" | "fx" | "fy" | "fr"
                );
            validate_number_list(value, path, grad_coord, 1)?;
            if let Ok(n) = value.trim().parse::<f64>() {
                if matches!(
                    name,
                    "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity"
                ) && !(0.0..=1.0).contains(&n)
                {
                    return Err(fail_svg(format!("{path} must be from 0 to 1")));
                }
                if matches!(
                    name,
                    "width" | "height" | "rx" | "ry" | "r" | "fr" | "stroke-width"
                ) && n < 0.0
                {
                    return Err(fail_svg(format!("{path} cannot be negative")));
                }
            }
        }
        "stroke-dasharray" => {
            if value != "none" {
                validate_number_list(value, path, false, 256)?;
            }
        }
        "stroke-linecap" => {
            if !matches!(value, "butt" | "round" | "square") {
                return Err(fail_svg(format!("{path} has an unsupported line cap")));
            }
        }
        "stroke-linejoin" => {
            if !matches!(value, "miter" | "round" | "bevel") {
                return Err(fail_svg(format!("{path} has an unsupported line join")));
            }
        }
        "fill-rule" | "clip-rule" => {
            if !matches!(value, "nonzero" | "evenodd") {
                return Err(fail_svg(format!("{path} has an unsupported fill rule")));
            }
        }
        "display" => {
            if !matches!(value, "none" | "inline") {
                return Err(fail_svg(format!("{path} has an unsupported display value")));
            }
        }
        "visibility" => {
            if !matches!(value, "visible" | "hidden" | "collapse") {
                return Err(fail_svg(format!(
                    "{path} has an unsupported visibility value"
                )));
            }
        }
        "overflow" => {
            if !matches!(value, "visible" | "hidden") {
                return Err(fail_svg(format!(
                    "{path} has an unsupported overflow value"
                )));
            }
        }
        "vector-effect" => {
            if !matches!(value, "none" | "non-scaling-stroke") {
                return Err(fail_svg(format!("{path} has an unsupported vector effect")));
            }
        }
        "shape-rendering" | "paint-order" => {
            if !value
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == ' ' || c == '-')
            {
                return Err(fail_svg(format!(
                    "{path} has an unsupported presentation value"
                )));
            }
        }
        "href" | "xlink:href" => {
            let Some(id) = value.strip_prefix('#') else {
                return Err(fail_svg(format!("{path} must reference a local ID")));
            };
            if !is_safe_id(id) {
                return Err(fail_svg(format!("{path} must reference a safe local ID")));
            }
        }
        "color" => validate_color(value, path, false)?,
        "version" if !matches!(value, "1.1" | "1.2") => {
            return Err(fail_svg(format!("{path} must be 1.1 or 1.2")));
        }
        _ => {}
    }
    Ok(())
}

/// Validates and extracts a single glyph (`id="glyph<glyph_id>"`) and its safe
/// local `<defs>` closure from an OpenType `SVG ` table document.
pub fn sanitize_color_glyph_svg(
    source: &str,
    glyph_id: u16,
    metrics: ColorGlyphMetrics,
) -> Result<SanitizedColorGlyphSvg, TextError> {
    if source.len() > MAX_SVG_BYTES {
        return Err(fail_svg("source exceeds 8 MB limit"));
    }
    let lower = source.to_ascii_lowercase();
    if lower.contains("<!doctype")
        || lower.contains("<!entity")
        || lower.contains("<?xml-stylesheet")
    {
        return Err(fail_svg(
            "DOCTYPE, entities, and XML stylesheets are not allowed",
        ));
    }

    let doc = Document::parse(source).map_err(|e| fail_svg(format!("invalid XML ({e})")))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NS) {
        return Err(fail_svg("document root must be an SVG element"));
    }

    let mut ids: HashMap<String, roxmltree::NodeId> = HashMap::new();
    let mut attrs_map: HashMap<roxmltree::NodeId, Vec<(String, String)>> = HashMap::new();
    let mut refs_map: HashMap<roxmltree::NodeId, Vec<SvgRef>> = HashMap::new();
    let mut elem_count = 0usize;

    fn visit<'a>(
        node: Node<'a, 'a>,
        root_id: roxmltree::NodeId,
        depth: usize,
        elem_count: &mut usize,
        ids: &mut HashMap<String, roxmltree::NodeId>,
        attrs_map: &mut HashMap<roxmltree::NodeId, Vec<(String, String)>>,
        refs_map: &mut HashMap<roxmltree::NodeId, Vec<SvgRef>>,
    ) -> Result<(), TextError> {
        if depth > MAX_TREE_DEPTH {
            return Err(fail_svg(format!(
                "source nesting exceeds {MAX_TREE_DEPTH} levels"
            )));
        }
        *elem_count += 1;
        if *elem_count > MAX_SOURCE_ELEMENTS {
            return Err(fail_svg(format!(
                "source contains more than {MAX_SOURCE_ELEMENTS} elements"
            )));
        }
        let name = node.tag_name().name();
        if node.tag_name().namespace() != Some(SVG_NS) {
            return Err(fail_svg(format!("<{name}> is not in the SVG namespace")));
        }
        if is_forbidden_element(name) {
            return Err(fail_svg(format!("unsupported or unsafe element <{name}>")));
        }
        if name == "svg" && node.id() != root_id {
            return Err(fail_svg("nested SVG elements are not supported"));
        }

        let is_root = node.id() == root_id;
        let mut attrs = Vec::new();
        let mut node_refs = Vec::new();
        for attr in node.attributes() {
            let key = if attr.namespace() == Some(XLINK_NS) && attr.name() == "href" {
                "xlink:href".to_string()
            } else if attr.namespace().is_some() {
                return Err(fail_svg(format!(
                    "namespaced attribute {} is not allowed",
                    attr.name()
                )));
            } else {
                attr.name().to_string()
            };
            let lower_key = key.to_ascii_lowercase();
            if lower_key.starts_with("on") || lower_key == "style" || lower_key == "class" {
                return Err(fail_svg(format!(
                    "CSS or event attribute {key} is not allowed"
                )));
            }
            if is_root
                && matches!(
                    key.as_str(),
                    "viewBox" | "width" | "height" | "preserveAspectRatio" | "x" | "y"
                )
            {
                return Err(fail_svg(format!(
                    "root {key} changes the SVG viewport; only OpenType design coordinates are supported"
                )));
            }
            if !is_allowed_element_attr(name, &key) {
                return Err(fail_svg(format!("unsupported {name} attribute {key}")));
            }
            let path = format!("<{name}>.{key}");
            validate_attr_value(name, &key, attr.value(), &path)?;
            if key == "href" || key == "xlink:href" {
                node_refs.push(SvgRef {
                    id: attr.value()[1..].to_string(),
                    is_href: true,
                    attribute: key.clone(),
                });
            } else {
                let mut found = extract_url_references(attr.value(), &key, &path)?;
                node_refs.append(&mut found);
            }
            if key == "id" && ids.insert(attr.value().to_string(), node.id()).is_some() {
                return Err(fail_svg(format!("duplicate ID {}", attr.value())));
            }
            attrs.push((key, attr.value().to_string()));
        }
        attrs_map.insert(node.id(), attrs);
        if !node_refs.is_empty() {
            refs_map.insert(node.id(), node_refs);
        }

        for child in node.children() {
            if child.is_element() {
                visit(
                    child,
                    root_id,
                    depth + 1,
                    elem_count,
                    ids,
                    attrs_map,
                    refs_map,
                )?;
            } else if child.is_text() {
                if child.text().is_some_and(|t| !t.trim().is_empty()) {
                    return Err(fail_svg(format!("<{name}> contains text content")));
                }
            } else if child.is_comment() {
                // Comments are inert and omitted.
            } else {
                return Err(fail_svg(format!(
                    "<{name}> contains unsupported XML content"
                )));
            }
        }
        Ok(())
    }

    visit(
        root,
        root.id(),
        1,
        &mut elem_count,
        &mut ids,
        &mut attrs_map,
        &mut refs_map,
    )?;

    // Validate all reference targets exist and match allowed types.
    for (&src_id, refs) in &refs_map {
        let src_node = doc.get_node(src_id).unwrap();
        let src_name = src_node.tag_name().name();
        for r in refs {
            let Some(&tgt_id) = ids.get(&r.id) else {
                return Err(fail_svg(format!("reference #{} does not exist", r.id)));
            };
            let tgt_name = doc.get_node(tgt_id).unwrap().tag_name().name();
            validate_ref_target(src_name, r, tgt_name)?;
        }
    }

    let glyph_key = format!("glyph{glyph_id}");
    let Some(&glyph_node_id) = ids.get(&glyph_key) else {
        return Err(fail_svg(format!("{glyph_key} was not found")));
    };
    if glyph_node_id == root.id() {
        return Err(fail_svg("the SVG document root cannot be used as a glyph"));
    }
    let glyph_node = doc.get_node(glyph_node_id).unwrap();

    // Ensure glyph is not nested inside another glyph and does not contain another glyph.
    for anc in glyph_node.ancestors().skip(1) {
        if anc.is_element()
            && anc.id() != root.id()
            && anc.attribute("id").is_some_and(is_glyph_id_name)
        {
            return Err(fail_svg(
                "selected glyph is nested inside a different glyph",
            ));
        }
    }
    let mut glyph_elements = Vec::new();
    collect_subtree_ids(glyph_node, true, &mut glyph_elements);
    let glyph_set: HashSet<roxmltree::NodeId> = glyph_elements.iter().copied().collect();
    for &nid in &glyph_elements {
        if nid != glyph_node_id
            && doc
                .get_node(nid)
                .and_then(|n| n.attribute("id"))
                .is_some_and(is_glyph_id_name)
        {
            return Err(fail_svg("selected glyph contains a nested glyph"));
        }
    }

    // Collect dependency closure & detect cycles.
    let mut dep_roots: BTreeSet<usize> = BTreeSet::new();
    let mut dep_root_ids: Vec<roxmltree::NodeId> = Vec::new();
    let mut dep_visited_ids: HashSet<String> = HashSet::new();
    let mut active_ids: HashSet<String> = HashSet::new();
    let mut dep_elem_count = 0usize;

    #[allow(clippy::too_many_arguments)]
    fn visit_dep<'a>(
        doc: &'a Document<'a>,
        root_id: roxmltree::NodeId,
        id: &str,
        target: Node<'a, 'a>,
        ids: &HashMap<String, roxmltree::NodeId>,
        refs_map: &HashMap<roxmltree::NodeId, Vec<SvgRef>>,
        dep_roots: &mut BTreeSet<usize>,
        dep_root_ids: &mut Vec<roxmltree::NodeId>,
        dep_visited_ids: &mut HashSet<String>,
        active_ids: &mut HashSet<String>,
        dep_elem_count: &mut usize,
    ) -> Result<(), TextError> {
        if active_ids.contains(id) {
            return Err(fail_svg(format!("cyclic reference through #{id}")));
        }
        if dep_visited_ids.contains(id) {
            return Ok(());
        }
        active_ids.insert(id.to_string());
        dep_visited_ids.insert(id.to_string());

        let mut dep_root = target;
        while let Some(parent) = dep_root.parent_element() {
            if parent.id() == root_id || parent.tag_name().name() == "defs" {
                break;
            }
            if parent.tag_name().name() != "g" {
                return Err(fail_svg(format!(
                    "reference #{id} has unsupported container <{}>",
                    parent.tag_name().name()
                )));
            }
            if parent.attribute("id").is_some_and(is_glyph_id_name) {
                return Err(fail_svg("glyphs cannot be dependencies"));
            }
            dep_root = parent;
        }
        if dep_root.id() == root_id {
            return Err(fail_svg(format!(
                "reference #{id} is not inside a supported definition"
            )));
        }

        if dep_roots.insert(dep_root.id().get() as usize) {
            dep_root_ids.push(dep_root.id());
            let mut included = Vec::new();
            collect_subtree_ids(dep_root, true, &mut included);
            for &nid in &included {
                if doc
                    .get_node(nid)
                    .and_then(|n| n.attribute("id"))
                    .is_some_and(is_glyph_id_name)
                {
                    return Err(fail_svg("glyphs cannot be dependencies"));
                }
            }
            *dep_elem_count += included.len();
            if *dep_elem_count > MAX_DEPENDENCY_ELEMENTS {
                return Err(fail_svg(format!(
                    "dependency closure exceeds {MAX_DEPENDENCY_ELEMENTS} elements"
                )));
            }
            for nid in included {
                let elem = doc.get_node(nid).unwrap();
                if let Some(nested_refs) = refs_map.get(&nid) {
                    for nr in nested_refs {
                        let tgt_id = *ids.get(&nr.id).ok_or_else(|| {
                            fail_svg(format!("reference #{} does not exist", nr.id))
                        })?;
                        let tgt = doc.get_node(tgt_id).unwrap();
                        if is_glyph_id_name(&nr.id) {
                            return Err(fail_svg("glyphs cannot be dependencies"));
                        }
                        if is_descendant_or_self(tgt, dep_root) {
                            if has_strict_ancestor(elem, tgt) {
                                return Err(fail_svg(format!(
                                    "cyclic reference through #{}",
                                    nr.id
                                )));
                            }
                            continue;
                        }
                        visit_dep(
                            doc,
                            root_id,
                            &nr.id,
                            tgt,
                            ids,
                            refs_map,
                            dep_roots,
                            dep_root_ids,
                            dep_visited_ids,
                            active_ids,
                            dep_elem_count,
                        )?;
                    }
                }
            }
        }
        active_ids.remove(id);
        Ok(())
    }

    for &nid in &glyph_elements {
        let elem = doc.get_node(nid).unwrap();
        if let Some(refs) = refs_map.get(&nid) {
            for r in refs {
                let tgt_id = *ids
                    .get(&r.id)
                    .ok_or_else(|| fail_svg(format!("reference #{} does not exist", r.id)))?;
                let tgt = doc.get_node(tgt_id).unwrap();
                if is_glyph_id_name(&r.id) && tgt_id != glyph_node_id {
                    return Err(fail_svg("glyphs cannot be dependencies"));
                }
                if has_strict_ancestor(elem, tgt) {
                    return Err(fail_svg(format!("cyclic reference through #{}", r.id)));
                }
                if glyph_set.contains(&tgt_id) {
                    continue;
                }
                visit_dep(
                    &doc,
                    root.id(),
                    &r.id,
                    tgt,
                    &ids,
                    &refs_map,
                    &mut dep_roots,
                    &mut dep_root_ids,
                    &mut dep_visited_ids,
                    &mut active_ids,
                    &mut dep_elem_count,
                )?;
            }
        }
    }

    // Validate metrics and serialize sanitized SVG.
    let ColorGlyphMetrics {
        units_per_em,
        ascent,
        descent,
        advance_width,
    } = metrics;
    for v in [units_per_em, ascent, descent, advance_width] {
        if !v.is_finite() || v.abs() > MAX_COORDINATE {
            return Err(fail_svg("font metrics must be finite design-unit numbers"));
        }
    }
    if units_per_em <= 0.0 || advance_width <= 0.0 || ascent - descent <= 0.0 {
        return Err(fail_svg(
            "font metrics must describe a positive design-space viewport",
        ));
    }

    let mut out = String::new();
    let height = ascent - descent;
    out.push_str(&format!(
        "<svg xmlns=\"{SVG_NS}\" xmlns:xlink=\"{XLINK_NS}\" version=\"1.1\" viewBox=\"0 {} {} {}\" width=\"{}\" height=\"{}\" overflow=\"visible\"",
        -ascent, advance_width, height, advance_width, height
    ));
    if let Some(root_attrs) = attrs_map.get(&root.id()) {
        for (k, v) in root_attrs {
            if matches!(k.as_str(), "id" | "overflow" | "version") {
                continue;
            }
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            push_xml_escaped(&mut out, v);
            out.push('"');
        }
    }
    out.push('>');

    if !dep_root_ids.is_empty() {
        out.push_str("<defs>");
        for dep_id in dep_root_ids {
            let dep_node = doc.get_node(dep_id).unwrap();
            serialize_node_with_ancestors(dep_node, root.id(), &attrs_map, &mut out, true)?;
        }
        out.push_str("</defs>");
    }

    serialize_node_with_ancestors(glyph_node, root.id(), &attrs_map, &mut out, true)?;
    out.push_str("</svg>");

    if out.len() > MAX_OUTPUT_BYTES {
        return Err(fail_svg(format!(
            "sanitized SVG exceeds {MAX_OUTPUT_BYTES} bytes"
        )));
    }

    Ok(SanitizedColorGlyphSvg {
        svg: out,
        x: 0.0,
        y: -ascent,
        width: advance_width,
        height,
    })
}

fn validate_ref_target(src: &str, r: &SvgRef, tgt: &str) -> Result<(), TextError> {
    if r.is_href {
        match src {
            "use" => {
                if !matches!(
                    tgt,
                    "g" | "path"
                        | "rect"
                        | "circle"
                        | "ellipse"
                        | "line"
                        | "polyline"
                        | "polygon"
                        | "use"
                ) {
                    return Err(fail_svg(format!("use references unsupported <{tgt}>")));
                }
            }
            "linearGradient" if tgt != "linearGradient" => {
                return Err(fail_svg(
                    "gradient href must reference the same gradient type",
                ));
            }
            "radialGradient" if tgt != "radialGradient" => {
                return Err(fail_svg(
                    "gradient href must reference the same gradient type",
                ));
            }
            "linearGradient" | "radialGradient" => {}
            _ => return Err(fail_svg(format!("href is unsupported on <{src}>"))),
        }
    } else if r.attribute == "clip-path" {
        if tgt != "clipPath" {
            return Err(fail_svg("clip-path must reference a clipPath"));
        }
    } else if !matches!(tgt, "linearGradient" | "radialGradient") {
        return Err(fail_svg(
            "paint URL must reference a linearGradient or radialGradient",
        ));
    }
    Ok(())
}

fn collect_subtree_ids<'a>(node: Node<'a, 'a>, omit_defs: bool, out: &mut Vec<roxmltree::NodeId>) {
    if !node.is_element() || (omit_defs && node.tag_name().name() == "defs") {
        return;
    }
    out.push(node.id());
    for child in node.children() {
        if child.is_element() {
            collect_subtree_ids(child, omit_defs, out);
        }
    }
}

fn has_strict_ancestor(node: Node<'_, '_>, possible_ancestor: Node<'_, '_>) -> bool {
    node.ancestors()
        .skip(1)
        .any(|a| a.id() == possible_ancestor.id())
}

fn is_descendant_or_self(node: Node<'_, '_>, ancestor: Node<'_, '_>) -> bool {
    node.ancestors().any(|a| a.id() == ancestor.id())
}

fn push_xml_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn serialize_node_with_ancestors<'a>(
    target: Node<'a, 'a>,
    root_id: roxmltree::NodeId,
    attrs_map: &HashMap<roxmltree::NodeId, Vec<(String, String)>>,
    out: &mut String,
    skip_defs: bool,
) -> Result<(), TextError> {
    let mut ancestors = Vec::new();
    let mut cur = target.parent_element();
    while let Some(p) = cur {
        if p.id() == root_id || (skip_defs && p.tag_name().name() == "defs") {
            break;
        }
        if p.tag_name().name() != "g" {
            return Err(fail_svg(format!(
                "glyph or referenced element has unsupported ancestor <{}>",
                p.tag_name().name()
            )));
        }
        ancestors.push(p);
        cur = p.parent_element();
    }
    ancestors.reverse();
    for anc in &ancestors {
        open_tag(out, "g", attrs_map.get(&anc.id()));
    }
    serialize_subtree(target, attrs_map, out)?;
    for _ in &ancestors {
        out.push_str("</g>");
    }
    Ok(())
}

fn open_tag(out: &mut String, name: &str, attrs: Option<&Vec<(String, String)>>) {
    out.push('<');
    out.push_str(name);
    if let Some(list) = attrs {
        let ordered: BTreeMap<&str, &str> =
            list.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        for (k, v) in ordered {
            out.push(' ');
            out.push_str(k);
            out.push_str("=\"");
            push_xml_escaped(out, v);
            out.push('"');
        }
    }
    out.push('>');
}

fn serialize_subtree<'a>(
    node: Node<'a, 'a>,
    attrs_map: &HashMap<roxmltree::NodeId, Vec<(String, String)>>,
    out: &mut String,
) -> Result<(), TextError> {
    if !node.is_element() {
        return Ok(());
    }
    let name = node.tag_name().name();
    if name == "defs" {
        return Ok(());
    }
    let attrs = attrs_map.get(&node.id());
    if name == "use" {
        let has_href =
            attrs.is_some_and(|a| a.iter().any(|(k, _)| k == "href" || k == "xlink:href"));
        if !has_href {
            return Err(fail_svg("use elements must have a local href"));
        }
    }
    if matches!(name, "linearGradient" | "radialGradient") {
        let has_id = attrs.is_some_and(|a| a.iter().any(|(k, _)| k == "id"));
        if !has_id {
            return Err(fail_svg(format!("{name} elements need an ID")));
        }
        let has_href =
            attrs.is_some_and(|a| a.iter().any(|(k, _)| k == "href" || k == "xlink:href"));
        let stop_count = node
            .children()
            .filter(|c| c.is_element() && c.tag_name().name() == "stop")
            .count();
        if stop_count < 2 && !has_href {
            return Err(fail_svg(format!(
                "{name} must have at least two stops or inherit them through href"
            )));
        }
    }
    if name == "clipPath" {
        let has_id = attrs.is_some_and(|a| a.iter().any(|(k, _)| k == "id"));
        if !has_id {
            return Err(fail_svg("clipPath elements need an ID"));
        }
    }

    open_tag(out, name, attrs);
    for child in node.children() {
        if child.is_element() {
            serialize_subtree(child, attrs_map, out)?;
        }
    }
    out.push_str("</");
    out.push_str(name);
    out.push('>');
    Ok(())
}
