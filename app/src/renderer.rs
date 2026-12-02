use eframe::egui_wgpu::{self, wgpu};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pos: [f32; 3],
    pub color: u32,
    /// Point flags (synthetic, key-point, withheld, overlap), for the exclude filter.
    flags: u32,
}

impl Vertex {
    /// The top byte of `color` carries the class number, so the shader can hide classes.
    pub fn new(pos: [f32; 3], rgb: [u8; 3], class: u8, flags: u8) -> Self {
        Self { pos, color: Self::pack(rgb, class), flags: flags as u32 }
    }

    /// Set an extra flag bit (used for "outside the area box" in the profile).
    pub fn flagged(mut self, bit: u32) -> Self {
        self.flags |= bit;
        self
    }

    pub fn pack(rgb: [u8; 3], class: u8) -> u32 {
        rgb[0] as u32 | (rgb[1] as u32) << 8 | (rgb[2] as u32) << 16 | (class as u32) << 24
    }
}

pub struct PointRenderer {
    pipeline: wgpu::RenderPipeline,
    uniforms: Vec<wgpu::Buffer>,
    bind_groups: Vec<wgpu::BindGroup>,
    /// Vertex chunks, each under the device max buffer size.
    chunks: Vec<(wgpu::Buffer, u32)>,
    profile: Vec<(wgpu::Buffer, u32)>,
}

const SHADER: &str = r#"
struct U { mvp: mat4x4<f32>, viewport: vec2<f32>, size: f32, pad: f32, visible: array<vec4<u32>, 2>, exclude: vec4<u32>, area_ctl: vec4<f32>, area: array<vec4<f32>, 16> };
@group(0) @binding(0) var<uniform> u: U;

struct VOut { @builtin(position) pos: vec4<f32>, @location(0) color: vec4<f32> };
fn poly_vertex(i: u32) -> vec2<f32> {
    let v = u.area[i >> 1u];
    if (i & 1u) == 0u { return v.xy; }
    return v.zw;
}

// Even-odd test of a point against the area polygon.
fn in_area(p: vec2<f32>) -> bool {
    let n = u32(u.area_ctl.x);
    var inside = false;
    var j = n - 1u;
    for (var i = 0u; i < n; i = i + 1u) {
        let vi = poly_vertex(i);
        let vj = poly_vertex(j);
        if ((vi.y > p.y) != (vj.y > p.y)) && (p.x < (vj.x - vi.x) * (p.y - vi.y) / (vj.y - vi.y) + vi.x) {
            inside = !inside;
        }
        j = i;
    }
    return inside;
}


@vertex
fn vs(@builtin(vertex_index) vi: u32, @location(0) pos: vec3<f32>, @location(1) color: u32, @location(2) flags: u32) -> VOut {
    // Expand each point into a square of `size` pixels (triangle strip).
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 2.0 - 1.0;
    var o: VOut;
    // Hidden classes are moved outside the clip volume.
    let cls = color >> 24u;
    let word = cls >> 5u;
    let bits = u.visible[word >> 2u][word & 3u];
    let in_box = pos.z >= u.area_ctl.y && pos.z <= u.area_ctl.z && in_area(pos.xy);
    let outside_crop = (u.area_ctl.w > 0.5 && u.area_ctl.w < 1.5 && !in_box) || (u.area_ctl.w > 1.5 && in_box);
    if ((bits >> (cls & 31u)) & 1u) == 0u || (flags & u.exclude.x) != 0u || outside_crop {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        o.color = vec4<f32>(0.0);
        return o;
    }
    let p = u.mvp * vec4<f32>(pos, 1.0);
    o.pos = vec4<f32>(p.xy + corner * (u.size / u.viewport) * p.w, p.zw);
    o.color = vec4<f32>(unpack4x8unorm(color & 0x00FFFFFFu).rgb, 1.0);
    return o;
}

@fragment
fn fs(i: VOut) -> @location(0) vec4<f32> { return i.color; }
"#;

impl PointRenderer {
    /// Views drawn in the same frame each need their own uniform slot: 3D, Plan, Profile.
    pub const SLOTS: usize = 3;

    pub fn new(state: &egui_wgpu::RenderState) -> Self {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("points"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        // One uniform buffer per view slot, so several views can be drawn in one frame.
        let uniforms: Vec<wgpu::Buffer> = (0..Self::SLOTS)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("mvp"),
                    size: 400,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind_groups: Vec<wgpu::BindGroup> = uniforms
            .iter()
            .map(|u| {
                device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &bgl,
                    entries: &[wgpu::BindGroupEntry { binding: 0, resource: u.as_entire_binding() }],
                })
            })
            .collect();
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("points"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<Vertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Uint32],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(state.target_format.into())],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { pipeline, uniforms, bind_groups, chunks: Vec::new(), profile: Vec::new() }
    }

    /// 4M vertices * 16 B = 64 MB per chunk, well under the 256 MB default limit.
    pub const CHUNK: usize = 4_000_000;

    fn make_chunks(device: &wgpu::Device, vertices: &[Vertex]) -> Vec<(wgpu::Buffer, u32)> {
        vertices
            .chunks(Self::CHUNK)
            .map(|c| {
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("points"),
                    contents: bytemuck::cast_slice(c),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
                (buf, c.len() as u32)
            })
            .collect()
    }

    pub fn set_points(&mut self, device: &wgpu::Device, vertices: &[Vertex]) {
        self.chunks = Self::make_chunks(device, vertices);
    }

    /// Vertices for the profile view (x = distance along section, y = lateral offset, z = elevation).
    pub fn set_profile(&mut self, device: &wgpu::Device, vertices: &[Vertex]) {
        self.profile = Self::make_chunks(device, vertices);
    }

    /// Replace the vertices of one chunk (used when many points change at once).
    pub fn rewrite_chunk(&self, queue: &wgpu::Queue, chunk: usize, vertices: &[Vertex]) {
        if let Some((buf, count)) = self.chunks.get(chunk) {
            if vertices.len() == *count as usize {
                queue.write_buffer(buf, 0, bytemuck::cast_slice(vertices));
            }
        }
    }

    /// Change the color of one scene point in place.
    pub fn recolor(&self, queue: &wgpu::Queue, index: usize, rgb: [u8; 3], class: u8) {
        let (chunk, off) = (index / Self::CHUNK, index % Self::CHUNK);
        if let Some((buf, _)) = self.chunks.get(chunk) {
            let color = Vertex::pack(rgb, class);
            queue.write_buffer(buf, (off * std::mem::size_of::<Vertex>() + 12) as u64, &color.to_le_bytes());
        }
    }
}

#[derive(Clone, Copy)]
pub enum Layer {
    Scene,
    Profile,
}

pub struct PointCallback {
    pub mvp: [[f32; 4]; 4],
    pub layer: Layer,
    /// Which uniform slot to use (one per view).
    pub slot: usize,
    /// Point size in egui points.
    pub point_size: f32,
    /// Viewport size in egui points.
    pub viewport: [f32; 2],
    /// Bit `c` set means class `c` is drawn.
    pub visible: [u32; 8],
    /// Points with any of these flag bits are not drawn.
    pub exclude: u32,
    /// Show only points inside this polygon and elevation range.
    pub crop: CropUniform,
}

impl egui_wgpu::CallbackTrait for PointCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let r: &PointRenderer = resources.get().unwrap();
        let ppp = screen.pixels_per_point;
        let mut data = [0.0f32; 20];
        for (c, col) in self.mvp.iter().enumerate() {
            data[c * 4..c * 4 + 4].copy_from_slice(col);
        }
        data[16] = (self.viewport[0] * ppp).max(1.0);
        data[17] = (self.viewport[1] * ppp).max(1.0);
        data[18] = self.point_size * ppp;
        queue.write_buffer(&r.uniforms[self.slot], 0, bytemuck::cast_slice(&data));
        queue.write_buffer(&r.uniforms[self.slot], 80, bytemuck::cast_slice(&self.visible));
        queue.write_buffer(&r.uniforms[self.slot], 112, bytemuck::cast_slice(&[self.exclude, 0, 0, 0]));
        queue.write_buffer(&r.uniforms[self.slot], 128, bytemuck::cast_slice(&self.crop.to_floats()));
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let r: &PointRenderer = resources.get().unwrap();
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &r.bind_groups[self.slot], &[]);
        let chunks = match self.layer {
            Layer::Scene => &r.chunks,
            Layer::Profile => &r.profile,
        };
        for (buf, count) in chunks {
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..4, 0..*count);
        }
    }
}

use eframe::egui;

/// Most corners the area polygon may have.
pub const MAX_CROP_VERTICES: usize = 32;

/// The crop area as the shader sees it: a polygon (relative xy) and an elevation range.
#[derive(Clone, Copy)]
pub struct CropUniform {
    pub count: u32,
    pub zmin: f32,
    pub zmax: f32,
    pub verts: [[f32; 2]; MAX_CROP_VERTICES],
    /// Hide the points inside the area instead of the ones outside.
    pub invert: bool,
}

impl CropUniform {
    /// No crop: every point is drawn.
    pub fn none() -> Self {
        Self { count: 0, zmin: 0.0, zmax: 0.0, verts: [[0.0; 2]; MAX_CROP_VERTICES], invert: false }
    }

    pub fn new(poly: &[[f32; 2]], zmin: f32, zmax: f32) -> Self {
        let mut c = Self::none();
        let n = poly.len().min(MAX_CROP_VERTICES);
        c.verts[..n].copy_from_slice(&poly[..n]);
        c.count = if n >= 3 { n as u32 } else { 0 };
        c.zmin = zmin;
        c.zmax = zmax;
        c
    }

    /// `area_ctl` (count, zmin, zmax, enabled) followed by the polygon vertices.
    fn to_floats(self) -> [f32; 4 + 2 * MAX_CROP_VERTICES] {
        let mut out = [0.0f32; 4 + 2 * MAX_CROP_VERTICES];
        out[0] = self.count as f32;
        out[1] = self.zmin;
        out[2] = self.zmax;
        // 1: show only inside, 2: show only outside, 0: no area.
        out[3] = if self.count < 3 { 0.0 } else if self.invert { 2.0 } else { 1.0 };
        for (i, v) in self.verts.iter().enumerate() {
            out[4 + 2 * i] = v[0];
            out[5 + 2 * i] = v[1];
        }
        out
    }
}
