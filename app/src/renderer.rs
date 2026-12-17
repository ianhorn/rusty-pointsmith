use eframe::egui_wgpu::{self, wgpu};
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Vertex {
    pos: [f32; 3],
    pub color: u32,
    /// Low byte: point flags (synthetic, key-point, withheld, overlap, outside-box) for the exclude
    /// filter. The next three bytes: the file's own red, green and blue.
    flags: u32,
    /// Return intensity as a gray level, 0..=255.
    gray: u32,
}

impl Vertex {
    /// `color` is the class color; its top byte carries the class number, so the shader can hide
    /// classes. `file_rgb` is the point's own color, shown when coloring by RGB.
    pub fn new(
        pos: [f32; 3],
        color: [u8; 3],
        class: u8,
        flags: u8,
        file_rgb: [u8; 3],
        gray: u8,
    ) -> Self {
        let rgb = file_rgb[0] as u32 | (file_rgb[1] as u32) << 8 | (file_rgb[2] as u32) << 16;
        Self {
            pos,
            color: Self::pack(color, class),
            flags: flags as u32 | rgb << 8,
            gray: gray as u32,
        }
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
    edl: Edl,
}

/// Eye-dome lighting: the 3D view is drawn into an off-screen image first, then this pass
/// darkens each pixel by how much nearer its neighbors are, and draws the result in place.
struct Edl {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    /// One uniform buffer per view slot.
    uniforms: Vec<wgpu::Buffer>,
    /// The off-screen image of each view slot while EDL is on for it.
    targets: Vec<Option<EdlTarget>>,
    /// Color format of the screen, which the off-screen image shares.
    format: wgpu::TextureFormat,
}

struct EdlTarget {
    size: [u32; 2],
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

const EDL_SHADER: &str = r#"
struct E { size: vec2<f32>, near: f32, far: f32, strength: f32, radius: f32, pad: vec2<f32> };
@group(0) @binding(0) var<uniform> e: E;
@group(0) @binding(1) var color_tex: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;

struct V { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32> };

@vertex
fn vs(@builtin(vertex_index) i: u32) -> V {
    // One big triangle covering the view.
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var o: V;
    o.pos = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

// Distance from the camera for a depth-buffer value.
fn lin(d: f32) -> f32 { return e.near * e.far / (e.far - d * (e.far - e.near)); }

fn depth_at(p: vec2<i32>) -> f32 {
    let q = clamp(p, vec2<i32>(0), vec2<i32>(e.size) - vec2<i32>(1));
    return textureLoad(depth_tex, q, 0);
}

struct F { @location(0) color: vec4<f32>, @builtin(frag_depth) depth: f32 };

@fragment
fn fs(i: V) -> F {
    let p = vec2<i32>(min(i.uv * e.size, e.size - vec2<f32>(1.0)));
    let d = depth_at(p);
    // Nothing was drawn here: leave whatever is underneath.
    if d >= 1.0 { discard; }
    let z = log2(lin(d));
    let r = e.radius;
    var sum = 0.0;
    for (var k = 0u; k < 8u; k = k + 1u) {
        let a = f32(k) * 0.7853982;
        let n = depth_at(p + vec2<i32>(round(vec2<f32>(cos(a), sin(a)) * r)));
        // Only neighbors that are drawn and nearer than this pixel darken it.
        if n < 1.0 { sum = sum + max(0.0, z - log2(lin(n))); }
    }
    let shade = exp(-sum * 300.0 * e.strength);
    var o: F;
    o.color = vec4<f32>(textureLoad(color_tex, p, 0).rgb * shade, 1.0);
    o.depth = d;
    return o;
}
"#;

const SHADER: &str = r#"
struct U { mvp: mat4x4<f32>, viewport: vec2<f32>, size: f32, mode: f32, visible: array<vec4<u32>, 2>, exclude: vec4<u32>, area_ctl: vec4<f32>, area: array<vec4<f32>, 16> };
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
fn vs(@builtin(vertex_index) vi: u32, @location(0) pos: vec3<f32>, @location(1) color: u32, @location(2) flags: u32, @location(3) gray: u32) -> VOut {
    // Expand each point into a square of `size` pixels (triangle strip).
    let corner = vec2<f32>(f32(vi & 1u), f32(vi >> 1u)) * 2.0 - 1.0;
    var o: VOut;
    // Hidden classes are moved outside the clip volume.
    let cls = color >> 24u;
    let word = cls >> 5u;
    let bits = u.visible[word >> 2u][word & 3u];
    let in_box = pos.z >= u.area_ctl.y && pos.z <= u.area_ctl.z && in_area(pos.xy);
    let outside_crop = (u.area_ctl.w > 0.5 && u.area_ctl.w < 1.5 && !in_box) || (u.area_ctl.w > 1.5 && in_box);
    if ((bits >> (cls & 31u)) & 1u) == 0u || ((flags & 0xFFu) & u.exclude.x) != 0u || outside_crop {
        o.pos = vec4<f32>(2.0, 2.0, 2.0, 1.0);
        o.color = vec4<f32>(0.0);
        return o;
    }
    let p = u.mvp * vec4<f32>(pos, 1.0);
    o.pos = vec4<f32>(p.xy + corner * (u.size / u.viewport) * p.w, p.zw);
    // mode 1: the file's own color; 2: intensity; otherwise the class color.
    var packed = color & 0x00FFFFFFu;
    if u.mode > 1.5 {
        packed = gray * 0x010101u;
    } else if u.mode > 0.5 {
        packed = flags >> 8u;
    }
    o.color = vec4<f32>(unpack4x8unorm(packed).rgb, 1.0);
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
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: u.as_entire_binding(),
                    }],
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
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Uint32, 2 => Uint32, 3 => Uint32],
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
        let edl = Edl::new(device, state.target_format);
        Self {
            pipeline,
            uniforms,
            bind_groups,
            chunks: Vec::new(),
            profile: Vec::new(),
            edl,
        }
    }

    /// 4M vertices * 20 B = 80 MB per chunk, well under the 256 MB default limit.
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
        if let Some((buf, count)) = self.chunks.get(chunk)
            && vertices.len() == *count as usize
        {
            queue.write_buffer(buf, 0, bytemuck::cast_slice(vertices));
        }
    }

    /// Change the color of one scene point in place.
    pub fn recolor(&self, queue: &wgpu::Queue, index: usize, rgb: [u8; 3], class: u8) {
        let (chunk, off) = (index / Self::CHUNK, index % Self::CHUNK);
        if let Some((buf, _)) = self.chunks.get(chunk) {
            let color = Vertex::pack(rgb, class);
            queue.write_buffer(
                buf,
                (off * std::mem::size_of::<Vertex>() + 12) as u64,
                &color.to_le_bytes(),
            );
        }
    }
}

impl Edl {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("edl"),
            source: wgpu::ShaderSource::Wgsl(EDL_SHADER.into()),
        });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::VERTEX,
            ty,
            count: None,
        };
        let texture = |sample_type| wgpu::BindingType::Texture {
            sample_type,
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edl"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
                entry(
                    1,
                    texture(wgpu::TextureSampleType::Float { filterable: false }),
                ),
                entry(2, texture(wgpu::TextureSampleType::Depth)),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("edl"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(target_format.into())],
            }),
            primitive: wgpu::PrimitiveState::default(),
            // The result keeps the points' own depth, so imagery still sorts against them.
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
        let uniforms = (0..PointRenderer::SLOTS)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("edl"),
                    size: 32,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        Self {
            pipeline,
            layout,
            uniforms,
            targets: (0..PointRenderer::SLOTS).map(|_| None).collect(),
            format: target_format,
        }
    }

    /// The off-screen image for `slot`, made again when the view changes size.
    fn target(&mut self, device: &wgpu::Device, slot: usize, size: [u32; 2]) -> &EdlTarget {
        if self.targets[slot].as_ref().is_none_or(|t| t.size != size) {
            let make = |format, label| {
                device
                    .create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0],
                            height: size[1],
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING,
                        view_formats: &[],
                    })
                    .create_view(&Default::default())
            };
            let color = make(self.format, "edl color");
            let depth = make(wgpu::TextureFormat::Depth32Float, "edl depth");
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("edl"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.uniforms[slot].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&color),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&depth),
                    },
                ],
            });
            self.targets[slot] = Some(EdlTarget {
                size,
                color,
                depth,
                bind_group,
            });
        }
        self.targets[slot].as_ref().unwrap()
    }
}

/// Eye-dome lighting settings for one 3D view.
#[derive(Clone, Copy)]
pub struct EdlParams {
    /// How dark the shading gets; larger is stronger.
    pub strength: f32,
    /// Near and far clip distances of the view, to turn depths back into distances.
    pub near: f32,
    pub far: f32,
}

/// In the order of the shader's `mode`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ColorBy {
    Class,
    Rgb,
    Intensity,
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
    /// What the points are colored by.
    pub color_by: ColorBy,
    /// Eye-dome lighting, for the 3D view.
    pub edl: Option<EdlParams>,
}

impl egui_wgpu::CallbackTrait for PointCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let r: &mut PointRenderer = resources.get_mut().unwrap();
        let ppp = screen.pixels_per_point;
        let mut data = [0.0f32; 20];
        for (c, col) in self.mvp.iter().enumerate() {
            data[c * 4..c * 4 + 4].copy_from_slice(col);
        }
        data[16] = (self.viewport[0] * ppp).max(1.0);
        data[17] = (self.viewport[1] * ppp).max(1.0);
        data[18] = self.point_size * ppp;
        data[19] = self.color_by as u32 as f32;
        queue.write_buffer(&r.uniforms[self.slot], 0, bytemuck::cast_slice(&data));
        queue.write_buffer(
            &r.uniforms[self.slot],
            80,
            bytemuck::cast_slice(&self.visible),
        );
        queue.write_buffer(
            &r.uniforms[self.slot],
            112,
            bytemuck::cast_slice(&[self.exclude, 0, 0, 0]),
        );
        queue.write_buffer(
            &r.uniforms[self.slot],
            128,
            bytemuck::cast_slice(&self.crop.to_floats()),
        );

        let Some(edl) = self.edl.filter(|_| matches!(self.layer, Layer::Scene)) else {
            // Without EDL the points are drawn straight onto the screen; free the off-screen image.
            r.edl.targets[self.slot] = None;
            return Vec::new();
        };
        // Draw the points into an off-screen image, whose depth the EDL pass reads in `paint`.
        let size = [
            data[16].round().max(1.0) as u32,
            data[17].round().max(1.0) as u32,
        ];
        queue.write_buffer(
            &r.edl.uniforms[self.slot],
            0,
            bytemuck::cast_slice(&[
                size[0] as f32,
                size[1] as f32,
                edl.near,
                edl.far,
                edl.strength,
                ppp.max(1.0),
                0.0,
                0.0,
            ]),
        );
        r.edl.target(device, self.slot, size);
        let target = r.edl.targets[self.slot].as_ref().unwrap();
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("edl points"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &target.color,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &target.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&r.pipeline);
        pass.set_bind_group(0, &r.bind_groups[self.slot], &[]);
        for (buf, count) in &r.chunks {
            pass.set_vertex_buffer(0, buf.slice(..));
            pass.draw(0..4, 0..*count);
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let r: &PointRenderer = resources.get().unwrap();
        if self.edl.is_some()
            && matches!(self.layer, Layer::Scene)
            && let Some(target) = &r.edl.targets[self.slot]
        {
            pass.set_pipeline(&r.edl.pipeline);
            pass.set_bind_group(0, &target.bind_group, &[]);
            pass.draw(0..3, 0..1);
            return;
        }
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
        Self {
            count: 0,
            zmin: 0.0,
            zmax: 0.0,
            verts: [[0.0; 2]; MAX_CROP_VERTICES],
            invert: false,
        }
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
        out[3] = if self.count < 3 {
            0.0
        } else if self.invert {
            2.0
        } else {
            1.0
        };
        for (i, v) in self.verts.iter().enumerate() {
            out[4 + 2 * i] = v[0];
            out[5 + 2 * i] = v[1];
        }
        out
    }
}
