use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use eframe::egui;
use eframe::egui_glow::CallbackFn;
use eframe::glow::{self, HasContext as _};

use super::{MilkPaletteId, MilkPreset, TAU};

const MAX_SIM_PIXELS: i64 = 2_000_000;
const WAVE_SAMPLES: usize = 128;
const BAND_SAMPLES: usize = 64;

const VERTEX_SHADER: &str = r#"
out vec2 v_uv;

void main() {
    vec2 pos = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
    v_uv = pos;
    gl_Position = vec4(pos * 2.0 - 1.0, 0.0, 1.0);
}
"#;

const SIM_FRAGMENT: &str = r#"
uniform sampler2D u_prev;
uniform vec2 u_res;
uniform float u_time;
uniform float u_dt;
uniform float u_bass;
uniform float u_mid;
uniform float u_treble;
uniform float u_level;
uniform float u_beat;
uniform uint u_frame_slot;
uniform uint u_row_slot;
uniform int u_preset;
uniform int u_rainbow;
uniform vec3 u_stops[6];
uniform int u_wave_len;
uniform int u_bands_len;
uniform float u_wave[128];
uniform float u_bands[64];

out vec4 out_color;

float wave_at(float t01) {
    if (u_wave_len <= 0) {
        return 0.0;
    }
    float pos = clamp(t01, 0.0, 1.0) * float(u_wave_len - 1);
    int idx = min(int(pos + 0.5), u_wave_len - 1);
    return u_wave[idx];
}

float band_at(int index) {
    if (u_bands_len <= 0) {
        return 0.0;
    }
    int idx = clamp(index, 0, u_bands_len - 1);
    return clamp(u_bands[idx], 0.0, 1.0);
}

float band_u(float t01) {
    if (u_bands_len <= 0) {
        return 0.0;
    }
    int idx = int(clamp(t01, 0.0, 1.0) * float(u_bands_len - 1) + 0.5);
    return clamp(u_bands[clamp(idx, 0, u_bands_len - 1)], 0.0, 1.0);
}

vec3 palette_sample(float phase) {
    float p = phase - float(int(phase));
    if (p < 0.0) {
        p += 1.0;
    }
    if (u_rainbow != 0) {
        float h6 = p * 6.0;
        int sector = int(h6);
        float frac = h6 - float(sector);
        float s = 0.82;
        float v = 1.0;
        float pp = v * (1.0 - s);
        float q = v * (1.0 - s * frac);
        float t = v * (1.0 - s * (1.0 - frac));
        int sec = sector % 6;
        if (sec < 0) {
            sec += 6;
        }
        if (sec == 0) return vec3(v, t, pp);
        if (sec == 1) return vec3(q, v, pp);
        if (sec == 2) return vec3(pp, v, t);
        if (sec == 3) return vec3(pp, q, v);
        if (sec == 4) return vec3(t, pp, v);
        return vec3(v, pp, q);
    }
    float scaled = p * 5.0;
    int index = min(int(scaled), 4);
    float frac = scaled - float(index);
    return mix(u_stops[index], u_stops[index + 1], frac);
}

float smoothstep_f(float edge0, float edge1, float x) {
    float t = clamp((x - edge0) / (edge1 - edge0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

vec3 sample_prev(vec2 p) {
    float aspect = u_res.x / u_res.y;
    float u = p.x / (2.0 * aspect) + 0.5;
    float v_cpu = p.y * 0.5 + 0.5;
    if (u < 0.0 || u >= 1.0 || v_cpu < 0.0 || v_cpu >= 1.0) {
        return vec3(0.0);
    }
    return texture(u_prev, vec2(u, 1.0 - v_cpu)).rgb;
}

uint hash_u32(uint x, uint y) {
    uint h = x * 374761393u + y * 668265263u;
    h = (h ^ (h >> 13u)) * 1274126177u;
    h ^= h >> 16u;
    return h;
}

float hash01(uint x, uint y) {
    return float(hash_u32(x, y) & 0x00ffffffu) / 16777216.0;
}

float tri_wave(float x) {
    return 1.0 - abs(fract(x) * 2.0 - 1.0);
}

float seg_dist(vec2 p, vec2 a, vec2 b) {
    vec2 pa = p - a;
    vec2 ba = b - a;
    float h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
    return length(pa - ba * h);
}

vec3 shade(vec3 prev, vec3 emit, float intensity, float decay) {
    return clamp(prev * decay + emit * intensity, 0.0, 6.0);
}

void main() {
    float aspect = u_res.x / u_res.y;
    float px = (gl_FragCoord.x / u_res.x * 2.0 - 1.0) * aspect;
    float py = 1.0 - gl_FragCoord.y / u_res.y * 2.0;
    float t = u_time;
    vec3 color;

    if (u_preset == 0) {
        float decay = exp(-u_dt * 1.15);
        float zoom = exp(-u_dt * (0.03 + u_bass * 0.55 + u_beat * 0.55));
        float angle = u_dt * (0.03 + u_mid * 0.9 + u_beat * 0.35);
        float sin_a = sin(angle);
        float cos_a = cos(angle);
        float warp = 0.03 + u_bass * 0.10 + u_beat * 0.06;
        float boost = u_level * 2.2 + u_beat * 0.9;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = wave_at(x01);
        float rx = px * cos_a + py * sin_a;
        float ry = -px * sin_a + py * cos_a;
        float sx = rx * zoom + sin(ry * 3.1 + t * 0.9 + band * 2.4 + wave * 1.6) * (warp + band * 0.10);
        float sy = ry * zoom + sin(rx * 2.7 - t * 0.7 + band * 1.6) * warp;
        vec3 prev = sample_prev(vec2(sx, sy));

        float r = sqrt(px * px + py * py);
        float field = clamp((sin(px * 2.15 + t * 0.75)
            + sin(py * 1.95 - t * 0.62)
            + sin((px + py) * 1.55 + t * 0.48)
            + sin(r * 2.7 - t * 1.5 + u_bass * 2.2 + band * 3.0)) * 0.25 + 0.5 + (band - 0.35) * 0.30, 0.0, 1.0);
        float blobs = smoothstep_f(0.5, 0.86, field);
        float center = exp(-r * r * 1.6) * (0.05 + u_bass * 0.9 + u_beat * 0.85);
        float intensity = (blobs * (0.25 + band * 0.9 + u_level * 0.35) + center) * boost * 0.17;
        vec3 emit = palette_sample(field * 0.62 + t * 0.045 + u_bass * 0.12 + band * 0.22 + abs(wave) * 0.15);
        color = shade(prev, emit, intensity, decay);
    } else if (u_preset == 1) {
        float decay = exp(-u_dt * 7.0);
        float zoom = exp(-u_dt * (0.03 + u_bass * 0.45 + u_beat * 0.7));
        float spin = u_dt * (0.05 + u_treble * 1.4 + u_beat * 0.9);
        float boost = u_level * 2.2 + u_beat;
        float r2 = px * px + py * py;
        float r = sqrt(r2);
        float a = atan(py, px);
        float twist = spin + r * u_dt * 0.35;
        float sin_t = sin(twist);
        float cos_t = cos(twist);
        float sx = (px * cos_t + py * sin_t) * zoom;
        float sy = (-px * sin_t + py * cos_t) * zoom;
        vec3 prev = sample_prev(vec2(sx, sy));

        float ring_band = band_u(min(r * 0.55, 1.0));
        float wave = abs(wave_at(clamp(a / TAU_F + 0.5, 0.0, 1.0)));
        float spoke_gate = smoothstep_f(0.04, 0.2, r);
        float spiral = a * 3.0 * spoke_gate;
        float ring_base = max(0.0, sin(r * 11.0 + spiral - t * 4.5 + u_bass * 2.0 + ring_band * 4.0) * 0.5 + 0.5);
        float ring = pow(ring_base, 8.0);
        float spoke_base = max(0.0, sin(a * 6.0 + r * 2.5 + t * 1.2 + wave * 2.5) * 0.5 + 0.5);
        float spokes = pow(spoke_base, 2.0) * spoke_gate;
        float center = exp(-r2 * 6.0) * (0.05 + u_beat * 1.2 + u_bass * 0.5);
        float depth = 1.0 / (1.0 + r2 * 0.2);
        float intensity = (ring * (0.25 + ring_band * 1.0) * (0.55 + spokes * 0.45)
            + spokes * (wave * 0.55 + ring_band * 0.3) + center) * boost * 0.3 * depth;
        vec3 emit = palette_sample(r * 0.42 - t * 0.09 + a * 0.16 + u_bass * 0.18 + ring_band * 0.25);
        color = shade(prev, emit, intensity, decay);
    } else if (u_preset == 2) {
        float half_angle = TAU_F / 12.0;
        float period = half_angle * 2.0;
        float decay = exp(-u_dt * 1.0);
        float zoom = exp(-u_dt * (0.03 + u_bass * 0.5 + u_beat * 0.6));
        float spin = t * 0.25;
        float boost = u_level * 2.2 + u_beat;
        float r = sqrt(px * px + py * py);
        float a = atan(py, px);
        float folded = a - float(int(a / period)) * period;
        if (folded < 0.0) {
            folded += period;
        }
        if (folded > half_angle) {
            folded = half_angle * 2.0 - folded;
        }
        float sample_angle = folded + spin;
        float sx = cos(sample_angle) * r * zoom;
        float sy = sin(sample_angle) * r * zoom;
        vec3 prev = sample_prev(vec2(sx, sy));

        float t01 = clamp(folded / half_angle, 0.0, 1.0);
        float wave = abs(wave_at(t01));
        float band = band_u(t01);
        float rays_base = max(0.0, sin(folded * 14.0 + t * 1.2 + band * 2.5) * 0.5 + 0.5);
        float rays = pow(rays_base, 2.0);
        float rings_base = max(0.0, sin(r * 4.2 - t * 1.8 + band * 2.0) * 0.5 + 0.5);
        float rings = pow(rings_base, 4.0);
        float intensity = (rings * (0.15 + band * 0.9) + rays * (0.10 + wave * 1.3 + band * 0.8)) * boost * 0.15;
        vec3 emit = palette_sample(t01 * 0.55 + r * 0.3 + t * 0.055 + u_beat * 0.08 + band * 0.15);
        color = shade(prev, emit, intensity, decay);
    } else if (u_preset == 3) {
        int x = int(gl_FragCoord.x);
        int y_cpu = int(u_res.y) - 1 - int(gl_FragCoord.y);
        int blocks_w = max((int(u_res.x) + 3) / 4, 1);
        int by = y_cpu / 4;
        int bx = x / 4;
        float global_shift = (hash01(u_frame_slot, 7u) - 0.5) * 0.08;
        float decay = exp(-u_dt * 1.9);
        float boost = u_level * 1.7 + u_beat * 1.0;
        float row_jitter =
            (hash01(uint(by) * 2654435761u ^ u_row_slot, 3u) - 0.5) * 0.05;
        float noise = hash01(
            uint(by) * 9277u ^ uint(bx) * 26699u,
            u_frame_slot
        );
        float band = band_at(bx * u_bands_len / blocks_w);
        float active_threshold = min(band * 0.95 + u_level * 0.35 + u_beat * 0.3, 1.0);
        float block_emit = noise < active_threshold ? (0.25 + noise * 1.25) * boost : 0.0;
        float wave = abs(wave_at(float(x) / u_res.x));
        float wave_emit = wave > 0.32 ? (wave - 0.32) * 1.8 : 0.0;
        float intensity = (block_emit + wave_emit * 0.8) * 0.16;
        vec3 emit = palette_sample(noise * 0.85 + wave * 0.15);
        vec3 prev = sample_prev(vec2(px + global_shift, py + row_jitter));
        color = shade(prev, emit, intensity, decay);
    } else if (u_preset == 4) {
        float decay = exp(-u_dt * 0.85);
        float zoom = exp(-u_dt * (0.02 + u_bass * 0.4 + u_beat * 0.5));
        float boost = u_level * 2.2 + u_beat * 0.8;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = wave_at(x01);
        float step_p = 2.0 / u_res.y;
        vec2 q = vec2(px, py) * zoom + vec2(wave * 0.22, band * 0.20);
        vec3 c0 = sample_prev(q);
        vec3 cx1 = sample_prev(q + vec2(step_p, 0.0));
        vec3 cx2 = sample_prev(q - vec2(step_p, 0.0));
        vec3 cy1 = sample_prev(q + vec2(0.0, step_p));
        vec3 cy2 = sample_prev(q - vec2(0.0, step_p));
        vec3 blurred = (c0 * 2.0 + cx1 + cx2 + cy1 + cy2) / 6.0;
        float field = sin(q.x * 3.1 + sin(q.y * 2.3 + t * 0.4) * 1.4 + t * 0.3)
            * sin(q.y * 3.7 - sin(q.x * 2.8 - t * 0.35) * 1.2 - t * 0.22);
        float spots = smoothstep_f(0.35, 0.85, field + u_bass * 0.35 + band * 0.55);
        float intensity = spots * boost * 0.13;
        vec3 emit = palette_sample(field * 0.5 + t * 0.04 + band * 0.25);
        color = clamp(blurred * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 5) {
        float decay = exp(-u_dt * 2.6);
        float boost = u_level * 2.2 + u_beat * 0.7;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = abs(wave_at(x01));
        float speed = max(0.10 + 0.30 * sin(px * 2.3 + t * 0.45), 0.05)
            + u_bass * 0.7 + band * 0.9 + u_beat * 0.5;
        float sx = px + sin(py * 4.0 + t * 0.6 + wave * 2.0) * (0.03 + band * 0.08)
            + sin(px * 3.6 + t * 0.7) * (0.04 + u_bass * 0.05 + band * 0.06);
        float sy = py + u_dt * speed;
        vec3 prev = sample_prev(vec2(sx, sy));
        float stream = pow(max(sin(px * 6.0 + sin(py * 2.4 + t * 0.5) * 0.9) * 0.5 + 0.5, 0.0), 4.0);
        float bead = pow(max(sin(py * 10.0 + t * 1.1 + sin(px * 3.0) * 1.2) * 0.5 + 0.5, 0.0), 12.0);
        float intensity = (stream * (0.20 + band * 0.9) + bead * (0.25 + wave * 1.1)
            + wave * (0.10 + band * 0.35)) * boost * 0.16;
        vec3 emit = palette_sample(py * 0.35 + px * 0.15 + t * 0.06 + band * 0.18);
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 6) {
        float decay = exp(-u_dt * 1.35);
        float zoom = exp(-u_dt * (0.02 + u_bass * 0.25 + u_beat * 0.4));
        float boost = u_level * 2.2 + u_beat * 0.7;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = abs(wave_at(x01));
        float wave_x = sin(px * 2.2 + t * 0.85 + wave * 1.5)
            * (0.02 + u_bass * 0.10 + band * 0.12 + wave * 0.10);
        float wave_y = sin(py * 3.1 - t * 0.7 + band * 2.0) * (0.02 + band * 0.06);
        vec3 prev = sample_prev(vec2(px + wave_y, py + wave_x) * zoom);
        float field = sin(px * 1.8 + sin(py * 2.1 + t * 0.5) * 1.3 + t * 0.4) * 0.5
            + sin(py * 2.6 - t * 0.33 + px * 0.8) * 0.5;
        float foam = smoothstep_f(0.55, 0.92, field * 0.5 + 0.5 + band * 0.25);
        float crest = pow(max(field * 0.5 + 0.5, 0.0), 6.0);
        float intensity = (foam * (0.25 + band * 0.9) + crest * (0.15 + wave * 0.8)
            + wave * foam * 0.5) * boost * 0.14;
        vec3 emit = palette_sample(field * 0.3 + py * 0.12 + t * 0.035 + band * 0.2);
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 7) {
        float decay = exp(-u_dt * 1.25);
        float zoom = exp(-u_dt * (0.02 + u_bass * 0.3 + u_beat * 0.5));
        float boost = u_level * 2.2 + u_beat * 0.7;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = abs(wave_at(x01));
        vec2 c = vec2(sin(t * 0.5) * aspect * 0.35, cos(t * 0.37) * 0.35);
        vec2 delta = vec2(px, py) - c;
        float dist = length(delta);
        float ripple = sin(dist * 16.0 - t * 4.5 + u_bass * 2.5 + band * 3.0) * exp(-dist * 1.2);
        float bend = ripple * (0.02 + u_mid * 0.05 + band * 0.08 + wave * 0.05) / (dist + 0.0001);
        vec3 prev = sample_prev(vec2(px, py) * zoom + delta * bend);
        float rings = pow(max(sin(dist * 14.0 - t * 4.2 + band * 2.5) * 0.5 + 0.5, 0.0), 8.0) * exp(-dist * 0.9);
        float blob = smoothstep_f(0.45, 0.85, sin(px * 2.4 + t * 0.6) * sin(py * 2.8 - t * 0.5) * 0.5 + 0.5);
        float intensity = (rings * (0.25 + u_bass * 0.5 + band * 0.9)
            + blob * (0.08 + wave * 0.5 + band * 0.25)) * boost * 0.16;
        vec3 emit = palette_sample(dist * 0.28 - t * 0.05 + blob * 0.22 + band * 0.18);
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 8) {
        float decay = exp(-u_dt * 1.0);
        float boost = u_level * 2.2 + u_beat * 0.7;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = abs(wave_at(x01));
        float r2 = px * px + py * py;
        float r = sqrt(r2) + 0.0001;
        float twist = u_dt * (0.03 + u_mid * 0.7 + u_beat * 0.4) * (0.35 + r * 0.65);
        float sin_a = sin(twist);
        float cos_a = cos(twist);
        float rx = px * cos_a + py * sin_a;
        float ry = -px * sin_a + py * cos_a;
        float lens = 1.0 / (1.0 + r2 * (0.20 + u_bass * 0.25 + u_beat * 0.2));
        float zoom = exp(-u_dt * (0.02 + u_bass * 0.25 + u_beat * 0.4));
        float bend = zoom * (0.85 + 0.25 * lens);
        vec3 prev = sample_prev(vec2(rx * bend + wave * 0.15, ry * bend + band * 0.12));
        float angle = atan(py, px);
        float sweep = sin(r * 9.0 - t * 1.3 + angle * 2.0 + band * 3.0) * 0.5 + 0.5;
        float rings = pow(max(sweep, 0.0), 10.0);
        float grid = pow(clamp(sin(px * 4.0 + t * 0.4 + band * 2.0) * sin(py * 4.0 - t * 0.3), 0.0, 1.0), 4.0);
        float intensity = (rings * (0.2 + band * 1.1) + grid * (0.15 + wave * 0.9)) * boost * 0.15;
        vec3 emit = palette_sample(r * 0.3 + angle * 0.08 + t * 0.04 + band * 0.2);
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 9) {
        float decay = exp(-u_dt * 2.2);
        float boost = u_level * 2.2 + u_beat * 0.7;
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = abs(wave_at(x01));
        float row_speed = max(0.10 + 0.55 * sin(py * 5.0 + t * 0.6 + sin(px * 1.5) * 0.8 + wave * 1.5), 0.05)
            + band * 1.1 + u_beat * 0.6;
        float sx = px + u_dt * row_speed * (1.0 + u_bass * 1.3);
        vec3 prev = sample_prev(vec2(sx, py));
        float streak = pow(max(sin(py * 22.0 + sin(px * 2.2 + t * 0.5) * 2.5 + t * 1.5 + band * 2.0) * 0.5 + 0.5, 0.0), 10.0);
        float intensity = (streak * (0.15 + wave * 1.0 + band * 0.8) + wave * (0.10 + band * 0.4)) * boost * 0.17;
        vec3 emit = palette_sample(py * 0.3 + t * 0.08 + wave * 0.18 + band * 0.12);
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else if (u_preset == 10) {
        float decay = exp(-u_dt * 2.2);
        float boost = (u_level * 1.9 + u_beat * 0.6) * 0.32;
        vec3 emit = vec3(0.0);
        for (int i = 0; i < 8; i++) {
            float fi = float(i);
            float band = band_u(fi / 7.0);
            float vx = 0.24 + fract(fi * 0.137 + 0.11) * 0.32;
            float vy = 0.20 + fract(fi * 0.311 + 0.43) * 0.34;
            float ox = fract(fi * 0.618 + 0.07);
            float oy = fract(fi * 0.414 + 0.53);
            float hue = fract(fi * 0.193 + 0.21);
            float base_radius = 0.055 + fract(fi * 0.271 + 0.33) * 0.035;
            float cx = (tri_wave(t * (vx + band * 0.25) + ox) * 2.0 - 1.0) * aspect * 0.9;
            float cy = (tri_wave(t * (vy + band * 0.20) + oy) * 2.0 - 1.0) * 0.9;
            float radius = max(base_radius + u_bass * 0.045 + u_beat * 0.035 + band * 0.055, 0.02);
            vec3 orb_color = palette_sample(hue + t * 0.02 + band * 0.1);
            float dist2 = (px - cx) * (px - cx) + (py - cy) * (py - cy);
            float glow = exp(-dist2 * 2.6 / (radius * radius));
            float core = 1.0 - smoothstep_f(radius * 0.35, radius, sqrt(dist2));
            emit += orb_color * (glow * 0.3 + core * 0.85) * (0.25 + band * 1.15);
        }
        vec3 prev = sample_prev(vec2(px, py));
        color = clamp(prev * decay + emit * boost, 0.0, 6.0);
    } else if (u_preset == 11) {
        float decay = exp(-u_dt * 1.5);
        float boost = (u_level * 2.0 + u_beat * 0.7) * 0.26;
        vec3 emit = vec3(0.0);
        for (int i = 0; i < 6; i++) {
            float fi = float(i);
            float band = band_u(fi / 5.0);
            float cx = sin(t * (0.21 + 0.05 * fract(fi * 0.3)) + fi * 1.7) * aspect * 0.32;
            float cy = cos(t * (0.27 + 0.04 * fract(fi * 0.43)) + fi * 2.3) * 0.32;
            float angle = t * (0.35 + 0.25 * fract(fi * 0.57)) + fi * 0.9 + u_mid * 0.8 + band * 1.2;
            float stick_len = 0.18 + 0.22 * fract(fi * 0.71) + u_treble * 0.25 + band * 0.45 + u_beat * 0.15;
            vec2 dir = vec2(cos(angle), sin(angle)) * stick_len;
            vec2 center = vec2(cx, cy);
            float dist = seg_dist(vec2(px, py), center + dir, center - dir);
            vec3 stick_color = palette_sample(fract(fi * 0.17 + 0.1 + t * 0.015) + band * 0.12);
            float glow = exp(-dist * dist * 70.0);
            float core = 1.0 - smoothstep_f(0.0, 0.035, dist);
            emit += stick_color * (glow * 0.4 + core * 0.75) * (0.25 + band * 1.15);
        }
        vec3 prev = sample_prev(vec2(px, py));
        color = clamp(prev * decay + emit * boost, 0.0, 6.0);
    } else if (u_preset == 12) {
        float decay = exp(-u_dt * 2.8);
        float boost = u_level * 1.9 + u_beat * 0.8;
        float cols = 18.0;
        float vt = 0.5 - py * 0.5;
        float cell_row = max(floor(vt * 28.0), 0.0);
        float cell_v = (cell_row + 0.5) / 28.0;
        uint cell_u = uint(cell_row);
        float uv_x = clamp(px / (2.0 * aspect) + 0.5, 0.0, 1.0);
        float ci = min(floor(uv_x * cols), cols - 1.0);
        float in_col = fract(uv_x * cols);
        uint cu = uint(ci);
        float band = band_at(int(floor(ci * float(u_bands_len) / cols)));
        float speed = 0.15 + hash01(cu, 11u) * 0.4 + u_mid * 0.5 + band * 1.3;
        float fall = fract(t * speed * 0.22 + hash01(cu, 23u)) * 1.5 - 0.25;
        float d = fall - cell_v;
        float trail = (d >= 0.0 && d < 0.65) ? pow(1.0 - d / 0.65, 2.0) : 0.0;
        float head = (d >= 0.0 && d < 0.06) ? 1.0 : 0.0;
        float gate = hash01(cu * 73856093u ^ cell_u * 19349663u, 3u);
        float cell_on = gate > 0.3 ? 1.0 : 0.0;
        float gap = (in_col > 0.16 && in_col < 0.84) ? 1.0 : 0.0;
        float intensity = (trail * (0.15 + band * 1.3) + head * (0.3 + band * 1.2)) * cell_on * gap * boost * 0.34;
        vec3 emit = palette_sample(0.15 + ci * 0.043 + max(d, 0.0) * 0.35 + band * 0.15);
        vec3 prev = sample_prev(vec2(px, py));
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    } else {
        float decay = exp(-u_dt * 1.5);
        float boost = u_level * 2.2 + u_beat * 0.7;
        float cr = 0.36 + 0.08 * sin(t * 0.23) + (u_bass - 0.3) * 0.12 + u_beat * 0.06;
        float ci_c = 0.42 * cos(t * 0.19) - 0.12 + (u_mid - 0.3) * 0.12;
        float rot = t * 0.06;
        float sr = sin(rot);
        float rc = cos(rot);
        float scale = max(1.45 - u_bass * 0.35 - u_beat * 0.25, 0.9);
        float x01 = gl_FragCoord.x / u_res.x;
        float band = band_u(x01);
        float wave = wave_at(x01);
        vec2 z = vec2(px * rc + py * sr, -px * sr + py * rc) / scale + vec2(wave * 0.22, band * 0.20);
        float trap = 1.0;
        float orbit = 0.0;
        float escaped = 10.0;
        for (int i = 0; i < 10; i++) {
            z = vec2(z.x * z.x - z.y * z.y + cr, 2.0 * z.x * z.y + ci_c);
            float magnitude = dot(z, z);
            trap = min(trap, abs(z.x * z.y));
            orbit += 1.0 / (1.0 + magnitude);
            escaped = float(i + 1);
            if (magnitude > 16.0) {
                break;
            }
        }
        float smooth_i = escaped / 10.0;
        float filaments = 1.0 - smoothstep_f(0.0, 0.16, trap);
        float intensity = (filaments * 0.7
            + min(orbit / 10.0, 1.0) * 0.5
            + smooth_i * (1.0 - smooth_i) * 2.0)
            * (0.35 + band * 1.0 + u_level * 0.5) * boost * 0.16;
        vec3 emit = palette_sample(0.12 + smooth_i * 0.5 + trap * 0.1 + t * 0.03 + band * 0.2);
        vec3 prev = sample_prev(vec2(px, py));
        color = clamp(prev * decay + emit * intensity, 0.0, 6.0);
    }

    out_color = vec4(color, 1.0);
}
"#;

const PRESENT_FRAGMENT: &str = r#"
uniform sampler2D u_tex;

in vec2 v_uv;
out vec4 out_color;

void main() {
    vec3 c = clamp(texture(u_tex, v_uv).rgb, 0.0, 6.0);
    vec3 tone = clamp(c * 1.3 / (1.0 + c * 0.85), 0.0, 1.0);
    out_color = vec4(tone, 1.0);
}
"#;

pub(super) struct GpuFrame {
    pub preset: MilkPreset,
    pub palette: MilkPaletteId,
    pub time: f32,
    pub dt: f32,
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
    pub level: f32,
    pub beat: f32,
    pub frame_index: u64,
    pub wave: Vec<f32>,
    pub bands: Vec<f32>,
}

#[derive(Default)]
pub(super) struct MilkdropGpu {
    state: Arc<Mutex<GpuState>>,
    failed: Arc<AtomicBool>,
}

#[derive(Default)]
struct GpuState {
    resources: Option<Resources>,
    pending: Option<GpuFrame>,
}

impl MilkdropGpu {
    pub fn is_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn submit(&self, frame: GpuFrame) {
        if self.is_failed() {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.pending = Some(frame);
        }
    }

    pub fn callback(&self, rect: egui::Rect) -> egui::PaintCallback {
        let state = Arc::clone(&self.state);
        let failed = Arc::clone(&self.failed);
        egui::PaintCallback {
            rect,
            callback: Arc::new(CallbackFn::new(move |info, painter| {
                if failed.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(mut state) = state.lock() else {
                    return;
                };
                if let Err(err) = state.paint(info, painter) {
                    tracing::error!(error = %err, "Milkdrop GPU renderer failed, falling back to CPU");
                    failed.store(true, Ordering::Relaxed);
                }
            })),
        }
    }
}

struct Resources {
    sim_program: glow::Program,
    present_program: glow::Program,
    vao: glow::VertexArray,
    textures: [glow::Texture; 2],
    fbos: [glow::Framebuffer; 2],
    width: i32,
    height: i32,
    front: usize,
    last_look: Option<(MilkPreset, MilkPaletteId)>,
    sim: SimUniforms,
    present: PresentUniforms,
}

struct SimUniforms {
    prev: Option<glow::UniformLocation>,
    res: Option<glow::UniformLocation>,
    time: Option<glow::UniformLocation>,
    dt: Option<glow::UniformLocation>,
    bass: Option<glow::UniformLocation>,
    mid: Option<glow::UniformLocation>,
    treble: Option<glow::UniformLocation>,
    level: Option<glow::UniformLocation>,
    beat: Option<glow::UniformLocation>,
    frame_slot: Option<glow::UniformLocation>,
    row_slot: Option<glow::UniformLocation>,
    preset: Option<glow::UniformLocation>,
    rainbow: Option<glow::UniformLocation>,
    stops: Option<glow::UniformLocation>,
    wave_len: Option<glow::UniformLocation>,
    bands_len: Option<glow::UniformLocation>,
    wave: Option<glow::UniformLocation>,
    bands: Option<glow::UniformLocation>,
}

struct PresentUniforms {
    tex: Option<glow::UniformLocation>,
}

impl GpuState {
    fn paint(
        &mut self,
        info: egui::PaintCallbackInfo,
        painter: &eframe::egui_glow::Painter,
    ) -> Result<(), String> {
        let gl = painter.gl();
        let viewport = info.viewport_in_pixels();
        let (width, height) = sim_resolution(viewport.width_px, viewport.height_px);
        let frame = self.pending.take();

        let resized = self
            .resources
            .as_ref()
            .is_none_or(|resources| resources.width != width || resources.height != height);
        if resized {
            if let Some(resources) = self.resources.take() {
                resources.destroy(gl);
            }
            self.resources = Some(Resources::new(gl, width, height)?);
        }

        let result = match self.resources.as_mut() {
            Some(resources) => {
                if let Some(frame) = frame.as_ref() {
                    resources.simulate(gl, frame)?;
                }
                resources.present(
                    gl,
                    painter.intermediate_fbo(),
                    viewport.left_px,
                    viewport.from_bottom_px,
                    viewport.width_px,
                    viewport.height_px,
                )
            }
            None => Ok(()),
        };
        // Always hand the framebuffer back to egui, even on failure.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
        }
        result
    }
}

impl Resources {
    fn new(gl: &glow::Context, width: i32, height: i32) -> Result<Self, String> {
        let version = gl.version();
        if version.is_embedded {
            if version.major < 3 {
                return Err(format!(
                    "OpenGL ES {} is too old for the Milkdrop shader (need 3.0+)",
                    version.major
                ));
            }
        } else if version.major < 3 || (version.major == 3 && version.minor < 3) {
            return Err(format!(
                "OpenGL {}.{} is too old for the Milkdrop shader (need 3.3+)",
                version.major, version.minor
            ));
        }
        let prefix = if version.is_embedded {
            "#version 300 es\nprecision highp float;\nprecision highp int;\n"
        } else {
            "#version 330 core\n"
        };
        let sim_fragment = SIM_FRAGMENT.replace("TAU_F", &format!("{TAU:.9}"));
        let sim_program = link_program(
            gl,
            &format!("{prefix}{VERTEX_SHADER}"),
            &format!("{prefix}{sim_fragment}"),
        )?;
        let present_program = match link_program(
            gl,
            &format!("{prefix}{VERTEX_SHADER}"),
            &format!("{prefix}{PRESENT_FRAGMENT}"),
        ) {
            Ok(program) => program,
            Err(err) => {
                unsafe { gl.delete_program(sim_program) };
                return Err(err);
            }
        };

        let vao = unsafe { gl.create_vertex_array() }?;
        let textures = [
            create_texture(gl, width, height)?,
            create_texture(gl, width, height)?,
        ];
        let fbos = [
            match create_fbo(gl, textures[0], width, height) {
                Ok(fbo) => fbo,
                Err(err) => {
                    unsafe {
                        for texture in textures {
                            gl.delete_texture(texture);
                        }
                        gl.delete_vertex_array(vao);
                        gl.delete_program(sim_program);
                        gl.delete_program(present_program);
                    }
                    return Err(err);
                }
            },
            create_fbo(gl, textures[1], width, height)?,
        ];

        let sim = unsafe {
            SimUniforms {
                prev: gl.get_uniform_location(sim_program, "u_prev"),
                res: gl.get_uniform_location(sim_program, "u_res"),
                time: gl.get_uniform_location(sim_program, "u_time"),
                dt: gl.get_uniform_location(sim_program, "u_dt"),
                bass: gl.get_uniform_location(sim_program, "u_bass"),
                mid: gl.get_uniform_location(sim_program, "u_mid"),
                treble: gl.get_uniform_location(sim_program, "u_treble"),
                level: gl.get_uniform_location(sim_program, "u_level"),
                beat: gl.get_uniform_location(sim_program, "u_beat"),
                frame_slot: gl.get_uniform_location(sim_program, "u_frame_slot"),
                row_slot: gl.get_uniform_location(sim_program, "u_row_slot"),
                preset: gl.get_uniform_location(sim_program, "u_preset"),
                rainbow: gl.get_uniform_location(sim_program, "u_rainbow"),
                stops: gl.get_uniform_location(sim_program, "u_stops[0]"),
                wave_len: gl.get_uniform_location(sim_program, "u_wave_len"),
                bands_len: gl.get_uniform_location(sim_program, "u_bands_len"),
                wave: gl.get_uniform_location(sim_program, "u_wave[0]"),
                bands: gl.get_uniform_location(sim_program, "u_bands[0]"),
            }
        };
        let present = unsafe {
            PresentUniforms {
                tex: gl.get_uniform_location(present_program, "u_tex"),
            }
        };

        Ok(Self {
            sim_program,
            present_program,
            vao,
            textures,
            fbos,
            width,
            height,
            front: 0,
            last_look: None,
            sim,
            present,
        })
    }

    fn destroy(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbos[0]);
            gl.delete_framebuffer(self.fbos[1]);
            gl.delete_texture(self.textures[0]);
            gl.delete_texture(self.textures[1]);
            gl.delete_vertex_array(self.vao);
            gl.delete_program(self.sim_program);
            gl.delete_program(self.present_program);
        }
    }

    fn simulate(&mut self, gl: &glow::Context, frame: &GpuFrame) -> Result<(), String> {
        let source = self.front;
        let target = 1 - self.front;
        let look = (frame.preset, frame.palette);
        let reset = self.last_look != Some(look);
        self.last_look = Some(look);

        let mut wave = [0.0_f32; WAVE_SAMPLES];
        let wave_len = frame.wave.len().min(WAVE_SAMPLES);
        wave[..wave_len].copy_from_slice(&frame.wave[..wave_len]);
        let mut bands = [0.0_f32; BAND_SAMPLES];
        let bands_len = frame.bands.len().min(BAND_SAMPLES);
        bands[..bands_len].copy_from_slice(&frame.bands[..bands_len]);

        let stops = palette_stops(frame.palette);
        let preset = match frame.preset {
            MilkPreset::Plasma | MilkPreset::Random => 0,
            MilkPreset::Vortex => 1,
            MilkPreset::Kaleido => 2,
            MilkPreset::Static => 3,
            MilkPreset::Reaction => 4,
            MilkPreset::Ooze => 5,
            MilkPreset::Tides => 6,
            MilkPreset::Pond => 7,
            MilkPreset::Curve => 8,
            MilkPreset::Drag => 9,
            MilkPreset::Orbs => 10,
            MilkPreset::Glow => 11,
            MilkPreset::Matrix => 12,
            MilkPreset::Fractal => 13,
        };
        let rainbow = i32::from(matches!(frame.palette, MilkPaletteId::Rainbow));
        let frame_slot = (frame.frame_index / 2) as u32;
        let row_slot = (frame.frame_index / 3) as u32;

        unsafe {
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            if reset {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbos[source]));
                gl.clear_color(0.0, 0.0, 0.0, 0.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbos[target]));
            gl.viewport(0, 0, self.width, self.height);
            gl.use_program(Some(self.sim_program));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[source]));

            gl.uniform_1_i32(self.sim.prev.as_ref(), 0);
            gl.uniform_2_f32(self.sim.res.as_ref(), self.width as f32, self.height as f32);
            gl.uniform_1_f32(self.sim.time.as_ref(), frame.time);
            gl.uniform_1_f32(self.sim.dt.as_ref(), frame.dt);
            gl.uniform_1_f32(self.sim.bass.as_ref(), frame.bass);
            gl.uniform_1_f32(self.sim.mid.as_ref(), frame.mid);
            gl.uniform_1_f32(self.sim.treble.as_ref(), frame.treble);
            gl.uniform_1_f32(self.sim.level.as_ref(), frame.level);
            gl.uniform_1_f32(self.sim.beat.as_ref(), frame.beat);
            gl.uniform_1_u32(self.sim.frame_slot.as_ref(), frame_slot);
            gl.uniform_1_u32(self.sim.row_slot.as_ref(), row_slot);
            gl.uniform_1_i32(self.sim.preset.as_ref(), preset);
            gl.uniform_1_i32(self.sim.rainbow.as_ref(), rainbow);
            gl.uniform_3_f32_slice(self.sim.stops.as_ref(), &stops);
            gl.uniform_1_i32(self.sim.wave_len.as_ref(), wave_len as i32);
            gl.uniform_1_i32(self.sim.bands_len.as_ref(), bands_len as i32);
            gl.uniform_1_f32_slice(self.sim.wave.as_ref(), &wave);
            gl.uniform_1_f32_slice(self.sim.bands.as_ref(), &bands);

            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        self.front = target;
        Ok(())
    }

    fn present(
        &self,
        gl: &glow::Context,
        target_fbo: Option<glow::Framebuffer>,
        left_px: i32,
        from_bottom_px: i32,
        width_px: i32,
        height_px: i32,
    ) -> Result<(), String> {
        unsafe {
            gl.enable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.bind_framebuffer(glow::FRAMEBUFFER, target_fbo);
            gl.viewport(left_px, from_bottom_px, width_px.max(1), height_px.max(1));
            gl.use_program(Some(self.present_program));
            gl.bind_vertex_array(Some(self.vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.textures[self.front]));
            gl.uniform_1_i32(self.present.tex.as_ref(), 0);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
        Ok(())
    }
}

fn sim_resolution(width_px: i32, height_px: i32) -> (i32, i32) {
    let width = width_px.max(8) as i64;
    let height = height_px.max(8) as i64;
    let pixels = width * height;
    if pixels <= MAX_SIM_PIXELS {
        return (width as i32, height as i32);
    }
    let scale = (MAX_SIM_PIXELS as f64 / pixels as f64).sqrt();
    let width = ((width as f64 * scale).round() as i64).max(8);
    let height = ((height as f64 * scale).round() as i64).max(8);
    (width as i32, height as i32)
}

fn palette_stops(palette: MilkPaletteId) -> [f32; 18] {
    let stops = palette.stops();
    let mut out = [0.0_f32; 18];
    for (index, stop) in stops.iter().enumerate() {
        out[index * 3..index * 3 + 3].copy_from_slice(stop);
    }
    out
}

fn create_texture(gl: &glow::Context, width: i32, height: i32) -> Result<glow::Texture, String> {
    unsafe {
        let texture = gl.create_texture()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA16F as i32,
            width,
            height,
            0,
            glow::RGBA,
            glow::FLOAT,
            glow::PixelUnpackData::Slice(None),
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MIN_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_MAG_FILTER,
            glow::LINEAR as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_S,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.tex_parameter_i32(
            glow::TEXTURE_2D,
            glow::TEXTURE_WRAP_T,
            glow::CLAMP_TO_EDGE as i32,
        );
        gl.bind_texture(glow::TEXTURE_2D, None);
        Ok(texture)
    }
}

fn create_fbo(
    gl: &glow::Context,
    texture: glow::Texture,
    width: i32,
    height: i32,
) -> Result<glow::Framebuffer, String> {
    unsafe {
        let fbo = gl.create_framebuffer()?;
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
        if status != glow::FRAMEBUFFER_COMPLETE {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.delete_framebuffer(fbo);
            return Err(format!(
                "Milkdrop framebuffer is incomplete (status 0x{status:x}, {width}x{height})"
            ));
        }
        gl.clear_color(0.0, 0.0, 0.0, 0.0);
        gl.clear(glow::COLOR_BUFFER_BIT);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        Ok(fbo)
    }
}

fn compile_shader(gl: &glow::Context, kind: u32, source: &str) -> Result<glow::Shader, String> {
    unsafe {
        let shader = gl.create_shader(kind)?;
        gl.shader_source(shader, source);
        gl.compile_shader(shader);
        if gl.get_shader_compile_status(shader) {
            Ok(shader)
        } else {
            let log = gl.get_shader_info_log(shader);
            gl.delete_shader(shader);
            Err(format!("Milkdrop shader compile error: {log}"))
        }
    }
}

fn link_program(
    gl: &glow::Context,
    vertex_source: &str,
    fragment_source: &str,
) -> Result<glow::Program, String> {
    let vertex = compile_shader(gl, glow::VERTEX_SHADER, vertex_source)?;
    let fragment = match compile_shader(gl, glow::FRAGMENT_SHADER, fragment_source) {
        Ok(shader) => shader,
        Err(err) => {
            unsafe { gl.delete_shader(vertex) };
            return Err(err);
        }
    };
    unsafe {
        let program = match gl.create_program() {
            Ok(program) => program,
            Err(err) => {
                gl.delete_shader(vertex);
                gl.delete_shader(fragment);
                return Err(err);
            }
        };
        gl.attach_shader(program, vertex);
        gl.attach_shader(program, fragment);
        gl.link_program(program);
        let linked = gl.get_program_link_status(program);
        let log = if linked {
            String::new()
        } else {
            gl.get_program_info_log(program)
        };
        gl.detach_shader(program, vertex);
        gl.detach_shader(program, fragment);
        gl.delete_shader(vertex);
        gl.delete_shader(fragment);
        if linked {
            Ok(program)
        } else {
            gl.delete_program(program);
            Err(format!("Milkdrop shader link error: {log}"))
        }
    }
}
