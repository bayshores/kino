//! The 3D objects a program reads (`//! model bust`) on the GPU: models.wgsl says how they lie.

use std::sync::Arc;

use lru::LruCache;
use wgpu::util::DeviceExt;

use super::{STAGES, binding, texture_entry};
use crate::model_bake::{BakedModel, ModelSpot};

/// Bytes of 3D objects kept on the GPU per compositor, oldest out first: about ten large ones.
const KEPT_BYTES: u64 = 256 * 1024 * 1024;

/// One object and what tells it apart from every other: its file, size and time.
pub(crate) type Known = (u64, Arc<BakedModel>);

/// The objects of one program, one behind the other.
#[derive(Clone)]
pub(crate) struct ModelViews {
    pub far: wgpu::TextureView,
    pub tint: wgpu::TextureView,
    pub rows: wgpu::Buffer,
    bytes: u64,
}

pub(super) struct ModelStore {
    pub blank: ModelViews,
    kept: LruCache<Vec<u64>, ModelViews>,
}

pub(super) fn entries() -> [wgpu::BindGroupLayoutEntry; 3] {
    let volume = wgpu::TextureViewDimension::D3;
    [
        texture_entry(binding::MODEL_FAR, volume, true),
        texture_entry(binding::MODEL_COLOR, volume, true),
        wgpu::BindGroupLayoutEntry {
            binding: binding::MODEL_ROWS,
            visibility: STAGES,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only: true },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        },
    ]
}

impl ModelStore {
    pub fn new(device: &wgpu::Device) -> Self {
        let tiny = [1, 1, 1];
        let views = ModelViews {
            far: view(&volume(device, tiny, wgpu::TextureFormat::R16Float)),
            tint: view(&volume(device, tiny, wgpu::TextureFormat::Rgba8Unorm)),
            rows: rows_buffer(device, &[[0.0; 4]; 3]),
            bytes: 0,
        };
        Self {
            blank: views,
            kept: LruCache::unbounded(),
        }
    }

    /// The objects on the GPU, sent there once for each set of them.
    pub fn views(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        models: &[Known],
    ) -> ModelViews {
        let key: Vec<u64> = models.iter().map(|(id, _)| *id).collect();
        if let Some(found) = self.kept.get(&key) {
            return found.clone();
        }
        let baked: Vec<&BakedModel> = models.iter().map(|(_, model)| model.as_ref()).collect();
        let made = send(device, queue, &self.blank.tint, &baked);
        let mut total = made.bytes + self.kept.iter().map(|(_, one)| one.bytes).sum::<u64>();
        while total > KEPT_BYTES {
            let Some((_, old)) = self.kept.pop_lru() else {
                break;
            };
            total -= old.bytes;
        }
        self.kept.put(key, made.clone());
        made
    }
}

fn volume(device: &wgpu::Device, size: [u32; 3], format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("program-models"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: size[2],
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn rows_buffer(device: &wgpu::Device, rows: &[[f32; 4]]) -> wgpu::Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("program-model-rows"),
        contents: bytemuck::cast_slice(rows),
        usage: wgpu::BufferUsages::STORAGE,
    })
}

fn send(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    no_tint: &wgpu::TextureView,
    models: &[&BakedModel],
) -> ModelViews {
    let across = |axis: usize| models.iter().map(|m| m.cells[axis]).max().unwrap_or(1);
    let size = [
        across(0),
        across(1),
        models.iter().map(|m| m.cells[2]).sum(),
    ];
    let far = volume(device, size, wgpu::TextureFormat::R16Float);
    let colored = models.iter().any(|m| !m.colors.is_empty());
    let tint = colored.then(|| volume(device, size, wgpu::TextureFormat::Rgba8Unorm));
    let mut heads: Vec<[f32; 4]> = Vec::new();
    let mut places: Vec<ModelSpot> = Vec::new();
    let mut z = 0;
    for model in models {
        put(
            queue,
            &far,
            model.cells,
            z,
            bytemuck::cast_slice(&model.distances),
        );
        if let Some(tint) = tint.as_ref().filter(|_| !model.colors.is_empty()) {
            put(
                queue,
                tint,
                model.cells,
                z,
                bytemuck::cast_slice(&model.colors),
            );
        }
        let [x, y, deep] = model.cells.map(|n| n as f32);
        let first = models.len() * 3 + places.len() * 2;
        let own = f32::from(u8::from(!model.colors.is_empty()));
        heads.push([x, y, deep, z as f32]);
        heads.push([model.half[0], model.half[1], model.half[2], model.cell]);
        heads.push([first as f32, model.spots.len() as f32, own, 0.0]);
        places.extend(&model.spots);
        z += model.cells[2];
    }
    // The color sits in the last number of a place's second row.
    heads.extend(places.iter().flat_map(|spot| {
        let ([x, y, z], [a, b, c]) = (spot.at, spot.normal);
        [[x, y, z, 0.0], [a, b, c, f32::from_bits(spot.color)]]
    }));
    let cells = size.map(u64::from).iter().product::<u64>();
    ModelViews {
        far: view(&far),
        tint: tint.as_ref().map_or_else(|| no_tint.clone(), view),
        rows: rows_buffer(device, &heads),
        bytes: cells * if colored { 6 } else { 2 } + heads.len() as u64 * 16,
    }
}

fn put(queue: &wgpu::Queue, to: &wgpu::Texture, cells: [u32; 3], z: u32, bytes: &[u8]) {
    let each = to.format().block_copy_size(None).unwrap_or(1);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: to,
            mip_level: 0,
            origin: wgpu::Origin3d { x: 0, y: 0, z },
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(cells[0] * each),
            rows_per_image: Some(cells[1]),
        },
        wgpu::Extent3d {
            width: cells[0],
            height: cells[1],
            depth_or_array_layers: cells[2],
        },
    );
}
