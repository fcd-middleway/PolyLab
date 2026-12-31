//! Rendering logic - frame rendering and draw calls
//!
//! Handles per-frame operations: acquiring textures, encoding commands, submitting to GPU.
//! WebGPU initialization is delegated to `webgpu_context`.

use wgpu;
use crate::constants;
use crate::webgpu_context::WebGpuContext;
use crate::mesh_gpu::{create_buffer, MeshGPU};
use crate::camera::Camera;
use crate::light::DirectionalLight;
use std::collections::HashMap;
use glam::{Vec3, Mat4};

// Desktop-specific imports
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

/// Render mode flags (can be combined)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderModeFlags {
    pub solid: bool,
    pub wireframe: bool,
    pub vertices: bool,
}

impl RenderModeFlags {
    /// Default mode: solid only
    pub fn solid_only() -> Self {
        Self {
            solid: true,
            wireframe: false,
            vertices: false,
        }
    }
    
    /// All modes enabled
    pub fn all() -> Self {
        Self {
            solid: true,
            wireframe: true,
            vertices: true,
        }
    }
}

/// A single mesh entry in the scene
struct MeshEntry {
    gpu_mesh: MeshGPU,
    cpu_mesh: polylab_core::Mesh,
    visible: bool,
    transform: Mat4,                    // Model transformation matrix
    model_buffer: wgpu::Buffer,         // GPU buffer for model matrix
    model_bind_group: wgpu::BindGroup,  // Bind group for model uniform
    texture: Option<MeshTexture>,   // Drawn with the textured pipeline when set
}

/// Texture of a mesh, freed as soon as it is replaced
struct MeshTexture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

impl Drop for MeshTexture {
    fn drop(&mut self) {
        self.texture.destroy();
    }
}

impl MeshEntry {
    /// Bounding box after the model transformation
    fn world_bounding_box(&self) -> Option<(Vec3, Vec3)> {
        let (lo, hi) = self.cpu_mesh.bounding_box()?;
        let corners = (0..8).map(|i| {
            let pick = |bit: usize, a: f32, b: f32| if i >> bit & 1 == 0 { a } else { b };
            self.transform.transform_point3(Vec3::new(pick(0, lo.x, hi.x), pick(1, lo.y, hi.y), pick(2, lo.z, hi.z)))
        });
        Some(corners.fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(a, b), p| (a.min(p), b.max(p))))
    }
}

/// Pipeline and layouts for meshes drawn with a texture
struct TexturedResources {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl TexturedResources {
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        view_layout: &wgpu::BindGroupLayout,
        model_layout: &wgpu::BindGroupLayout,
    ) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Texture Bind Group Layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Mesh Texture Sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let pipeline = crate::pipeline::create_textured_pipeline(device, format, view_layout, model_layout, &layout);
        Self { pipeline, layout, sampler }
    }

    /// Uploads an image with its mipmaps
    fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue, srgb: bool, width: u32, height: u32, rgba: &[u8]) -> MeshTexture {
        assert_eq!(rgba.len(), (width * height * 4) as usize, "texture size mismatch");
        let levels = 32 - width.max(height).leading_zeros();
        let size = |level: u32| wgpu::Extent3d {
            width: (width >> level).max(1),
            height: (height >> level).max(1),
            depth_or_array_layers: 1,
        };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Mesh Texture"),
            size: size(0),
            mip_level_count: levels,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if srgb { wgpu::TextureFormat::Rgba8UnormSrgb } else { wgpu::TextureFormat::Rgba8Unorm },
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let mut current = std::borrow::Cow::Borrowed(rgba);
        for level in 0..levels {
            let s = size(level);
            if level > 0 {
                let from = size(level - 1);
                let (fw, fh) = (from.width as usize, from.height as usize);
                let mut next = Vec::with_capacity((s.width * s.height * 4) as usize);
                for y in 0..s.height as usize {
                    for x in 0..s.width as usize {
                        let (x0, y0) = (x * 2, y * 2);
                        let (x1, y1) = ((x0 + 1).min(fw - 1), (y0 + 1).min(fh - 1));
                        for c in 0..4 {
                            let sum: u32 = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].iter().map(|&(x, y)| current[(y * fw + x) * 4 + c] as u32).sum();
                            next.push(((sum + 2) / 4) as u8);
                        }
                    }
                }
                current = next.into();
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: level, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &current,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(s.width * 4), rows_per_image: None },
                s,
            );
        }
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Mesh Texture Bind Group"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&texture.create_view(&Default::default())) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        MeshTexture { texture, bind_group }
    }
}

/// High-level renderer - wraps WebGpuContext and executes render operations
///
/// Separates "what to render" (render logic) from "how to setup GPU" (context).
/// Holds a reference to the WebGPU context and manages per-frame rendering.
pub struct Renderer {
    context: WebGpuContext,
    view_uniform_buffer: wgpu::Buffer,
    light_uniform_buffer: wgpu::Buffer,
    view_bind_group: wgpu::BindGroup,
    model_bind_group_layout: wgpu::BindGroupLayout,  // Layout for per-mesh transforms
    textured: TexturedResources,
    meshes: HashMap<String, MeshEntry>,
    camera: Camera,
    light: DirectionalLight,
    aspect_ratio: f32,
}

impl Renderer {
    /// Create renderer from a canvas element (WASM only)
    #[cfg(target_arch = "wasm32")]
    pub async fn new(canvas: web_sys::HtmlCanvasElement) -> Result<Self, String> {
        let context = WebGpuContext::new(canvas).await?;
        
        // Create camera
        let camera = Camera::new();
        let aspect_ratio = context.size.0 as f32 / context.size.1 as f32;
        
        // Create default lighting (sun slightly angled from above-left-front)
        let light = DirectionalLight::default_sun();
        
        // Create uniform buffer for view-projection matrix
        let view_proj_matrix = camera.view_projection_matrix(aspect_ratio);
        let view_uniform_buffer = Self::create_view_uniform_buffer(&context.device, &view_proj_matrix);
        
        // Create uniform buffer for light
        let light_uniform_buffer = Self::create_light_uniform_buffer(&context.device, &light);
        
        // Create bind group layout for view + light (group 0)
        let bind_group_layout = Self::create_bind_group_layout(&context.device);
        
        // Create bind group for view + light
        let view_bind_group = Self::create_bind_group(&context.device, &bind_group_layout, &view_uniform_buffer, &light_uniform_buffer);
        
        // Create bind group layout for per-mesh model matrices (group 1)
        let model_bind_group_layout = Self::create_model_bind_group_layout(&context.device);
        
        let textured = TexturedResources::new(
            &context.device,
            context.config.format,
            &bind_group_layout,
            &model_bind_group_layout,
        );
        
        // Create empty mesh collection
        let meshes = HashMap::new();
        
        Ok(Self { 
            context,
            view_uniform_buffer,
            light_uniform_buffer,
            view_bind_group,
            model_bind_group_layout,
            textured,
            meshes,
            camera,
            light,
            aspect_ratio,
        })
    }

    /// Create renderer from a winit window (Desktop only)
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn new_native(window: Arc<winit::window::Window>) -> Result<Self, String> {
        let context = WebGpuContext::new_native(window).await?;
        
        // Create camera
        let camera = Camera::new();
        let aspect_ratio = context.size.0 as f32 / context.size.1 as f32;
        
        // Create default lighting (sun slightly angled from above-left-front)
        let light = DirectionalLight::default_sun();
        
        // Create uniform buffer for view-projection matrix
        let view_proj_matrix = camera.view_projection_matrix(aspect_ratio);
        let view_uniform_buffer = Self::create_view_uniform_buffer(&context.device, &view_proj_matrix);
        
        // Create uniform buffer for light
        let light_uniform_buffer = Self::create_light_uniform_buffer(&context.device, &light);
        
        // Create bind group layout for view + light (group 0)
        let bind_group_layout = Self::create_bind_group_layout(&context.device);
        
        // Create bind group for view + light
        let view_bind_group = Self::create_bind_group(&context.device, &bind_group_layout, &view_uniform_buffer, &light_uniform_buffer);
        
        // Create bind group layout for per-mesh model matrices (group 1)
        let model_bind_group_layout = Self::create_model_bind_group_layout(&context.device);
        
        let textured = TexturedResources::new(
            &context.device,
            context.config.format,
            &bind_group_layout,
            &model_bind_group_layout,
        );
        
        // Create empty mesh collection
        let meshes = HashMap::new();
        
        Ok(Self { 
            context,
            view_uniform_buffer,
            light_uniform_buffer,
            view_bind_group,
            model_bind_group_layout,
            textured,
            meshes,
            camera,
            light,
            aspect_ratio,
        })
    }

    /// Create bind group layout for view uniforms and lighting
    fn create_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("View & Light Bind Group Layout"),
            entries: &[
                // Binding 0: View-Projection matrix (vertex shader)
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                // Binding 1: Directional light (fragment shader)
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        })
    }

    /// Create bind group layout for per-mesh model matrices (group 1)
    fn create_model_bind_group_layout(device: &wgpu::Device) -> wgpu::BindGroupLayout {
        device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Model Matrix Bind Group Layout"),
            entries: &[
                // Binding 0: Model transformation matrix (vertex shader)
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        })
    }

    /// Create uniform buffer with model transformation matrix
    fn create_model_uniform_buffer(device: &wgpu::Device, transform: &glam::Mat4) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        
        // Convert Mat4 to array of 16 f32 values
        let matrix_data: &[f32; 16] = transform.as_ref();
        
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Model Uniform Buffer"),
            contents: bytemuck::cast_slice(matrix_data),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }

    /// Create bind group for a mesh's model matrix
    fn create_model_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        model_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Model Matrix Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: model_buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Create uniform buffer with initial view-projection matrix
    fn create_view_uniform_buffer(device: &wgpu::Device, view_proj_matrix: &glam::Mat4) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        
        // Convert Mat4 to array of 16 f32 values
        let matrix_data: &[f32; 16] = view_proj_matrix.as_ref();
        
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("View Uniform Buffer"),
            contents: bytemuck::cast_slice(matrix_data),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }
    
    /// Create uniform buffer for directional light
    fn create_light_uniform_buffer(device: &wgpu::Device, light: &DirectionalLight) -> wgpu::Buffer {
        use wgpu::util::DeviceExt;
        
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Light Uniform Buffer"),
            contents: bytemuck::cast_slice(&[*light]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        })
    }

    /// Create bind group
    fn create_bind_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        view_buffer: &wgpu::Buffer,
        light_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("View & Light Bind Group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: view_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: light_buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Get bind group layout (needed for pipeline creation)
    pub fn bind_group_layout(&self) -> wgpu::BindGroupLayout {
        Self::create_bind_group_layout(&self.context.device)
    }

    /// Get model bind group layout (for pipeline creation)
    pub fn model_bind_group_layout(&self) -> &wgpu::BindGroupLayout {
        &self.model_bind_group_layout
    }

    /// Get device reference (for creating pipelines, buffers, etc.)
    pub fn device(&self) -> &wgpu::Device {
        &self.context.device
    }

    /// Get surface format (needed for pipeline creation)
    pub fn surface_format(&self) -> wgpu::TextureFormat {
        self.context.config.format
    }

    /// Add or replace a mesh in the scene
    ///
    /// Creates GPU buffers from the provided mesh and adds it to the scene.
    /// If a mesh with the same ID already exists, it will be replaced.
    /// Call this after parsing an OBJ file to display the loaded mesh.
    pub fn add_mesh(&mut self, id: String, mesh: polylab_core::Mesh) {
        let gpu_mesh = MeshGPU::from_mesh(&self.context.device, &self.context.queue, &mesh);
        
        // Create identity transform for new mesh (no translation/rotation/scale)
        let transform = Mat4::IDENTITY;
        
        // Create GPU buffer and bind group for model matrix
        let model_buffer = Self::create_model_uniform_buffer(&self.context.device, &transform);
        let model_bind_group = Self::create_model_bind_group(
            &self.context.device,
            &self.model_bind_group_layout,
            &model_buffer,
        );
        
        self.meshes.insert(id, MeshEntry {
            gpu_mesh,
            cpu_mesh: mesh,
            visible: true,
            transform,
            model_buffer,
            model_bind_group,
            texture: None,
        });
    }

    /// Add or update a mesh drawn with a texture, on both sides of its faces.
    ///
    /// Updating keeps the transform, visibility and texture. A new mesh is plain white
    /// until `set_mesh_texture` is called.
    pub fn set_textured_mesh(&mut self, id: &str, mesh: polylab_core::Mesh) {
        match self.meshes.get_mut(id).filter(|e| e.texture.is_some()) {
            Some(entry) => {
                entry.gpu_mesh = MeshGPU::from_mesh(&self.context.device, &self.context.queue, &mesh);
                entry.cpu_mesh = mesh;
            }
            None => {
                self.add_mesh(id.to_string(), mesh);
                self.set_mesh_texture(id, 1, 1, &[255; 4]);
            }
        }
    }

    /// Replace the texture of a mesh. `rgba` holds `width * height` pixels.
    pub fn set_mesh_texture(&mut self, id: &str, width: u32, height: u32, rgba: &[u8]) {
        let texture = self.textured.upload(&self.context.device, &self.context.queue, self.context.config.format.is_srgb(), width, height, rgba);
        if let Some(entry) = self.meshes.get_mut(id) {
            entry.texture = Some(texture);
        }
    }

    /// Draw the visible meshes: plain ones with `pipeline`, textured ones with their own.
    fn draw_solid(&self, render_pass: &mut wgpu::RenderPass<'_>, pipeline: &wgpu::RenderPipeline) {
        render_pass.set_bind_group(0, &self.view_bind_group, &[]);
        for textured in [false, true] {
            render_pass.set_pipeline(if textured { &self.textured.pipeline } else { pipeline });
            for entry in self.meshes.values().filter(|e| e.visible && e.texture.is_some() == textured && e.gpu_mesh.index_count > 0) {
                // Bind per-mesh model matrix (group 1)
                render_pass.set_bind_group(1, &entry.model_bind_group, &[]);
                if let Some(texture) = &entry.texture {
                    render_pass.set_bind_group(2, &texture.bind_group, &[]);
                }
                render_pass.set_vertex_buffer(0, entry.gpu_mesh.vertex_buffer.slice(..));
                render_pass.set_index_buffer(entry.gpu_mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
                render_pass.draw_indexed(0..entry.gpu_mesh.index_count, 0, 0..1);
            }
        }
    }

    /// Set the visibility of a mesh
    pub fn set_mesh_visibility(&mut self, id: &str, visible: bool) {
        if let Some(entry) = self.meshes.get_mut(id) {
            entry.visible = visible;
        }
    }

    /// Update mesh transformation matrix (position, rotation, scale)
    /// 
    /// This is much faster than reloading the mesh because it only updates
    /// the 16 float values in the uniform buffer, not the entire mesh geometry.
    pub fn update_mesh_transform(&mut self, id: &str, transform: Mat4) {
        if let Some(entry) = self.meshes.get_mut(id) {
            // Store the new transform
            entry.transform = transform;
            
            // Update GPU buffer with new matrix (only 64 bytes)
            let matrix_data: &[f32; 16] = transform.as_ref();
            self.context.queue.write_buffer(
                &entry.model_buffer,
                0,
                bytemuck::cast_slice(matrix_data),
            );
        }
    }

    /// Remove a mesh from the scene
    pub fn remove_mesh(&mut self, id: &str) {
        self.meshes.remove(id);
    }

    /// Get total number of meshes in scene
    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }

    /// Get the total vertex and triangle count across all visible meshes
    ///
    /// Returns (vertex_count, triangle_count) for display in UI.
    pub fn mesh_info(&self) -> (u32, u32) {
        self.meshes.values()
            .filter(|entry| entry.visible)
            .fold((0, 0), |(v, t), entry| {
                let vc = entry.cpu_mesh.vertices.len() as u32;
                let tc = entry.gpu_mesh.index_count / 3;
                (v + vc, t + tc)
            })
    }

    /// Get detailed mesh information for a specific mesh or the first visible mesh
    ///
    /// Returns (vertices, triangles, size_x, size_y, size_z)
    /// Size values are 0.0 if no mesh is loaded or dimensions cannot be calculated.
    pub fn mesh_details(&self, id: Option<&str>) -> (u32, u32, f32, f32, f32) {
        let entry = if let Some(id) = id {
            self.meshes.get(id)
        } else {
            // Get first visible mesh or default mesh
            self.meshes.values()
                .find(|e| e.visible)
        };

        if let Some(entry) = entry {
            let vertices = entry.cpu_mesh.vertices.len() as u32;
            let triangles = entry.gpu_mesh.index_count / 3;
            let (size_x, size_y, size_z) = entry.cpu_mesh.dimensions().unwrap_or((0.0, 0.0, 0.0));
            (vertices, triangles, size_x, size_y, size_z)
        } else {
            (0, 0, 0.0, 0.0, 0.0)
        }
    }

    /// Render a frame using the given pipeline
    ///
    /// Acquires surface texture → creates command encoder → records render pass → submits to GPU.
    /// Returns error if surface is lost/outdated (needs resize) or validation fails.
    pub fn render(&mut self, pipeline: &wgpu::RenderPipeline) -> Result<(), String> {
        // Update view-projection matrix uniform
        let view_proj_matrix = self.camera.view_projection_matrix(self.aspect_ratio);
        let matrix_data: &[f32; 16] = view_proj_matrix.as_ref();
        self.context.queue.write_buffer(
            &self.view_uniform_buffer,
            0,
            bytemuck::cast_slice(matrix_data),
        );
        
        // Acquire next frame from swapchain
        let output = match self.context.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(()); // Skip frame if surface unavailable
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                return Err("Surface lost - call resize()".to_string());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("Surface validation error".to_string());
            }
        };

        // Create texture view for rendering
        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // Create command encoder - records GPU commands
        let mut encoder = self
            .context
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Render Encoder"),
            });

        // Record render pass (clear + draw)
        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Main Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(constants::CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0), // Clear to max depth (far plane)
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            self.draw_solid(&mut render_pass, pipeline);
        }

        // Submit commands to GPU
        self.context.queue.submit(std::iter::once(encoder.finish()));
        
        // Present frame to screen
        output.present();

        Ok(())
    }

    /// Render with multiple passes (solid, wireframe, vertices)
    pub fn render_multi_pass(
        &mut self,
        solid_pipeline: &wgpu::RenderPipeline,
        wireframe_pipeline: &wgpu::RenderPipeline,
        vertices_pipeline: &wgpu::RenderPipeline,
        modes: &RenderModeFlags,
    ) -> Result<(), String> {
        // Update view-projection matrix uniform
        let view_proj_matrix = self.camera.view_projection_matrix(self.aspect_ratio);
        let matrix_data: &[f32; 16] = view_proj_matrix.as_ref();
        self.context.queue.write_buffer(
            &self.view_uniform_buffer,
            0,
            bytemuck::cast_slice(matrix_data),
        );
        
        // Acquire next frame from swapchain
        let output = match self.context.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(()); // Skip frame if surface unavailable
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                return Err("Surface lost - call resize()".to_string());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("Surface validation error".to_string());
            }
        };

        let view = output.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.context.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Multi-Pass Render Encoder"),
        });

        // If no render modes are active, just clear the screen to white
        if !modes.solid && !modes.wireframe && !modes.vertices {
            let _render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Clear Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(constants::CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            // Render pass drops here, automatically ending it
        }

        // Pass 1: Solid rendering
        if modes.solid {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Solid Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(constants::CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            self.draw_solid(&mut render_pass, solid_pipeline);
        }

        // Pass 2: Wireframe rendering
        if modes.wireframe {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Wireframe Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if modes.solid { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(constants::CLEAR_COLOR) },
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if modes.solid { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(1.0) },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(wireframe_pipeline);
            render_pass.set_bind_group(0, &self.view_bind_group, &[]);
            
            // Draw edges for each mesh
            for entry in self.meshes.values().filter(|e| e.visible) {
                // Bind per-mesh model matrix (group 1)
                render_pass.set_bind_group(1, &entry.model_bind_group, &[]);
                
                // Each triangle has 3 edges
                let count = entry.cpu_mesh.faces.len() as u32 * 6;
                if count > 0 {
                    let edges = entry.gpu_mesh.edges.get_or_init(|| create_buffer(
                        &self.context.device, &self.context.queue, "Wireframe Edge Buffer",
                        bytemuck::cast_slice(&Self::extract_edges(&entry.cpu_mesh)), wgpu::BufferUsages::VERTEX,
                    ));
                    render_pass.set_vertex_buffer(0, edges.slice(..));
                    render_pass.draw(0..count, 0..1);
                }
            }
        }

        // Pass 3: Vertices rendering
        if modes.vertices {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Vertices Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if modes.solid || modes.wireframe { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(constants::CLEAR_COLOR) },
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: if modes.solid || modes.wireframe { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(1.0) },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            render_pass.set_pipeline(vertices_pipeline);
            render_pass.set_bind_group(0, &self.view_bind_group, &[]);
            
            // Draw vertices for each mesh
            for entry in self.meshes.values().filter(|e| e.visible) {
                // Bind per-mesh model matrix (group 1)
                render_pass.set_bind_group(1, &entry.model_bind_group, &[]);
                
                let count = entry.cpu_mesh.vertices.len() as u32;
                if count > 0 {
                    let points = entry.gpu_mesh.points.get_or_init(|| {
                        let positions: Vec<[f32; 3]> = entry.cpu_mesh.vertices.iter().map(|v| v.position.to_array()).collect();
                        create_buffer(
                            &self.context.device, &self.context.queue, "Vertices Point Buffer",
                            bytemuck::cast_slice(&positions), wgpu::BufferUsages::VERTEX,
                        )
                    });
                    render_pass.set_vertex_buffer(0, points.slice(..));
                    render_pass.draw(0..count, 0..1);
                }
            }
        }

        // Submit commands
        self.context.queue.submit(std::iter::once(encoder.finish()));
        output.present();

        Ok(())
    }

    /// Extract edges from mesh faces for wireframe rendering
    fn extract_edges(mesh: &polylab_core::Mesh) -> Vec<[f32; 3]> {
        let mut edges = Vec::new();
        
        for face in &mesh.faces {
            let len = face.vertices.len();
            for i in 0..len {
                let v1 = &mesh.vertices[face.vertices[i]];
                let v2 = &mesh.vertices[face.vertices[(i + 1) % len]];
                
                // Add edge as two vertices (start, end)
                edges.push([v1.position.x, v1.position.y, v1.position.z]);
                edges.push([v2.position.x, v2.position.y, v2.position.z]);
            }
        }
        
        edges
    }

    /// Resize the surface (e.g., when browser window changes)
    pub fn resize(&mut self, new_width: u32, new_height: u32) {
        self.context.resize(new_width, new_height);
        
        // Update aspect ratio
        self.aspect_ratio = new_width as f32 / new_height as f32;
        // View-projection matrix will be updated on next render() call
    }
    
    // ========================
    // Camera Control Methods
    // ========================
    
    /// Move camera forward/backward (positive = forward)
    pub fn camera_move_forward(&mut self, delta: f32) {
        self.camera.move_forward(delta);
    }
    
    /// Move camera right/left (positive = right)
    pub fn camera_move_right(&mut self, delta: f32) {
        self.camera.move_right(delta);
    }
    
    /// Move camera up/down (positive = up)
    pub fn camera_move_up(&mut self, delta: f32) {
        self.camera.move_up(delta);
    }
    
    /// Rotate camera yaw (left/right) in radians
    pub fn camera_rotate_yaw(&mut self, delta: f32) {
        self.camera.rotate_yaw(delta);
    }
    
    /// Rotate camera pitch (up/down) in radians
    pub fn camera_rotate_pitch(&mut self, delta: f32) {
        self.camera.rotate_pitch(delta);
    }
    
    /// Set camera position
    pub fn camera_set_position(&mut self, x: f32, y: f32, z: f32) {
        self.camera.set_position(glam::Vec3::new(x, y, z));
    }
    
    /// Get camera position
    pub fn camera_position(&self) -> (f32, f32, f32) {
        let pos = self.camera.position();
        (pos.x, pos.y, pos.z)
    }
    
    /// Get camera yaw (rotation around Y axis) in radians
    pub fn camera_get_yaw(&self) -> f32 {
        self.camera.yaw()
    }
    
    /// Get camera pitch (rotation around X axis) in radians
    pub fn camera_get_pitch(&self) -> f32 {
        self.camera.pitch()
    }
    
    /// Set camera yaw (rotation around Y axis) in radians
    pub fn camera_set_yaw(&mut self, yaw: f32) {
        self.camera.set_yaw(yaw);
    }
    
    /// Set camera pitch (rotation around X axis) in radians
    pub fn camera_set_pitch(&mut self, pitch: f32) {
        self.camera.set_pitch(pitch);
    }
    
    /// Set orbital rotation target
    pub fn camera_set_orbit_target(&mut self, x: f32, y: f32, z: f32) {
        self.camera.set_orbit_target(glam::Vec3::new(x, y, z));
    }
    
    /// Get orbital rotation target
    pub fn camera_orbit_target(&self) -> (f32, f32, f32) {
        let target = self.camera.orbit_target();
        (target.x, target.y, target.z)
    }
    
    /// Orbit camera around target point
    pub fn camera_orbit_around(&mut self, delta_yaw: f32, delta_pitch: f32) {
        self.camera.orbit_around(delta_yaw, delta_pitch);
    }
    
    /// Reset camera to default position and orientation
    ///
    /// Sets camera to (0, 0, 10) looking at origin with default angles.
    /// Useful for "reset view" button functionality.
    pub fn camera_reset(&mut self) {
        self.camera.set_position(Vec3::new(0.0, 0.0, 10.0));
        self.camera.set_yaw(0.0);
        self.camera.set_pitch(0.0);
        self.camera.set_orbit_target(Vec3::ZERO);
    }
    
    /// Get the point the camera is looking at (position + forward direction)
    pub fn camera_look_at_target(&self) -> (f32, f32, f32) {
        let target = self.camera.look_at_target();
        (target.x, target.y, target.z)
    }
    
    /// Get camera field of view in degrees
    pub fn camera_get_fov(&self) -> f32 {
        self.camera.fov()
    }
    
    /// Set camera field of view in degrees (clamped to 10-120)
    pub fn camera_set_fov(&mut self, fov: f32) {
        self.camera.set_fov(fov);
    }
    
    /// Center camera on all visible meshes in the scene
    ///
    /// Calculates bounding box of all visible meshes, positions camera to view them all,
    /// and sets orbit target to the center. Returns true if successful, false if no visible meshes.
    pub fn camera_center_on_meshes(&mut self) -> bool {
        // Collect bounding boxes of all visible meshes
        let mut global_min = None;
        let mut global_max = None;
        
        for entry in self.meshes.values() {
            if !entry.visible {
                continue;
            }
            
            if let Some((mesh_min, mesh_max)) = entry.world_bounding_box() {
                match (global_min, global_max) {
                    (None, None) => {
                        global_min = Some(mesh_min);
                        global_max = Some(mesh_max);
                    }
                    (Some(gmin), Some(gmax)) => {
                        global_min = Some(gmin.min(mesh_min));
                        global_max = Some(gmax.max(mesh_max));
                    }
                    _ => unreachable!(),
                }
            }
        }
        
        // If no visible meshes, do nothing
        let (min, max) = match (global_min, global_max) {
            (Some(min), Some(max)) => (min, max),
            _ => return false,
        };
        
        self.camera_center_on_box(min, max);
        true
    }

    /// Position the camera to view a whole box
    pub fn camera_center_on_box(&mut self, min: Vec3, max: Vec3) {
        // Calculate center and size of bounding box
        let center = (min + max) * 0.5;
        let size = max - min;
        let max_dimension = size.x.max(size.y).max(size.z);
        
        // Position camera at a distance to view entire bounding box
        // Use FOV to calculate required distance
        let fov_rad = self.camera.fov.to_radians();
        let distance = (max_dimension * 0.5) / (fov_rad * 0.5).tan() * 1.5; // 1.5 for margin
        
        // Place camera in front of center, looking at it
        let new_position = center + Vec3::new(0.0, 0.0, distance);
        
        self.camera.set_position(new_position);
        self.camera.set_orbit_target(center);
        self.camera.set_yaw(0.0);
        self.camera.set_pitch(0.0);
    }
    
    /// Get scene bounding box (min, max, size) for all visible meshes
    ///
    /// Returns None if no visible meshes exist.
    /// Returns (min, max, size) as tuples of (x, y, z).
    pub fn get_scene_bounding_box(&self) -> Option<((f32, f32, f32), (f32, f32, f32), (f32, f32, f32))> {
        let mut global_min = None;
        let mut global_max = None;
        
        for entry in self.meshes.values() {
            if !entry.visible {
                continue;
            }
            
            if let Some((mesh_min, mesh_max)) = entry.world_bounding_box() {
                match (global_min, global_max) {
                    (None, None) => {
                        global_min = Some(mesh_min);
                        global_max = Some(mesh_max);
                    }
                    (Some(gmin), Some(gmax)) => {
                        global_min = Some(gmin.min(mesh_min));
                        global_max = Some(gmax.max(mesh_max));
                    }
                    _ => unreachable!(),
                }
            }
        }
        
        match (global_min, global_max) {
            (Some(min), Some(max)) => {
                let size = max - min;
                Some((
                    (min.x, min.y, min.z),
                    (max.x, max.y, max.z),
                    (size.x, size.y, size.z),
                ))
            }
            _ => None,
        }
    }
    
    // ===== Light Control Methods =====
    
    /// Get light direction (normalized)
    pub fn light_get_direction(&self) -> (f32, f32, f32) {
        let dir = self.light.direction;
        (dir.x, dir.y, dir.z)
    }
    
    /// Set light direction (will be normalized automatically)
    pub fn light_set_direction(&mut self, x: f32, y: f32, z: f32) {
        self.light.direction = Vec3::new(x, y, z).normalize();
        // Update GPU buffer
        self.context.queue.write_buffer(
            &self.light_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.light]),
        );
    }
    
    /// Get light color (RGB 0.0-1.0)
    pub fn light_get_color(&self) -> (f32, f32, f32) {
        let col = self.light.color;
        (col.x, col.y, col.z)
    }
    
    /// Set light color (RGB 0.0-1.0)
    pub fn light_set_color(&mut self, r: f32, g: f32, b: f32) {
        self.light.color = Vec3::new(
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
        );
        // Update GPU buffer
        self.context.queue.write_buffer(
            &self.light_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.light]),
        );
    }
    
    /// Get light intensity
    pub fn light_get_intensity(&self) -> f32 {
        self.light.intensity
    }
    
    /// Set light intensity (clamped to 0.0-5.0)
    pub fn light_set_intensity(&mut self, intensity: f32) {
        self.light.intensity = intensity.clamp(0.0, 5.0);
        // Update GPU buffer
        self.context.queue.write_buffer(
            &self.light_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.light]),
        );
    }
    
    /// Get ambient light color (RGB 0.0-1.0)
    pub fn ambient_get_color(&self) -> (f32, f32, f32) {
        let col = self.light.ambient_color;
        (col.x, col.y, col.z)
    }
    
    /// Set ambient light color (RGB 0.0-1.0)
    pub fn ambient_set_color(&mut self, r: f32, g: f32, b: f32) {
        self.light.ambient_color = Vec3::new(
            r.clamp(0.0, 1.0),
            g.clamp(0.0, 1.0),
            b.clamp(0.0, 1.0),
        );
        // Update GPU buffer
        self.context.queue.write_buffer(
            &self.light_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.light]),
        );
    }
    
    /// Get ambient light intensity
    pub fn ambient_get_intensity(&self) -> f32 {
        self.light.ambient
    }
    
    /// Set ambient light intensity (clamped to 0.0-2.0)
    pub fn ambient_set_intensity(&mut self, intensity: f32) {
        self.light.ambient = intensity.clamp(0.0, 2.0);
        // Update GPU buffer
        self.context.queue.write_buffer(
            &self.light_uniform_buffer,
            0,
            bytemuck::cast_slice(&[self.light]),
        );
    }
    
    /// Render a frame with a custom view-projection matrix
    ///
    /// Similar to render() but uses the provided view-projection matrix
    /// instead of computing it from the main camera.
    /// This allows rendering multiple views (e.g., stereo) with different camera parameters.
    pub fn render_with_view_projection(&mut self, pipeline: &wgpu::RenderPipeline, view_proj_matrix: Mat4) -> Result<(), String> {
        // Update view-projection matrix uniform with custom matrix
        let matrix_data: &[f32; 16] = view_proj_matrix.as_ref();
        self.context.queue.write_buffer(
            &self.view_uniform_buffer,
            0,
            bytemuck::cast_slice(matrix_data),
        );
        
        // Acquire next frame from swapchain
        let output = match self.context.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => frame,
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(()); // Skip frame if surface unavailable
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                return Err("Surface lost - call resize()".to_string());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err("Surface validation error".to_string());
            }
        };

        // Create texture view for rendering
        let view = output
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // Create command encoder - records GPU commands
        let mut encoder = self
            .context
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Render Encoder"),
            });

        // Record render pass (clear + draw)
        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Stereo Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(constants::CLEAR_COLOR),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.context.depth_texture_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0), // Clear to max depth (far plane)
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });

            self.draw_solid(&mut render_pass, pipeline);
        }

        // Submit commands to GPU
        self.context.queue.submit(std::iter::once(encoder.finish()));
        
        // Present frame to screen
        output.present();

        Ok(())
    }
    
    /// Export current scene to PolyLab Scene (.pls) format
    ///
    /// Collects all visible meshes, camera, and light into a Scene structure
    /// and exports as a ZIP archive containing OBJ files and JSON metadata.
    ///
    /// # Returns
    /// ZIP file bytes ready for download
    ///
    /// # Errors
    /// Returns error if export fails (e.g., ZIP creation error)
    pub fn export_scene(&self, scene_name: String) -> Result<Vec<u8>, String> {
        use polylab_core::{Scene, Camera as SceneCamera, Light as SceneLight};
        
        // Create scene
        let mut scene = Scene::new(scene_name);
        
        // Convert camera
        let camera_pos = self.camera.position();
        let camera_target = self.camera.orbit_target();
        scene.camera = SceneCamera {
            position: camera_pos,
            target: camera_target,
            fov: self.camera.fov,
            near: self.camera.near,
            far: self.camera.far,
        };
        
        // Convert light
        scene.light = SceneLight {
            direction: self.light.direction,
            color: self.light.color,
            intensity: self.light.intensity,
        };
        
        // Add all visible meshes
        for (id, entry) in &self.meshes {
            if entry.visible {
                scene.add_mesh(
                    id.clone(),
                    id.clone(), // Use ID as name for now
                    entry.cpu_mesh.clone()
                );
            }
        }
        
        // Export to PLS format
        scene.export_to_pls()
    }
    
    /// Import scene from PolyLab Scene (.pls) format
    ///
    /// Loads a complete scene from a ZIP archive, replacing the current scene.
    /// Clears all existing meshes, camera, and light before loading the new scene.
    ///
    /// # Arguments
    /// * `bytes` - ZIP file bytes containing the scene
    ///
    /// # Returns
    /// Ok(()) on success
    ///
    /// # Errors
    /// Returns error if import fails (corrupted ZIP, missing files, parsing errors)
    pub fn import_scene(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        use polylab_core::Scene;
        
        // Parse scene from ZIP
        let scene = Scene::import_from_pls(bytes)?;
        
        // Clear all existing meshes
        self.meshes.clear();
        
        // Import camera settings
        self.camera.set_position(scene.camera.position);
        self.camera.set_orbit_target(scene.camera.target);
        self.camera.fov = scene.camera.fov;
        self.camera.near = scene.camera.near;
        self.camera.far = scene.camera.far;
        
        // Import light settings
        self.light.direction = scene.light.direction;
        self.light.color = scene.light.color;
        self.light.intensity = scene.light.intensity;
        
        // Import all meshes
        for entry in scene.meshes {
            self.add_mesh(entry.id, entry.mesh);
        }
        
        Ok(())
    }
}

// ========================
// Utility Functions
// ========================

/// Create a view-projection matrix from camera parameters
///
/// This is a standalone utility function that can be used to calculate
/// view-projection matrices without creating a Camera object.
/// Useful for external systems (e.g., rover, NPCs) that need camera matrices.
///
/// # Parameters
/// * `eye_position` - Camera position in world space
/// * `yaw` - Horizontal rotation in radians (Y-axis). 0 = looking towards -Z
/// * `pitch` - Vertical rotation in radians (X-axis). Positive = looking up
/// * `aspect_ratio` - Width / height ratio of the viewport
///
/// # Returns
/// A 4x4 view-projection matrix combining view and perspective transforms
///
/// # Example
/// ```
/// use glam::Vec3;
/// use polylab_viewer::create_view_projection_matrix;
///
/// let eye_pos = Vec3::new(0.0, 1.0, -5.0);
/// let yaw = 0.0;  // Looking towards -Z
/// let pitch = 0.0; // Level (no tilt)
/// let aspect = 16.0 / 9.0;
///
/// let matrix = create_view_projection_matrix(eye_pos, yaw, pitch, aspect);
/// ```
pub fn create_view_projection_matrix(
    eye_position: Vec3,
    yaw: f32,
    pitch: f32,
    aspect_ratio: f32,
) -> Mat4 {
    // Create a temporary camera with the given parameters
    let mut camera = Camera::new();
    camera.set_position(eye_position);
    camera.set_yaw(yaw);
    camera.set_pitch(pitch);
    
    // Return the view-projection matrix
    camera.view_projection_matrix(aspect_ratio)
}
