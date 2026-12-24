use std::sync::OnceLock;

mod scene;
mod shader;
mod textures;

pub use scene::{SceneState, render_scene};
pub use shader::{ShaderSpec, ShaderState, render_shader};

#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub(crate) struct Gpu {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) shaders: OnceLock<shader::Pipelines>,
    pub(crate) scene: OnceLock<scene::Pipelines>,
    pub(crate) textures: textures::Textures,
}

pub(crate) fn gpu() -> Option<&'static Gpu> {
    device().as_ref().ok()
}

fn device() -> &'static Result<Gpu, String> {
    static GPU: OnceLock<Result<Gpu, String>> = OnceLock::new();
    GPU.get_or_init(|| {
        pollster::block_on(Gpu::new())
            .inspect_err(|error| tracing::warn!(%error, "visual GPU unavailable"))
    })
}

pub(crate) fn guarded<T>(device: &wgpu::Device, f: impl FnOnce() -> T) -> Result<T, String> {
    let scopes = [
        wgpu::ErrorFilter::OutOfMemory,
        wgpu::ErrorFilter::Internal,
        wgpu::ErrorFilter::Validation,
    ]
    .map(|filter| device.push_error_scope(filter));
    let out = f();
    let mut error = None;
    for scope in scopes.into_iter().rev() {
        if let Some(e) = pollster::block_on(scope.pop()) {
            error.get_or_insert_with(|| e.to_string());
        }
    }
    match error {
        Some(error) => Err(error),
        None => Ok(out),
    }
}

pub fn unavailable_reason() -> Option<String> {
    device().as_ref().err().cloned()
}

pub fn available() -> bool {
    gpu().is_some()
}

pub(crate) const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub(crate) const MAX_TARGET_DIM: u32 = 8192;
pub(crate) const MAX_TARGET_PIXELS: u64 = 16 * 1024 * 1024;

pub(crate) fn clamp_target_size(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let limit = max_dim.clamp(1, MAX_TARGET_DIM);
    let mut w = width.clamp(1, limit);
    let mut h = height.clamp(1, limit);
    let pixels = u64::from(w) * u64::from(h);
    if pixels > MAX_TARGET_PIXELS {
        let scale = (MAX_TARGET_PIXELS as f64 / pixels as f64).sqrt();
        w = ((f64::from(w) * scale).floor() as u32).clamp(1, limit);
        h = ((f64::from(h) * scale).floor() as u32).clamp(1, limit);
        while u64::from(w) * u64::from(h) > MAX_TARGET_PIXELS {
            if w >= h && w > 1 {
                w -= 1;
            } else if h > 1 {
                h -= 1;
            } else {
                break;
            }
        }
    }
    (w, h)
}

pub(crate) fn readback_layout(width: u32, height: u32) -> Option<(u32, u64, usize)> {
    let align = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let unaligned_row = u64::from(width).checked_mul(4)?;
    let row_u64 = unaligned_row.checked_next_multiple_of(align)?;
    let row = u32::try_from(row_u64).ok()?;
    let buffer_size = row_u64.checked_mul(u64::from(height))?;
    let frame_bytes_u64 = unaligned_row.checked_mul(u64::from(height))?;
    let frame_bytes = usize::try_from(frame_bytes_u64).ok()?;
    usize::try_from(buffer_size).ok()?;
    Some((row, buffer_size, frame_bytes))
}

pub(crate) const EDGE_FADE: &str = r#"
fn edge_ease(d: f32, width: f32) -> f32 {
    let t = clamp(d / width, 0.0, 1.0);
    return t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
}

fn edge_fade(pixel: vec2<f32>, size: vec2<f32>) -> f32 {
    let width = max(0.15 * min(size.x, size.y), 1.0);
    let d = min(pixel, size - pixel);
    return edge_ease(d.x, width) * edge_ease(d.y, width);
}
"#;

impl Gpu {
    async fn new() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            flags: wgpu::InstanceFlags::default(),
            backend_options: wgpu::BackendOptions::default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: None,
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                force_fallback_adapter: false,
                compatible_surface: None,
            })
            .await
            .map_err(|e| e.to_string())?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("cielon visuals"),
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await
            .map_err(|e| e.to_string())?;
        device.on_uncaptured_error(std::sync::Arc::new(|error| {
            tracing::warn!(%error, "visual GPU error");
        }));
        Ok(Self {
            device,
            queue,
            shaders: OnceLock::new(),
            scene: OnceLock::new(),
            textures: Default::default(),
        })
    }

    pub(crate) fn read_back(
        &self,
        mut encoder: wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        staging: &mut Option<wgpu::Buffer>,
    ) -> Frame {
        let (width, height) = (texture.width(), texture.height());
        let Some((row, size, frame_bytes)) = readback_layout(width, height) else {
            tracing::warn!(width, height, "visual readback dimensions overflow layout");
            return Frame {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            };
        };
        if size > self.device.limits().max_buffer_size {
            tracing::warn!(
                width,
                height,
                size,
                "visual readback exceeds device max_buffer_size"
            );
            return Frame {
                width: 0,
                height: 0,
                bgra: Vec::new(),
            };
        }
        if staging.as_ref().is_none_or(|b| b.size() != size) {
            *staging = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("visual readback"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }));
        }
        let buffer = staging.as_ref().expect("made above");
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let mut bgra = vec![0u8; frame_bytes];
        if let Ok(Ok(())) = rx.recv() {
            let mapped = buffer.slice(..).get_mapped_range();
            let row_bytes = row as usize;
            let dst_row_bytes = (width as usize) * 4;
            for y in 0..height as usize {
                let src_start = y * row_bytes;
                let dst_start = y * dst_row_bytes;
                let src = &mapped[src_start..src_start + dst_row_bytes];
                let dst = &mut bgra[dst_start..dst_start + dst_row_bytes];
                for (d, s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = s[3];
                }
            }
            drop(mapped);
            buffer.unmap();
        }
        Frame {
            width,
            height,
            bgra,
        }
    }

    pub(crate) fn target(&self, width: u32, height: u32, label: &str) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }
}

#[cfg(test)]
pub(crate) fn dump_ppm(frame: &Frame, path: &str) {
    let mut out = format!("P6\n{} {}\n255\n", frame.width, frame.height).into_bytes();
    for p in frame.bgra.chunks_exact(4) {
        let a = f32::from(p[3]) / 255.0;
        for ch in [p[2], p[1], p[0]] {
            out.push((f32::from(ch) * a + 60.0 * (1.0 - a)) as u8);
        }
    }
    let _ = std::fs::write(path, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_target_size_enforces_device_limit_and_pixel_budget() {
        assert_eq!(clamp_target_size(1440, 720, 8192), (1440, 720));
        assert_eq!(clamp_target_size(0, 0, 8192), (1, 1));
        assert_eq!(clamp_target_size(8192, 8192, 2048), (2048, 2048));
        let (w, h) = clamp_target_size(8192, 8192, 8192);
        assert!(u64::from(w) * u64::from(h) <= MAX_TARGET_PIXELS);
        assert_eq!((w, h), (4096, 4096));
        let (w2, h2) = clamp_target_size(u32::MAX, u32::MAX, 16384);
        assert!(w2 <= MAX_TARGET_DIM && h2 <= MAX_TARGET_DIM);
        assert!(u64::from(w2) * u64::from(h2) <= MAX_TARGET_PIXELS);
    }

    #[test]
    fn readback_layout_uses_checked_u64_arithmetic_without_u32_overflow() {
        assert_eq!(readback_layout(1, 1), Some((256, 256, 4)));
        assert_eq!(readback_layout(64, 32), Some((256, 8192, 8192)));
        // 16384 * 4 = 65536 bytes/row; 65536 * 65536 = 2^32 (overflowed u32 previously).
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            readback_layout(16384, 65536),
            Some((65536, 1u64 << 32, 1usize << 32))
        );
        assert_eq!(readback_layout(u32::MAX, u32::MAX), None);
    }
}
