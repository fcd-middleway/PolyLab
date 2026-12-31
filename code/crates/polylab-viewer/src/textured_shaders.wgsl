// Textured mesh shader: same lighting as shaders.wgsl, with a colour texture.
// Both sides of each face are lit, because surface meshes may be open or inconsistently
// oriented.

struct ViewUniforms { view_proj: mat4x4<f32> }
@group(0) @binding(0) var<uniform> view: ViewUniforms;

struct DirectionalLight {
    direction: vec3<f32>,
    _padding1: f32,
    color: vec3<f32>,
    _padding2: f32,
    intensity: f32,
    ambient: f32,
    _padding3: vec2<f32>,
    ambient_color: vec3<f32>,
    _padding4: f32,
}
@group(0) @binding(1) var<uniform> light: DirectionalLight;

struct ModelUniforms { transform: mat4x4<f32> }
@group(1) @binding(0) var<uniform> model: ModelUniforms;

@group(2) @binding(0) var color_texture: texture_2d<f32>;
@group(2) @binding(1) var color_sampler: sampler;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}

@vertex
fn vs_main(
    @location(0) position: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) normal: vec3<f32>,
    @location(3) uv: vec2<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    out.position = view.view_proj * model.transform * vec4<f32>(position, 1.0);
    out.normal = (model.transform * vec4<f32>(normal, 0.0)).xyz;
    out.color = color;
    out.uv = uv;
    return out;
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let n = normalize(in.normal);
    let normal = select(-n, n, front);
    let diffuse = max(dot(normal, -light.direction), 0.0);
    let hemisphere = mix(vec3<f32>(0.4, 0.35, 0.3), vec3<f32>(0.6, 0.7, 0.8), normal.y * 0.5 + 0.5);
    let lighting = light.ambient * light.ambient_color * hemisphere + diffuse * light.intensity * light.color;
    let texel = textureSample(color_texture, color_sampler, in.uv);
    return vec4<f32>(in.color * texel.rgb * lighting, 1.0);
}
