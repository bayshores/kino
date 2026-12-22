//! `kino-quality` integration: GPU-backed `FrameProvider` built on `GpuCompositor`.

use std::sync::{Arc, Mutex};

use kino_quality::ProgramTime;
use kino_quality::pixels::{FrameProvider, RenderFrameRequest, RgbaFrame};
use kino_quality::types::QualityError;
use kino_schema::Document;

use crate::RenderError;
use crate::compositor::{GpuCompositor, RenderFrameOptions};
use crate::raster_cache::ExternalLayerSource;

/// Thread-safe `kino_quality::FrameProvider` backed by a `GpuCompositor`.
///
/// Renders frames on the GPU (Metal on macOS) and returns tightly-packed RGBA buffers for all
/// pixel-based quality rules, honoring every field of `RenderFrameRequest`.
pub struct GpuFrameProvider {
    document: Document,
    compositor: Mutex<GpuCompositor>,
    external: Option<Arc<dyn ExternalLayerSource>>,
}

impl GpuFrameProvider {
    /// Creates a new `GpuFrameProvider` owning a fresh `GpuCompositor`.
    pub fn new(document: Document) -> Result<Self, RenderError> {
        let compositor = GpuCompositor::new()?;
        Ok(Self {
            document,
            compositor: Mutex::new(compositor),
            external: None,
        })
    }

    /// Creates a `GpuFrameProvider` wrapping an existing `GpuCompositor` (sharing its GPU caches).
    pub fn with_compositor(document: Document, compositor: GpuCompositor) -> Self {
        Self {
            document,
            compositor: Mutex::new(compositor),
            external: None,
        }
    }

    /// Attaches an external layer source (images, decoded video frames, Three.js / Rive scripts).
    pub fn with_external(mut self, external: Arc<dyn ExternalLayerSource>) -> Self {
        self.external = Some(external);
        self
    }

    /// Replaces the document evaluated by subsequent quality frames.
    pub fn set_document(&mut self, document: Document) {
        self.document = document;
    }

    /// Accesses the underlying document.
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Runs a closure with exclusive access to the inner `GpuCompositor` (e.g. to register LUTs/fonts).
    pub fn with_compositor_mut<R>(
        &self,
        f: impl FnOnce(&mut GpuCompositor) -> R,
    ) -> Result<R, QualityError> {
        let mut guard = self
            .compositor
            .lock()
            .map_err(|_| QualityError::Render("compositor mutex poisoned".to_string()))?;
        Ok(f(&mut guard))
    }
}

impl FrameProvider for GpuFrameProvider {
    fn render_rgba(
        &self,
        scene_id: &str,
        time: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrame, QualityError> {
        let req = RenderFrameRequest {
            width,
            height,
            ..RenderFrameRequest::default()
        };
        self.render_rgba_with_options(scene_id, time, &req)
    }

    fn render_rgba_with_options(
        &self,
        scene_id: &str,
        time: f64,
        req: &RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        let w = req.width.max(1);
        let h = req.height.max(1);
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            design: false,
            include_finish: true,
            no_grain: req.no_grain,
            hide: req.hide.clone(),
            solo: req.solo.clone(),
            background_override: req.background.clone(),
            skip_effects: req.skip_effects.clone(),
            blank_text: req.blank_text.clone(),
            show_cut: req.show_cut.clone(),
            ..RenderFrameOptions::default()
        };

        let mut comp = self
            .compositor
            .lock()
            .map_err(|_| QualityError::Render("compositor mutex poisoned".to_string()))?;

        let pixels = comp
            .render_frame_rgba(
                &self.document,
                scene_id,
                time,
                &opts,
                self.external.as_deref(),
            )
            .map_err(|e| match e {
                RenderError::Program {
                    layer,
                    effect,
                    message,
                    ..
                } => QualityError::Program {
                    layer,
                    effect,
                    message,
                },
                e => QualityError::Render(format!("gpu render failed: {e}")),
            })?;

        Ok(RgbaFrame {
            width: w,
            height: h,
            pixels,
            cover: None,
            script_issues: Vec::new(),
        })
    }

    fn program_times(&self) -> Vec<ProgramTime> {
        let Ok(comp) = self.compositor.lock() else {
            return Vec::new();
        };
        let times = comp.program_times().iter().map(|t| ProgramTime {
            effect: t.effect.clone(),
            step_ms: t.step_ms,
            draw_ms: t.draw_ms,
        });
        times.collect()
    }
}
