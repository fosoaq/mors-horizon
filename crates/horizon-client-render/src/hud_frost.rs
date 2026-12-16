//! Frosted glass behind HUD plates (`HudBatch::frost`): the frame drawn so far is blurred once
//! (the menu blur's passes, at half size) and copied back inside each plate's rounded rectangle,
//! its edge smoothed, before the HUD is drawn over it.
use crate::{hud::Frost, menu_blur::MenuBlur};

/// The blur's radius in screen pixels.
const RADIUS: f32 = 14.0;
/// Plates past this many in one frame stay sharp.
const MOST: usize = 128;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    /// `x0, y0, x1, y1` in screen pixels.
    rect: [f32; 4],
    /// Corner radius, alpha, the frame's width and height.
    params: [f32; 4],
}

pub struct HudFrost {
    blur: MenuBlur,
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    instances: wgpu::Buffer,
    /// The blurred frame and the size it was made for.
    blurred: Option<([u32; 2], wgpu::TextureView)>,
}

impl HudFrost {
    /// `format` is the frame's non-sRGB view, as the menu blur's.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("HUD frost"),
            source: wgpu::ShaderSource::Wgsl(include_str!("hud_frost.wgsl").into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("HUD frost bindings"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("HUD frost"),
            bind_group_layouts: &[Some(&layout)],
            ..Default::default()
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("HUD frost"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
                })],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::COLOR,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("HUD frost plates"),
            size: (MOST * std::mem::size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            // Half size whatever the adapter: it is drawn every frame.
            blur: MenuBlur::new(device, format, true),
            format,
            pipeline,
            layout,
            instances,
            blurred: None,
        }
    }

    /// Blur `frame` and lay the result over `target`, its non-sRGB view, inside each of `plates`
    /// (GUI px, `scale` screen pixels each).
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        frame: &wgpu::Texture,
        target: &wgpu::TextureView,
        size: [u32; 2],
        plates: &[Frost],
        scale: f32,
    ) {
        if size.contains(&0) || !self.blur.ready(device, size) {
            return;
        }
        let instances: Vec<Instance> = plates
            .iter()
            .filter(|p| p.alpha > 0.0 && p.rect[2] > 0.0 && p.rect[3] > 0.0)
            .take(MOST)
            .map(|p| {
                let [x, y, w, h] = p.rect.map(|v| v * scale);
                Instance {
                    rect: [x, y, x + w, y + h],
                    params: [
                        (p.radius * scale).min(w / 2.0).min(h / 2.0).max(0.0),
                        p.alpha.min(1.0),
                        size[0] as f32,
                        size[1] as f32,
                    ],
                }
            })
            .collect();
        if instances.is_empty() {
            return;
        }
        if self.blurred.as_ref().is_none_or(|(made, _)| *made != size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("HUD frost picture"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            self.blurred = Some((size, texture.create_view(&Default::default())));
        }
        let Some((_, blurred)) = &self.blurred else {
            return;
        };
        let copy = self.blur.source(device, size).0;
        encoder.copy_texture_to_texture(
            frame.as_image_copy(),
            copy.as_image_copy(),
            wgpu::Extent3d {
                width: size[0],
                height: size[1],
                depth_or_array_layers: 1,
            },
        );
        self.blur
            .blur(device, queue, encoder, blurred, size, RADIUS, None);
        queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&instances));
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("HUD frost"),
            layout: &self.layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(blurred),
            }],
        });
        let attachments = [Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            },
        })];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("HUD frost"),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..6, 0..instances.len() as u32);
    }
}
