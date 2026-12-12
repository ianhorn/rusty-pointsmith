//! Imagery: a textured mesh drawn behind (plan) or under (3D) the points.

use eframe::egui;
use eframe::egui_wgpu::{self, wgpu};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ImageVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
}

/// Triangles with texture coordinates.
pub struct ImageMesh {
    pub vertices: Vec<ImageVertex>,
    pub indices: Vec<u32>,
}

impl ImageMesh {
    /// A flat rectangle at elevation `z` covering `min..max` (relative xy).
    /// Texture row 0 is the north (max y) edge.
    pub fn quad(min: [f32; 2], max: [f32; 2], z: f32) -> Self {
        let v = |x: f32, y: f32, u: f32, w: f32| ImageVertex {
            pos: [x, y, z],
            uv: [u, w],
        };
        Self {
            vertices: vec![
                v(min[0], min[1], 0.0, 1.0),
                v(max[0], min[1], 1.0, 1.0),
                v(min[0], max[1], 0.0, 0.0),
                v(max[0], max[1], 1.0, 0.0),
            ],
            indices: vec![0, 1, 2, 2, 1, 3],
        }
    }
}

struct GpuMesh {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    index_count: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ImageUse {
    /// Under the points in the plan view.
    Plan,
    /// In the 3D view.
    Scene,
}

pub struct ImageRenderer {
    pipeline: wgpu::RenderPipeline,
    pipeline_top: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    bind_group: Option<wgpu::BindGroup>,
    plan: Option<GpuMesh>,
    scene: Option<GpuMesh>,
}

const IMAGE_SHADER: &str = r#"
struct U { mvp: mat4x4<f32>, params: vec4<f32> };
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct VOut { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs(@location(0) pos: vec3<f32>, @location(1) uv: vec2<f32>) -> VOut {
    var o: VOut;
    o.pos = u.mvp * vec4<f32>(pos, 1.0);
    o.uv = uv;
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> {
    let c = textureSample(tex, samp, i.uv);
    // Transparent pixels (nodata, or outside the image) stay transparent.
    return vec4<f32>(c.rgb * u.params.x, c.a * u.params.y);
}
"#;

impl ImageRenderer {
    pub fn new(state: &egui_wgpu::RenderState) -> Self {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("image"),
            source: wgpu::ShaderSource::Wgsl(IMAGE_SHADER.into()),
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("image uniform"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let make = |compare: wgpu::CompareFunction, write: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("image"),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<ImageVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: state.target_format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(write),
                    depth_compare: Some(compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipeline = make(wgpu::CompareFunction::LessEqual, true);
        // Drawn over the points regardless of depth, for blending imagery on top.
        let pipeline_top = make(wgpu::CompareFunction::Always, false);
        Self {
            pipeline,
            pipeline_top,
            bgl,
            sampler,
            uniform,
            bind_group: None,
            plan: None,
            scene: None,
        }
    }

    /// Largest image side this device can hold as a texture.
    pub fn max_texture_size(device: &wgpu::Device) -> u32 {
        device.limits().max_texture_dimension_2d
    }

    fn mesh(device: &wgpu::Device, m: &ImageMesh) -> GpuMesh {
        GpuMesh {
            vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("image vertices"),
                contents: bytemuck::cast_slice(&m.vertices),
                usage: wgpu::BufferUsages::VERTEX,
            }),
            indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("image indices"),
                contents: bytemuck::cast_slice(&m.indices),
                usage: wgpu::BufferUsages::INDEX,
            }),
            index_count: m.indices.len() as u32,
        }
    }

    /// Upload an RGBA8 image and the meshes it is drawn on.
    pub fn set_image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rgba: &[u8],
        size: [u32; 2],
        plan: &ImageMesh,
        scene: Option<&ImageMesh>,
    ) {
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("imagery"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.bind_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("imagery"),
            layout: &self.bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        }));
        self.plan = Some(Self::mesh(device, plan));
        self.scene = scene.map(|m| Self::mesh(device, m));
    }

    /// Replace the mesh used in the 3D view (keeps the texture).
    pub fn set_scene_mesh(&mut self, device: &wgpu::Device, mesh: &ImageMesh) {
        self.scene = Some(Self::mesh(device, mesh));
    }

    pub fn clear(&mut self) {
        self.bind_group = None;
        self.plan = None;
        self.scene = None;
    }
}

pub struct ImageCallback {
    pub mvp: [[f32; 4]; 4],
    pub which: ImageUse,
    pub opacity: f32,
    /// Draw over the points (blended) instead of behind them.
    pub on_top: bool,
    pub brightness: f32,
}

impl egui_wgpu::CallbackTrait for ImageCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let r: &ImageRenderer = resources.get().unwrap();
        let mut data = [0.0f32; 20];
        for (c, col) in self.mvp.iter().enumerate() {
            data[c * 4..c * 4 + 4].copy_from_slice(col);
        }
        data[16] = self.brightness;
        data[17] = self.opacity;
        queue.write_buffer(&r.uniform, 0, bytemuck::cast_slice(&data));
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let r: &ImageRenderer = resources.get().unwrap();
        let Some(bind_group) = &r.bind_group else {
            return;
        };
        let mesh = match self.which {
            ImageUse::Plan => &r.plan,
            ImageUse::Scene => &r.scene,
        };
        let Some(mesh) = mesh else { return };
        pass.set_pipeline(if self.on_top {
            &r.pipeline_top
        } else {
            &r.pipeline
        });
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_vertex_buffer(0, mesh.vertices.slice(..));
        pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
        pass.draw_indexed(0..mesh.index_count, 0, 0..1);
    }
}
