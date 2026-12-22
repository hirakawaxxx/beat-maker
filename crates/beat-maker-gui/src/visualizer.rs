use beat_maker_core::{BEATS_PER_BAR, ProjectState};
use iced::mouse;
use iced::widget::shader::{self, Viewport};
use iced::{Rectangle, wgpu};

const UNIFORM_SIZE: usize = 32;

const SHADER_SOURCE: &str = r#"
struct Uniforms {
    resolution: vec2<f32>,
    beat: f32,
    energy: f32,
    is_playing: f32,
    _pad0: f32,
    pad: vec2<f32>,
};

@group(0) @binding(0)
var<uniform> u: Uniforms;

struct VertexOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    let x = f32((idx << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(idx & 2u) * 2.0 - 1.0;
    var out: VertexOut;
    out.clip_pos = vec4<f32>(x, y, 0.0, 1.0);
    out.uv = vec2<f32>(x * 0.5 + 0.5, y * 0.5 + 0.5);
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / 12.92;
    let hi = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(p * vec2<f32>(123.34, 456.21));
    q += dot(q, q + 45.32);
    return fract(q.x * q.y);
}

fn aa_grid_line(coord: f32, fw: f32, width_px: f32) -> f32 {
    let dist = abs(fract(coord - 0.5) - 0.5) / max(fw, 0.0008);
    return 1.0 - smoothstep(0.0, width_px, dist);
}

fn particle_layer(
    uv_c: vec2<f32>,
    aspect: f32,
    depth_scale: f32,
    scroll: f32,
    seed: f32,
    energy: f32,
    is_playing: f32,
) -> vec2<f32> {
    // Pseudo-3D planar drift: particles move outward/forward with beat
    let z_cycle = fract(scroll * 0.14 + seed * 0.37);
    let persp = mix(1.0, 0.38, z_cycle);
    let grid = vec2<f32>(uv_c.x * aspect, uv_c.y) * (depth_scale * persp)
        + vec2<f32>(seed * 11.7, scroll * (0.28 + seed * 0.08));

    let id = floor(grid);
    let f = fract(grid) - 0.5;
    let rnd = hash21(id + vec2<f32>(seed * 17.3, seed * 9.1));
    let rnd2 = hash21(id + vec2<f32>(seed * 3.7, seed * 29.4));

    let offset = (vec2<f32>(rnd, rnd2) - 0.5) * 0.62;
    let d = abs(f - offset);
    let box_sdf = max(d.x, d.y);

    // Crisp micro-square size modulated gently by beat energy
    let half_sz = (0.018 + 0.010 * rnd2) * (1.0 + 0.35 * energy * is_playing);
    let sq = 1.0 - smoothstep(half_sz * 0.65, half_sz * 1.45, box_sdf);

    // Keep particles sparse & geometric
    let active_cell = step(0.76, rnd);
    let depth_fade = sin(z_cycle * 3.14159265);
    let flicker = 0.72 + 0.28 * sin(scroll * 2.0943951 + rnd * 12.56637);
    let strength = sq * active_cell * (0.35 + 0.65 * depth_fade) * flicker;
    let is_amber = step(0.88, rnd2);
    return vec2<f32>(strength, is_amber);
}

fn wave_eval(x: f32, beat: f32, energy: f32, is_playing: f32, layer_idx: f32) -> f32 {
    let phase = beat * 1.5707963 * is_playing;
    let amp = mix(0.022, 0.042 + energy * 0.145, is_playing);
    let freq = 2.4 + layer_idx * 1.15;
    let speed = 1.0 + layer_idx * 0.45;
    let w1 = sin(x * freq - phase * speed + layer_idx * 1.7);
    let w2 = 0.42 * sin(x * (freq * 2.13) + phase * (speed * 0.7) + layer_idx * 0.9);
    let w3 = 0.18 * cos(x * (freq * 3.7) - phase * 1.8);
    // Taper gently at left/right pane edges
    let envelope = exp(-x * x * 0.38);
    return (w1 + w2 + w3) * amp * (0.32 + 0.68 * envelope);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let res = max(u.resolution, vec2<f32>(1.0, 1.0));
    let aspect = res.x / res.y;
    let uv_c = in.uv * 2.0 - 1.0; // -1..1, +y is top
    let p = vec2<f32>(uv_c.x * aspect, uv_c.y);

    let playing = u.is_playing;
    let e = u.energy * playing;
    let scroll = u.beat;

    // Color palette (sRGB -> linear for accurate dark theme match)
    let bg_obsidian = srgb_to_linear(vec3<f32>(0.0667, 0.0706, 0.0784)); // #111214
    let bg_deep     = srgb_to_linear(vec3<f32>(0.0431, 0.0471, 0.0549)); // #0B0C0E
    let bg_horizon  = srgb_to_linear(vec3<f32>(0.0863, 0.1098, 0.1412)); // #161C24
    let col_steel   = srgb_to_linear(vec3<f32>(0.5804, 0.6392, 0.7216)); // #94A3B8
    let col_grid    = srgb_to_linear(vec3<f32>(0.3922, 0.4549, 0.5451)); // #64748B
    let col_cyan    = srgb_to_linear(vec3<f32>(0.2196, 0.7412, 0.9725)); // #38BDF8
    let col_ice     = srgb_to_linear(vec3<f32>(0.4902, 0.8275, 0.9882)); // #7DD3FC
    let col_amber   = srgb_to_linear(vec3<f32>(0.8784, 0.6235, 0.2431)); // #E09F3E

    let horizon_y = 0.08;
    let dy_signed = horizon_y - p.y;
    let dy_abs = abs(dy_signed);

    // Atmospheric obsidian base with subtle horizon band
    let horizon_glow = exp(-dy_abs * 5.2);
    let edge_vig = clamp(1.0 - dot(uv_c * vec2<f32>(0.58, 0.68), uv_c * vec2<f32>(0.58, 0.68)), 0.0, 1.0);
    var col = mix(bg_deep, bg_obsidian, edge_vig);
    col += (bg_horizon - bg_obsidian) * horizon_glow * (0.75 + 0.55 * e);

    // Subtle cyan pulse radiating softly from horizon center on beat hits
    let center_glow = exp(-(p.x * p.x * 0.45 + dy_abs * dy_abs * 24.0));
    col += col_cyan * center_glow * (0.025 + 0.085 * e);

    // --- Layer 1: 3D Perspective Wireframe Grid / Terrain Wave ---
    // Compute derivatives unconditionally in uniform control flow for strict WGSL validity.
    let dy_safe = max(dy_abs, 0.008);
    let z_raw = 1.45 / dy_safe;
    let x_raw = p.x * z_raw * 0.56;

    // Gentle 3D harmonic terrain elevation (calm/static when stopped, ripples with energy when playing)
    let terrain_amp = 0.012 + 0.068 * e;
    let wave_h = (
        sin(x_raw * 0.72 + scroll * 0.35) * cos((z_raw + scroll * 1.4) * 0.48)
        + 0.45 * sin(x_raw * 1.45 - (z_raw + scroll * 1.1) * 0.72)
    ) * terrain_amp * smoothstep(0.02, 0.45, dy_abs);

    let dy_wave = max(dy_abs + wave_h * dy_abs * 0.65, 0.008);
    let z_w = 1.45 / dy_wave;
    let x_w = p.x * z_w * 0.56;

    let gx = x_w * 0.78;
    let gz = (z_w + scroll * 1.65) * 0.52;
    let fx = fwidth(gx);
    let fz = fwidth(gz);

    let minor_x = aa_grid_line(gx, fx, 1.25);
    let minor_z = aa_grid_line(gz, fz, 1.25);

    // Phrase / major grid lines every 4 cells
    let gx_maj = gx * 0.25;
    let gz_maj = gz * 0.25;
    let major_x = aa_grid_line(gx_maj, fx * 0.25, 1.45);
    let major_z = aa_grid_line(gz_maj, fz * 0.25, 1.45);

    let grid_minor = max(minor_x, minor_z);
    let grid_major = max(major_x, major_z);

    let ground_mask = smoothstep(-0.002, 0.018, dy_signed);
    let sky_mask = smoothstep(-0.002, 0.018, -dy_signed);
    let plane_mask = ground_mask + sky_mask * 0.24;

    let dist_fade = smoothstep(0.012, 0.14, dy_abs) * exp(-z_raw * 0.085);
    let horiz_fade = exp(-p.x * p.x * 0.09);
    let grid_col_mix = mix(col_grid, col_cyan, 0.22 + 0.50 * e);

    let minor_intensity = grid_minor * plane_mask * dist_fade * horiz_fade * (0.17 + 0.14 * e);
    let major_intensity = grid_major * plane_mask * dist_fade * horiz_fade * (0.28 + 0.26 * e);
    col += grid_col_mix * minor_intensity;
    col += mix(col_steel, col_cyan, 0.35 + 0.45 * e) * major_intensity;

    // Traveling beat pulse wave sweeping along the Z plane when playing
    let pulse_z = fract(-scroll * 0.25) * 14.0 + 1.4;
    let ring = exp(-abs(z_raw - pulse_z) * 1.15) * ground_mask * dist_fade;
    col += col_cyan * ring * (0.10 * e) * (0.35 + 0.65 * grid_minor);

    // Crisp horizon hairline + subtle reticle ticks
    let h_line = exp(-dy_abs * 170.0) * (0.30 + 0.38 * e);
    let tick_mask = aa_grid_line(p.x * 3.5, fwidth(p.x * 3.5), 1.15) * exp(-dy_abs * 48.0);
    col += mix(col_steel, col_cyan, 0.55) * h_line * (0.45 + 0.55 * horiz_fade);
    col += col_steel * tick_mask * 0.11 * horiz_fade;

    // --- Layer 2: Inorganic Oscillographic 3D Waveform Ribbons ---
    let wave_base_y = horizon_y + 0.07;

    let y0 = wave_base_y + wave_eval(p.x * 1.05, scroll, e, playing, 0.0);
    let d0 = abs(p.y - y0);
    let w0_core = exp(-d0 * 145.0);
    let w0_halo = exp(-d0 * 22.0);
    col += col_cyan * (w0_core * (0.34 + 0.42 * e) + w0_halo * (0.045 + 0.09 * e));

    // Faint vertical oscillographic fill curtain between primary wave and horizon
    let above_h = step(horizon_y, p.y) * step(p.y, y0);
    let curtain = above_h * exp(-abs(p.y - horizon_y) * 3.5);
    col += col_cyan * curtain * (0.02 + 0.04 * e);

    let y1 = wave_base_y - 0.025 + wave_eval(p.x * 1.18, scroll, e, playing, 1.0) * 0.78;
    let d1 = abs(p.y - y1);
    let w1_core = exp(-d1 * 165.0);
    let w1_halo = exp(-d1 * 28.0);
    col += col_steel * (w1_core * (0.24 + 0.24 * e) + w1_halo * (0.03 + 0.04 * e));

    let y2 = wave_base_y + 0.03 + wave_eval(p.x * 0.92, scroll, e, playing, 2.0) * 0.62;
    let d2 = abs(p.y - y2);
    let w2_core = exp(-d2 * 180.0);
    let amber_boost = 0.08 + 0.34 * smoothstep(0.40, 1.0, e);
    col += col_amber * (w2_core * amber_boost);

    // --- Layer 3: Geometric Micro-Particles (3 depth layers) ---
    let pl0 = particle_layer(uv_c, aspect, 6.5, scroll, 1.0, e, playing);
    let pl1 = particle_layer(uv_c, aspect, 11.0, scroll * 1.35, 2.0, e, playing);
    let pl2 = particle_layer(uv_c, aspect, 16.5, scroll * 1.8, 3.0, e, playing);

    let p_band = 0.35 + 0.65 * smoothstep(0.02, 0.28, dy_abs);
    let p_amp = (0.20 + 0.30 * e) * p_band;

    col += mix(col_ice, col_amber, pl0.y * 0.65) * pl0.x * p_amp * 1.10;
    col += mix(col_steel, col_amber, pl1.y * 0.45) * pl1.x * p_amp * 0.78;
    col += col_cyan * pl2.x * p_amp * 0.55;

    // Gentle vignette & clamp to preserve dark legibility behind timeline clips
    col *= 0.80 + 0.20 * edge_vig;
    let out_col = min(col, vec3<f32>(0.55));
    return vec4<f32>(out_col, 1.0);
}
"#;

/// Computes a smooth, beat-reactive energy value in `0.0` (when stopped) or
/// `0.2..=1.0` (when playing) from the current playhead phase and any active
/// step notes firing on audible timeline clips.
pub fn compute_beat_energy(project: &ProjectState) -> f32 {
    if !project.is_playing {
        return 0.0;
    }

    let beat_phase = project.playhead_beats.rem_euclid(1.0);
    let beat_pulse = (-beat_phase * 5.2).exp();

    let bar_phase = project.playhead_beats.rem_euclid(BEATS_PER_BAR as f32);
    let bar_pulse = (-bar_phase * 4.0).exp() * 0.25;

    let cur_bar = (project.playhead_beats / BEATS_PER_BAR as f32)
        .floor()
        .max(0.0) as u32;
    let beat_in_bar = project.playhead_beats.rem_euclid(BEATS_PER_BAR as f32);

    let mut note_hit: f32 = 0.0;
    for clip in &project.clips {
        if cur_bar < clip.start_bar || cur_bar >= clip.end_bar() {
            continue;
        }
        if !project.is_track_audible(clip.track_id) {
            continue;
        }
        let Some(pattern) = project.pattern(clip.pattern_id) else {
            continue;
        };
        let bar_in_pattern = (cur_bar - clip.start_bar) % pattern.bars.max(1);
        let steps_per_bar = pattern.steps_per_bar.max(1);
        let step_pos = (beat_in_bar / BEATS_PER_BAR as f32) * f32::from(steps_per_bar);
        let step_in_bar = step_pos.floor() as u32 % u32::from(steps_per_bar);
        let cur_step = bar_in_pattern
            .saturating_mul(u32::from(steps_per_bar))
            .saturating_add(step_in_bar);
        let step_frac = step_pos.fract();

        if let Ok(step_u8) = u8::try_from(cur_step)
            && let Some(vel) = pattern.step_velocity(step_u8)
            && vel > 0
        {
            let vel_norm = (f32::from(vel) / 127.0).clamp(0.25, 1.0);
            let vol = project
                .track(clip.track_id)
                .map(|t| t.volume.clamp(0.0, 1.0))
                .unwrap_or(1.0);
            let note_decay = (-step_frac * 3.8).exp();
            note_hit = note_hit.max(vel_norm * vol * note_decay);
        }
    }

    (0.22 + 0.30 * beat_pulse + 0.14 * bar_pulse + 0.50 * note_hit).clamp(0.2, 1.0)
}

#[derive(Debug, Clone, Copy)]
pub struct BeatVisualizer {
    pub beat: f32,
    pub is_playing: bool,
    pub energy: f32,
}

impl<Message> shader::Program<Message> for BeatVisualizer {
    type State = ();
    type Primitive = VisualizerPrimitive;

    fn draw(
        &self,
        _state: &Self::State,
        _cursor: mouse::Cursor,
        _bounds: Rectangle,
    ) -> Self::Primitive {
        VisualizerPrimitive {
            beat: self.beat,
            is_playing: self.is_playing,
            energy: self.energy,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VisualizerPrimitive {
    beat: f32,
    is_playing: bool,
    energy: f32,
}

impl VisualizerPrimitive {
    fn encode_uniforms(&self, width: f32, height: f32) -> [u8; UNIFORM_SIZE] {
        let values = [
            width.max(1.0),
            height.max(1.0),
            self.beat,
            self.energy.clamp(0.0, 1.0),
            if self.is_playing { 1.0 } else { 0.0 },
            0.0,
            0.0,
            0.0,
        ];
        let mut bytes = [0u8; UNIFORM_SIZE];
        for (i, v) in values.iter().enumerate() {
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&v.to_ne_bytes());
        }
        bytes
    }
}

impl shader::Primitive for VisualizerPrimitive {
    type Pipeline = VisualizerPipeline;

    fn prepare(
        &self,
        pipeline: &mut Self::Pipeline,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let scale = viewport.scale_factor();
        let data = self.encode_uniforms(bounds.width * scale, bounds.height * scale);
        queue.write_buffer(&pipeline.uniform_buffer, 0, &data);
    }

    fn draw(&self, pipeline: &Self::Pipeline, render_pass: &mut wgpu::RenderPass<'_>) -> bool {
        render_pass.set_pipeline(&pipeline.pipeline);
        render_pass.set_bind_group(0, &pipeline.bind_group, &[]);
        render_pass.draw(0..3, 0..1);
        true
    }
}

pub struct VisualizerPipeline {
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

impl shader::Pipeline for VisualizerPipeline {
    fn new(device: &wgpu::Device, _queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("beat_visualizer_shader"),
            source: wgpu::ShaderSource::Wgsl(SHADER_SOURCE.into()),
        });

        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("beat_visualizer_uniforms"),
            size: UNIFORM_SIZE as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("beat_visualizer_bind_group_layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("beat_visualizer_bind_group"),
            layout: &bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("beat_visualizer_pipeline_layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("beat_visualizer_pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader_module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader_module,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview: None,
            cache: None,
        });

        Self {
            pipeline,
            uniform_buffer,
            bind_group,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_is_zero_when_stopped() {
        let mut project = ProjectState::demo_preset();
        project.is_playing = false;
        project.playhead_beats = 0.0;
        assert_eq!(compute_beat_energy(&project), 0.0);

        project.playhead_beats = 3.25;
        assert_eq!(compute_beat_energy(&project), 0.0);
    }

    #[test]
    fn energy_stays_in_range_and_pulses_on_beat_when_playing() {
        let mut project = ProjectState::demo_preset();
        project.is_playing = true;

        project.playhead_beats = 0.0;
        let on_beat = compute_beat_energy(&project);
        assert!(
            (0.2..=1.0).contains(&on_beat),
            "on_beat out of range: {on_beat}"
        );

        project.playhead_beats = 0.75;
        let off_beat = compute_beat_energy(&project);
        assert!(
            (0.2..=1.0).contains(&off_beat),
            "off_beat out of range: {off_beat}"
        );
        assert!(
            on_beat > off_beat,
            "expected downbeat energy ({on_beat}) > off-beat energy ({off_beat})"
        );
    }

    #[test]
    fn uniforms_serialize_to_32_bytes_in_expected_order() {
        let prim = VisualizerPrimitive {
            beat: 4.5,
            is_playing: true,
            energy: 0.75,
        };
        let bytes = prim.encode_uniforms(1024.0, 512.0);
        assert_eq!(bytes.len(), UNIFORM_SIZE);

        let read = |i: usize| f32::from_ne_bytes(bytes[i * 4..(i + 1) * 4].try_into().unwrap());
        assert_eq!(read(0), 1024.0);
        assert_eq!(read(1), 512.0);
        assert_eq!(read(2), 4.5);
        assert_eq!(read(3), 0.75);
        assert_eq!(read(4), 1.0);
        assert_eq!(read(5), 0.0);
        assert_eq!(read(6), 0.0);
        assert_eq!(read(7), 0.0);
    }

    #[test]
    fn two_bar_pattern_does_not_pulse_on_silent_bar_two_and_ignores_zero_velocity() {
        use beat_maker_core::{Category, ClipId, LoopPattern, PatternId, PlacedClip, StepNote};

        let mut project = ProjectState::demo_preset();
        project.clips.clear();
        let pattern = LoopPattern {
            id: PatternId(99),
            name: "Warm Pad Test".to_string(),
            category: Category::Chords,
            bars: 2,
            steps_per_bar: 16,
            color: Category::Chords.accent_rgb(),
            notes: vec![
                StepNote {
                    step: 0,
                    pitch: 60,
                    velocity: 110,
                },
                StepNote {
                    step: 16,
                    pitch: 60,
                    velocity: 0,
                },
            ],
            is_ai_generated: false,
        };
        project.patterns.push(pattern);
        let chords_track = project
            .tracks
            .iter()
            .find(|t| t.category == Category::Chords)
            .expect("demo has chords track")
            .id;
        project.clips.push(PlacedClip {
            id: ClipId(99),
            track_id: chords_track,
            pattern_id: PatternId(99),
            start_bar: 0,
            length_bars: 2,
        });
        project.is_playing = true;

        // Bar 1, beat 0 (step 0) has velocity 110 -> adds note_hit energy.
        project.playhead_beats = 0.0;
        let bar1_energy = compute_beat_energy(&project);

        // Bar 2, beat 0 (step 16) has velocity 0 -> must NOT add note_hit energy.
        project.playhead_beats = 4.0;
        let bar2_energy = compute_beat_energy(&project);

        // Baseline without any clips at beat 0.
        project.clips.clear();
        project.playhead_beats = 4.0;
        let silent_baseline = compute_beat_energy(&project);

        assert!(
            bar1_energy > silent_baseline + 0.1,
            "expected bar 1 hit ({bar1_energy}) > baseline ({silent_baseline})"
        );
        assert!(
            (bar2_energy - silent_baseline).abs() < 1e-6,
            "expected silent/zero-velocity bar 2 ({bar2_energy}) == baseline ({silent_baseline})"
        );
    }
}
