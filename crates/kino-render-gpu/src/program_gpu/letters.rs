//! The letters, words or lines a program moves on their own (`//! dots letters`).
//!
//! Each one is drawn alone into a cell of one picture (the atlas), so a quad never shows a piece
//! of its neighbor. A first small pass asks the program where every letter ends up; from that the
//! letters are sorted far to near, and one that comes close is drawn again with more pixels.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use kino_anim::{RenderNode, RenderTextData, RenderTextUnit, TextPartOf};
use kino_geom::matrix::Affine2D;
use kino_program::{MAX_LETTERS, MAX_SOLID_LETTERS, Units};
use kino_text::{ColorGlyphData, FontRegistry, TextUnitMode, text_units};
use lru::LruCache;
use tiny_skia::{Pixmap, Transform};
use wgpu::util::{BufferInitDescriptor, DeviceExt};

use super::cover::{Cover, Mask};
use super::{ProgramFrame, ProgramStore, ProgramViews, ReadyProgram, color_pass, mipped};
use crate::RenderError;
use crate::gpu_context::GpuContext;
use crate::raster_cache::{RasterCache, draw_text_units, drop_shadows, text_layout};

/// The atlas's longest side: 64 MiB of pixels, 85 MiB with its smaller copies. Letters that do not
/// fit are drawn with fewer pixels.
const ATLAS_SIDE: u32 = 4_096;
/// Atlases kept, named by their text, scale and the detail of each letter.
const KEPT_ATLASES: usize = 2;
/// Drawn letters kept, named by text, scale, letter and detail; oldest out first.
const KEPT_CELL_BYTES: usize = 64 * 1024 * 1024;
/// Texts taken apart kept, named by text, scale and kind of piece.
const KEPT_TEXTS: usize = 8;
/// Shapes solid letters collide by kept, named by the pixels they cover (about 400 bytes each).
const KEPT_COVERS: usize = 4_096;
/// Smaller copies of the atlas, and the empty pixels between cells that keep those apart.
const ATLAS_MIPS: u32 = 4;
const GAP: u32 = 16;
/// Pixels a letter is drawn with, against the layer's own.
const DETAILS: [f32; 10] = [0.12, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0];
/// The layer's own sharpness: a letter at rest is then the same pixels as in the layer.
const AT_REST: usize = 4;
/// Letters in one row of the pass that finds where they end up.
const PLACE_ROW: u32 = 256;

/// Mirrors `KUnit` in kino-program's entries.
#[repr(C)]
#[derive(Debug, Copy, Clone, Default, Pod, Zeroable)]
struct GpuUnit {
    ink: [f32; 4],
    cell: [f32; 4],
    spot: [f32; 4],
    shadow_cell: [f32; 4],
    shadow_spot: [f32; 4],
    shade: [f32; 4],
    who: [f32; 4],
}

/// What a text program draws, besides what every program reads.
pub(crate) struct LetterJob<'a> {
    pub node: &'a RenderNode,
    pub text: &'a RenderTextData,
    pub fonts: &'a FontRegistry,
    /// The layer's empty edge and its pixels per unit (`raster_grid`).
    pub grid: (f32, f32, f32),
    /// The layer's own blur, in scene units.
    pub blur: f64,
    /// An earlier effect or a material colors the letters.
    pub from_picture: bool,
    pub units: Units,
    /// The program's own name, for its times.
    pub effect: &'a str,
}

/// One dot: the text units it is made of and the box around their ink, in the layer's units.
struct Piece {
    units: Vec<RenderTextUnit>,
    ink: [f64; 4],
    part_of: TextPartOf,
    shown: bool,
}

/// A rectangle of pixels on the endless grid the layer is drawn on, at one detail.
#[derive(Debug, Clone, Copy)]
struct Grid {
    corner: [i32; 2],
    size: [u32; 2],
    scale: f32,
}

type CellKey = (u64, usize, usize, bool);

/// One letter's own pixels (premultiplied), or its shadow's.
struct Cell {
    size: [u32; 2],
    rgba: Vec<u8>,
    /// Its average color where it is solid.
    shade: [f32; 4],
}

pub(super) struct LetterStore {
    pub(super) layout: wgpu::PipelineLayout,
    pub(super) bgl: wgpu::BindGroupLayout,
    texts: LruCache<u64, Arc<Vec<Piece>>>,
    cells: LruCache<CellKey, Arc<Cell>>,
    cell_bytes: usize,
    atlases: LruCache<u64, wgpu::TextureView>,
    covers: LruCache<u64, Arc<Cover>>,
    /// The covers of a whole text as the solver reads them, kept as long as the text.
    cover_lists: LruCache<u64, wgpu::Buffer>,
}

fn at_most<K: Hash + Eq, V>(count: usize) -> LruCache<K, V> {
    LruCache::new(NonZeroUsize::new(count).unwrap_or(NonZeroUsize::MIN))
}

impl LetterStore {
    pub(super) fn new(device: &wgpu::Device, frame: &wgpu::BindGroupLayout) -> Self {
        let list = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: super::STAGES,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let picture = super::texture_entry(2, wgpu::TextureViewDimension::D2, true);
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("program-letters-bgl"),
            entries: &[list(0), list(1), picture],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("program-letters-layout"),
            bind_group_layouts: &[Some(frame), Some(&bgl)],
            immediate_size: 0,
        });
        Self {
            layout,
            bgl,
            texts: at_most(KEPT_TEXTS),
            cells: LruCache::unbounded(),
            cell_bytes: 0,
            atlases: at_most(KEPT_ATLASES),
            covers: at_most(KEPT_COVERS),
            cover_lists: at_most(KEPT_TEXTS),
        }
    }

    fn bind(
        &self,
        device: &wgpu::Device,
        units: &[GpuUnit],
        order: &[u32],
        atlas: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let list = |contents: &[u8]| {
            device.create_buffer_init(&BufferInitDescriptor {
                label: Some("program-letters"),
                contents,
                usage: wgpu::BufferUsages::STORAGE,
            })
        };
        let (units, order) = (
            list(bytemuck::cast_slice(units)),
            list(bytemuck::cast_slice(order)),
        );
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("program-letters-bg"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: units.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: order.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(atlas),
                },
            ],
        })
    }

    /// The circles that cover each letter's ink, for the solver.
    fn covers(&mut self, device: &wgpu::Device, name: u64, pieces: &[Piece]) -> wgpu::Buffer {
        if let Some(found) = self.cover_lists.get(&name) {
            return found.clone();
        }
        let mut numbers = Vec::with_capacity(pieces.len().max(1));
        for piece in pieces {
            let mask = Mask::draw(&piece.units, piece.ink);
            let cover = mask.map(|mask| {
                let cover = || Arc::new(mask.cover());
                self.covers.get_or_insert(mask.name(), cover).clone()
            });
            numbers.push(cover.unwrap_or_default().numbers());
        }
        // A list cannot be empty; with no letters nobody reads it.
        if numbers.is_empty() {
            numbers.push(Cover::default().numbers());
        }
        let list = device.create_buffer_init(&BufferInitDescriptor {
            label: Some("program-covers"),
            contents: bytemuck::cast_slice(&numbers),
            usage: wgpu::BufferUsages::STORAGE,
        });
        self.cover_lists.put(name, list.clone());
        list
    }

    /// One letter drawn alone at one detail, or the shadow it casts.
    fn cell(
        &mut self,
        key: CellKey,
        piece: &Piece,
        grid: Grid,
        job: &LetterJob<'_>,
    ) -> Result<Arc<Cell>, RenderError> {
        if let Some(found) = self.cells.get(&key) {
            return Ok(found.clone());
        }
        let [w, h] = grid.size;
        let mut pixels = Pixmap::new(w, h)
            .ok_or_else(|| RenderError::Render(format!("no room for a {w}x{h} letter")))?;
        let (pad_x, pad_y, _) = job.grid;
        // The same place on the grid as in the layer, so the edges get the same smoothing.
        let xf = Transform::from_scale(grid.scale, grid.scale).post_translate(
            pad_x * grid.scale - grid.corner[0] as f32,
            pad_y * grid.scale - grid.corner[1] as f32,
        );
        draw_text_units(&mut pixels, &piece.units, xf, grid.scale);
        if key.3 {
            pixels = drop_shadows(&pixels, job.node, grid.scale)
                .ok_or_else(|| RenderError::Render("a shadow of nothing".to_string()))?;
        }
        let rgba = pixels.take();
        let cell = Arc::new(Cell {
            size: grid.size,
            shade: shade_of(&rgba),
            rgba,
        });
        self.cell_bytes += cell.rgba.len();
        self.cells.put(key, cell.clone());
        while self.cell_bytes > KEPT_CELL_BYTES {
            let Some((_, old)) = self.cells.pop_lru() else {
                break;
            };
            self.cell_bytes -= old.rgba.len();
        }
        Ok(cell)
    }
}

/// The box around a unit's visible ink in the layer's units, or nothing for a space.
fn ink_of(unit: &RenderTextUnit) -> Option<[f64; 4]> {
    let stroke = unit
        .strokes
        .iter()
        .map(|s| s.width)
        .fold(unit.stroke_width, f64::max)
        .max(0.0);
    let [a, b, c, d, e, f] = unit.local_matrix.0;
    let mut out: Option<[f64; 4]> = None;
    for glyph in unit.glyphs.iter().filter(|g| !g.hidden) {
        let ink = match &glyph.color {
            Some(
                ColorGlyphData::Bitmap {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | ColorGlyphData::Svg {
                    x,
                    y,
                    width,
                    height,
                    ..
                },
            ) => Some([glyph.x + x, glyph.y + y, *width, *height]),
            _ => kino_text::outline::placed_ink(glyph).map(|i| [i.x, i.y, i.width, i.height]),
        };
        let Some([x, y, w, h]) = ink.filter(|i| i[2] > 0.0 || i[3] > 0.0) else {
            continue;
        };
        let (x0, y0, x1, y1) = (x - stroke, y - stroke, x + w + stroke, y + h + stroke);
        for (px, py) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            let (px, py) = (a * px + c * py + e, b * px + d * py + f);
            let o = out.get_or_insert([px, py, px, py]);
            *o = [o[0].min(px), o[1].min(py), o[2].max(px), o[3].max(py)];
        }
    }
    out
}

/// The layer's text as single units: the ones its animations made, or its layout's.
fn units_of(job: &LetterJob<'_>) -> Vec<RenderTextUnit> {
    let node = job.node;
    if !job.text.units.is_empty() {
        return job.text.units.clone();
    }
    let Some(layout) = text_layout(job.text, node, Some(job.fonts)) else {
        return Vec::new();
    };
    let mode = match job.units {
        Units::Letters => TextUnitMode::Letters,
        Units::Words => TextUnitMode::Words,
        Units::Lines | Units::Text => TextUnitMode::Lines,
    };
    let words = text_units(&layout, TextUnitMode::Words);
    text_units(&layout, mode)
        .into_iter()
        .map(|unit| RenderTextUnit {
            part_of: TextPartOf {
                string: 0,
                line: unit.line_index.unwrap_or(0),
                word: words
                    .partition_point(|w| w.source_utf16_start <= unit.source_utf16_start)
                    .saturating_sub(1),
            },
            text: unit.text,
            glyphs: unit.glyphs,
            local_matrix: Affine2D::IDENTITY,
            width: node.transform.width.max(1.0),
            height: node.transform.height.max(1.0),
            opacity: 1.0,
            blur: 0.0,
            fill: node.fill.clone(),
            fill_enabled: node.fill_enabled,
            stroke: node.stroke.clone(),
            stroke_width: node.stroke_width,
            stroke_align: node.stroke_align,
            strokes: node.strokes.clone(),
            clip_polygons: Vec::new(),
            visible: true,
        })
        .collect()
}

fn pieces_of(job: &LetterJob<'_>) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    for mut unit in units_of(job) {
        // Spaces are no dots. A letter that is only hidden still is one, so the others keep
        // their numbers while it comes in.
        let Some(ink) = ink_of(&unit) else {
            continue;
        };
        unit.blur += job.blur;
        let shown = unit.visible && unit.opacity > 0.0005;
        let of = unit.part_of;
        let joins = out.last().is_some_and(|last| {
            let was = last.part_of;
            was.string == of.string
                && match job.units {
                    Units::Letters => false,
                    Units::Words => (was.line, was.word) == (of.line, of.word),
                    Units::Lines => was.line == of.line,
                    Units::Text => true,
                }
        });
        if joins && let Some(last) = out.last_mut() {
            let i = last.ink;
            last.ink = [
                i[0].min(ink[0]),
                i[1].min(ink[1]),
                i[2].max(ink[2]),
                i[3].max(ink[3]),
            ];
            last.shown |= shown;
            last.units.push(unit);
        } else {
            out.push(Piece {
                units: vec![unit],
                ink,
                part_of: of,
                shown,
            });
        }
    }
    out
}

/// Every shadow of the layer: how far it moves and how soft it is.
fn shadows_of(node: &RenderNode) -> impl Iterator<Item = [f64; 3]> + '_ {
    let one = node.shadow.iter().map(|s| [s.x, s.y, s.blur]);
    one.chain(node.shadows.iter().map(|s| [s.x, s.y, s.blur]))
}

/// The pixels a letter (or its shadow) takes at one detail.
fn grid_of(piece: &Piece, job: &LetterJob<'_>, detail: usize, shadow: bool) -> Grid {
    let (pad_x, pad_y, scale) = job.grid;
    let scale = scale * DETAILS[detail];
    let blur = piece.units.iter().map(|u| u.blur).fold(0.0, f64::max);
    let mut margin = [blur * 2.5; 2];
    if shadow {
        let far = |axis: usize| {
            shadows_of(job.node)
                .map(|s| s[axis].abs() + s[2] * 1.5)
                .fold(0.0, f64::max)
        };
        margin = [margin[0] + far(0), margin[1] + far(1)];
    }
    let along = |from: f64, to: f64, pad: f32, margin: f64| {
        let px = |v: f64| (v + f64::from(pad)) * f64::from(scale);
        let start = (px(from - margin) - 2.0).floor();
        (
            start as i32,
            ((px(to + margin) + 2.0).ceil() - start) as u32,
        )
    };
    let (x, w) = along(piece.ink[0], piece.ink[2], pad_x, margin[0]);
    let (y, h) = along(piece.ink[1], piece.ink[3], pad_y, margin[1]);
    Grid {
        corner: [x, y],
        size: [w, h],
        scale,
    }
}

/// Where cells of these sizes go in one picture, tallest first in rows, and the picture's size.
fn pack(sizes: &[[u32; 2]]) -> Option<(Vec<[u32; 2]>, [u32; 2])> {
    // On a grid of eight, so a letter's smaller copies never depend on where it lies.
    let room = |v: u32| (v + GAP).next_multiple_of(8);
    let area: f64 = sizes
        .iter()
        .map(|s| f64::from(room(s[0])) * f64::from(room(s[1])))
        .sum();
    let widest = sizes.iter().map(|s| room(s[0]) + GAP).max().unwrap_or(1);
    let mut width = ((area * 1.2).sqrt().min(f64::from(ATLAS_SIDE)) as u32)
        .max(widest)
        .max(256)
        .checked_next_power_of_two()?;
    let mut tallest: Vec<usize> = (0..sizes.len()).collect();
    tallest.sort_by_key(|&i| std::cmp::Reverse(sizes[i][1]));
    while width <= ATLAS_SIDE {
        let mut spots = vec![[0; 2]; sizes.len()];
        let (mut x, mut y, mut row) = (GAP, GAP, 0);
        for &i in &tallest {
            let (w, h) = (room(sizes[i][0]), room(sizes[i][1]));
            if x + w > width {
                (x, y, row) = (GAP, y + row, 0);
            }
            spots[i] = [x, y];
            (x, row) = (x + w, row.max(h));
        }
        let height = (y + row).next_multiple_of(8);
        if height <= ATLAS_SIDE {
            return Some((spots, [width, height.max(8)]));
        }
        width *= 2;
    }
    None
}

/// The average color of premultiplied pixels, weighed by how solid they are.
fn shade_of(rgba: &[u8]) -> [f32; 4] {
    let mut sum = [0_u64; 4];
    for pixel in rgba.as_chunks::<4>().0 {
        for (s, v) in sum.iter_mut().zip(pixel) {
            *s += u64::from(*v);
        }
    }
    let part = |i: usize| sum[i] as f32 / sum[3].max(1) as f32;
    [part(0), part(1), part(2), 1.0]
}

/// A grid's place around a letter's ink box, in shares of it from its middle.
fn share_of(piece: &Piece, grid: Grid, job: &LetterJob<'_>) -> [f32; 4] {
    let (pad_x, pad_y, _) = job.grid;
    let [x0, y0, x1, y1] = piece.ink;
    let along = |corner: i32, size: u32, pad: f32, from: f64, to: f64| {
        let ink = (to - from).max(0.01);
        let start = f64::from(corner) / f64::from(grid.scale) - f64::from(pad);
        [
            ((start - (from + to) / 2.0) / ink) as f32,
            (f64::from(size) / f64::from(grid.scale) / ink) as f32,
        ]
    };
    let [x, w] = along(grid.corner[0], grid.size[0], pad_x, x0, x1);
    let [y, h] = along(grid.corner[1], grid.size[1], pad_y, y0, y1);
    [x, y, w, h]
}

/// A text taken apart: its name in the caches, its pieces, and each where the text has it.
type Taken = (u64, Arc<Vec<Piece>>, Vec<GpuUnit>);

impl ProgramStore {
    /// The letters of a text where they rest, which is what `fly` moves, how many there are, and
    /// their covers when they are `solid`.
    pub(crate) fn resting_letters(
        &mut self,
        ctx: &GpuContext,
        (copies, solid): (u32, bool),
        job: &LetterJob<'_>,
    ) -> Result<(wgpu::BindGroup, u32, Option<wgpu::Buffer>), RenderError> {
        let (name, pieces, mut units) = self.taken(copies, job)?;
        let count = units.len() as u32;
        // More than that are refused, so they need no covers.
        let covers = (solid && count <= MAX_SOLID_LETTERS)
            .then(|| self.letters.covers(&ctx.device, name, &pieces));
        // A list cannot be empty; with no dots nobody reads it.
        units.resize(units.len().max(1), GpuUnit::default());
        let bind = self.letters.bind(&ctx.device, &units, &[0], &self.blank);
        Ok((bind, count, covers))
    }

    /// The boxes around a text's pieces as `k_box` in kino-program reads them, two rows each, in
    /// shares of the layer.
    pub(crate) fn letter_boxes(
        &mut self,
        job: &LetterJob<'_>,
    ) -> Result<Vec<[f32; 4]>, RenderError> {
        let (_, pieces) = self.pieces(1, job)?;
        let [w, h] = [job.node.transform.width, job.node.transform.height].map(|s| s.max(1.0));
        Ok((pieces.iter())
            .flat_map(|piece| {
                let [x0, y0, x1, y1] = piece.ink;
                [
                    [x0 / w, y0 / h, x1 / w, y1 / h].map(|v| v as f32),
                    [
                        piece.part_of.word as f32,
                        piece.part_of.line as f32,
                        f32::from(u8::from(piece.shown)),
                        0.0,
                    ],
                ]
            })
            .collect())
    }

    /// A text taken apart, kept by all that decides it.
    fn pieces(
        &mut self,
        copies: u32,
        job: &LetterJob<'_>,
    ) -> Result<(u64, Arc<Vec<Piece>>), RenderError> {
        let mut name = DefaultHasher::new();
        RasterCache::compute_eval_hash(job.node, 1.0, 0).hash(&mut name);
        (job.units, job.blur.to_bits(), job.grid.2.to_bits()).hash(&mut name);
        let name = name.finish();
        let pieces = match self.letters.texts.get(&name) {
            Some(found) => found.clone(),
            None => {
                let made = Arc::new(pieces_of(job));
                self.letters.texts.put(name, made.clone());
                made
            }
        };
        if pieces.len() as u64 * u64::from(copies) > u64::from(MAX_LETTERS) {
            return Err(RenderError::Render(format!(
                "{} {} times {copies} copies; a program draws at most {MAX_LETTERS}",
                pieces.len(),
                job.units.name()
            )));
        }
        Ok((name, pieces))
    }

    fn taken(&mut self, copies: u32, job: &LetterJob<'_>) -> Result<Taken, RenderError> {
        let (name, pieces) = self.pieces(copies, job)?;
        let has_shadow = shadows_of(job.node).next().is_some();
        let mut units = Vec::with_capacity(pieces.len());
        for (i, piece) in pieces.iter().enumerate() {
            let grid = grid_of(piece, job, AT_REST, false);
            let shade = if piece.shown {
                let key = (name, i, AT_REST, false);
                self.letters.cell(key, piece, grid, job)?.shade
            } else {
                [0.0; 4]
            };
            let [x0, y0, x1, y1] = piece.ink;
            let cell = share_of(piece, grid, job);
            units.push(GpuUnit {
                ink: [
                    ((x0 + x1 - job.node.transform.width.max(1.0)) / 2.0) as f32,
                    ((y0 + y1 - job.node.transform.height.max(1.0)) / 2.0) as f32,
                    (x1 - x0).max(0.01) as f32,
                    (y1 - y0).max(0.01) as f32,
                ],
                cell,
                shadow_cell: if has_shadow {
                    share_of(piece, grid_of(piece, job, AT_REST, true), job)
                } else {
                    cell
                },
                shade,
                who: [
                    piece.part_of.word as f32,
                    piece.part_of.line as f32,
                    f32::from(u8::from(job.from_picture)),
                    f32::from(u8::from(piece.shown)),
                ],
                ..GpuUnit::default()
            });
        }
        Ok((name, pieces, units))
    }

    /// Prepares the letters of a text program: their pictures, sharp enough for where the program
    /// puts them, sorted far to near. Returns what to bind and how many quads to draw, or nothing
    /// for a text without ink. `dots` are the ones it remembers.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn letters(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        ready: &ReadyProgram,
        frame: &mut ProgramFrame,
        views: &ProgramViews,
        job: &LetterJob<'_>,
        dots: Option<&wgpu::BindGroup>,
    ) -> Result<Option<(wgpu::BindGroup, u32)>, RenderError> {
        let device = &ctx.device;
        let copies = ready.program.header.copies;
        let (name, pieces, mut units) = self.taken(copies, job)?;
        frame.shape[3] = pieces.len() as f32;
        if pieces.is_empty() {
            return Ok(None);
        }
        let has_shadow = shadows_of(job.node).next().is_some();
        let count = pieces.len() as u32 * copies;
        let placed = self.placed(ctx, enc, ready, frame, views, &units, (count, dots), job)?;
        let mut need = vec![0.0_f32; pieces.len()];
        let mut order: Vec<(i64, bool, u32)> = Vec::new();
        for (i, [far, pixels, seen, _]) in placed.into_iter().enumerate() {
            if seen < 0.5 {
                continue;
            }
            let unit = i % pieces.len();
            need[unit] = need[unit].max(pixels);
            // Equal to a hundred thousandth is one depth: flat text stays in reading order.
            let depth = -(f64::from(far) * 1e5).round() as i64;
            if has_shadow && i < pieces.len() {
                order.push((depth, false, i as u32 | 1 << 31));
            }
            order.push((depth, true, i as u32));
        }
        if order.is_empty() {
            return Ok(None);
        }
        order.sort_unstable();
        let order: Vec<u32> = order.into_iter().map(|(_, _, slot)| slot).collect();

        let atlas = self.atlas(ctx, enc, name, &pieces, &need, &mut units, job)?;
        let bind = self.letters.bind(device, &units, &order, &atlas);
        Ok(Some((bind, order.len() as u32)))
    }

    /// Asks the program where each letter goes: its distance, its pixels per unit, and whether it
    /// is in the picture.
    #[allow(clippy::too_many_arguments)]
    fn placed(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        ready: &ReadyProgram,
        frame: &ProgramFrame,
        views: &ProgramViews,
        units: &[GpuUnit],
        (count, dots): (u32, Option<&wgpu::BindGroup>),
        job: &LetterJob<'_>,
    ) -> Result<Vec<[f32; 4]>, RenderError> {
        let device = &ctx.device;
        let pipe = ready
            .place
            .as_ref()
            .ok_or_else(|| RenderError::Render("it has no letters".to_string()))?;
        let rows = count.div_ceil(PLACE_ROW);
        let format = wgpu::TextureFormat::Rgba32Float;
        let size = [PLACE_ROW, rows, 1];
        let target = super::make_texture(device, "program-place", size, 1, 1, format);
        let bytes_per_row = PLACE_ROW * 16;
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("program-place-read"),
            size: u64::from(bytes_per_row) * u64::from(rows),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let bind = self.bind(device, &ctx.queue, frame, views);
        let letters = self.letters.bind(device, units, &[0], &self.blank);
        {
            let view = target.create_view(&wgpu::TextureViewDescriptor::default());
            let layer = (job.node.id.as_str(), job.node.name.as_str());
            let slot = self.watch.slot(layer, job.effect, false);
            let mut pass = color_pass(enc, &view, slot.as_ref());
            pass.set_pipeline(pipe);
            pass.set_bind_group(0, &bind, &[]);
            pass.set_bind_group(1, &letters, &[]);
            if let Some(dots) = dots {
                pass.set_bind_group(2, dots, &[]);
            }
            pass.draw(0..3, 0..1);
        }
        enc.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(rows),
                },
            },
            target.size(),
        );
        let next = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("kino-program-letters"),
        });
        ctx.queue
            .submit(Some(std::mem::replace(enc, next).finish()));
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |done| {
            let _ = tx.send(done);
        });
        let failed = |e: String| RenderError::Render(format!("reading where letters go: {e}"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| failed(e.to_string()))?;
        rx.recv()
            .map_err(|e| failed(e.to_string()))?
            .map_err(|e| failed(e.to_string()))?;
        let mapped = slice
            .get_mapped_range()
            .map_err(|e| failed(e.to_string()))?;
        let mut out: Vec<[f32; 4]> = bytemuck::pod_collect_to_vec(&mapped[..]);
        out.truncate(count as usize);
        Ok(out)
    }

    /// The picture that holds every letter, each at the detail it needs; `units` learn where.
    #[allow(clippy::too_many_arguments)]
    fn atlas(
        &mut self,
        ctx: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        name: u64,
        pieces: &[Piece],
        need: &[f32],
        units: &mut [GpuUnit],
        job: &LetterJob<'_>,
    ) -> Result<wgpu::TextureView, RenderError> {
        let scale = job.grid.2;
        // A little slack, so a letter that barely breathes keeps the layer's own pixels.
        let wanted = |need: f32| {
            DETAILS
                .iter()
                .position(|d| d * 1.05 >= need / scale)
                .unwrap_or(DETAILS.len() - 1)
                .max(AT_REST)
        };
        let sharp_shadow = shadows_of(job.node).any(|s| s[2] * f64::from(scale) < 4.0);
        let has_shadow = shadows_of(job.node).next().is_some();
        // Each picture in the atlas: whose it is, whether it is a shadow, and its pixels.
        let mut cells: BTreeMap<(usize, bool), (usize, Grid)> = BTreeMap::new();
        let mut cap = DETAILS.len();
        let (spots, size) = loop {
            let Some(next) = cap.checked_sub(1) else {
                return Err(RenderError::Render(format!(
                    "{} {} are too many or too large to draw one by one; use words or lines, or a smaller size",
                    pieces.len(),
                    job.units.name()
                )));
            };
            cap = next;
            cells.clear();
            for (i, piece) in pieces.iter().enumerate().filter(|(i, _)| need[*i] > 0.0) {
                let detail = wanted(need[i]).min(cap);
                cells.insert((i, false), (detail, grid_of(piece, job, detail, false)));
                if has_shadow {
                    let soft = if sharp_shadow {
                        detail
                    } else {
                        detail.min(AT_REST)
                    };
                    cells.insert((i, true), (soft, grid_of(piece, job, soft, true)));
                }
            }
            let sizes: Vec<[u32; 2]> = cells.values().map(|(_, g)| g.size).collect();
            if let Some(found) = pack(&sizes) {
                break found;
            }
        };
        let mut key = DefaultHasher::new();
        name.hash(&mut key);
        for ((i, shadow), (detail, _)) in &cells {
            (i, shadow, detail).hash(&mut key);
        }
        let key = key.finish();
        let kept = self.letters.atlases.get(&key).cloned();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = kept
            .is_none()
            .then(|| mipped(&ctx.device, size, ATLAS_MIPS, format));
        for ((&(i, shadow), &(detail, grid)), spot) in cells.iter().zip(&spots) {
            let share = share_of(&pieces[i], grid, job);
            let place = [
                spot[0] as f32 / size[0] as f32,
                spot[1] as f32 / size[1] as f32,
                grid.size[0] as f32 / size[0] as f32,
                grid.size[1] as f32 / size[1] as f32,
            ];
            if shadow {
                (units[i].shadow_cell, units[i].shadow_spot) = (share, place);
            } else {
                (units[i].cell, units[i].spot) = (share, place);
            }
            let Some(texture) = &texture else {
                continue;
            };
            let key = (name, i, detail, shadow);
            let cell = self.letters.cell(key, &pieces[i], grid, job)?;
            ctx.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    origin: wgpu::Origin3d {
                        x: spot[0],
                        y: spot[1],
                        z: 0,
                    },
                    ..texture.as_image_copy()
                },
                &cell.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(cell.size[0] * 4),
                    rows_per_image: Some(cell.size[1]),
                },
                wgpu::Extent3d {
                    width: cell.size[0],
                    height: cell.size[1],
                    depth_or_array_layers: 1,
                },
            );
        }
        if let Some(kept) = kept {
            return Ok(kept);
        }
        let Some(texture) = texture else {
            return Err(RenderError::Render(
                "no picture for its letters".to_string(),
            ));
        };
        let view = self.fill_mips(&ctx.device, &ctx.queue, enc, &texture);
        self.letters.atlases.put(key, view.clone());
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_never_touch_and_too_many_are_refused() {
        let sizes: Vec<[u32; 2]> = (0..200)
            .map(|i| [20 + i * 3 % 170, 30 + i * 7 % 90])
            .collect();
        let (spots, size) = pack(&sizes).expect("fits");
        assert!(size[0] <= ATLAS_SIDE && size[1] <= ATLAS_SIDE);
        for i in 0..sizes.len() {
            assert!(spots[i][0] + sizes[i][0] <= size[0] && spots[i][1] + sizes[i][1] <= size[1]);
            for j in 0..i {
                let apart = (0..2).any(|a| {
                    spots[i][a] >= spots[j][a] + sizes[j][a] + GAP
                        || spots[j][a] >= spots[i][a] + sizes[i][a] + GAP
                });
                assert!(apart, "cells {i} and {j}");
            }
        }
        assert!(pack(&[[3_000, 3_000]; 3]).is_none());
        assert!(pack(&[[5_000, 10]]).is_none());
    }
}
