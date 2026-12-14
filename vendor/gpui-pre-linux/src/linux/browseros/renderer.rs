//! GPUI の `Scene` を CPU で塗る。
//!
//! 塗り方は gpui-pre-wgpu の `shaders.wgsl` の各 fragment shader を画素ごとに写したもので、GPU 版と同じ絵になるようにしてある
//! （角丸・枠・破線・グラデーション・影のぼかし・パス・波線・グリフの濃さの補正）。GPU の描画先と同じく
//! 乗算済みアルファで重ね、最後に不透明にして窓に渡す。
//!
//! 画面を横の帯に分け、帯ごとに全部の部品を順に塗るのを並べて回す。帯どうしは画素を共有しないので、塗る順は崩れない。

use std::sync::Arc;

use gpui::{
    AtlasTextureId, AtlasTextureKind, Background, Bounds, ContentMask, Corners, Hsla,
    LinearColorStop, MonochromeSprite, Path, PolychromeSprite, PrimitiveBatch, Quad, Rgba,
    ScaledPixels, Scene, Shadow, SubpixelSprite, TransformationMatrix, Underline,
};
use rayon::prelude::*;

use super::atlas::{CpuAtlas, Texture};

const PI: f32 = 3.1415926;
const ANTIALIAS_THRESHOLD: f32 = 0.5;

/// 画素の並び（RGBA、乗算済み）を持ち、`Scene` を塗る
pub(crate) struct Renderer {
    pub(crate) width: usize,
    pub(crate) height: usize,
    /// 塗り終えた画素（RGBA）。窓へは不透明にして渡す
    pub(crate) pixels: Vec<u8>,
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
    /// 透けてよい窓（windowserver の `argb`）。乗算していないアルファで渡す
    pub(crate) transparent: bool,
}

impl Renderer {
    pub(crate) fn new(width: usize, height: usize, transparent: bool) -> Self {
        let gamma = std::env::var("ZED_FONTS_GAMMA")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1.8_f32)
            .clamp(1.0, 2.2);
        let grayscale_enhanced_contrast = std::env::var("ZED_FONTS_GRAYSCALE_ENHANCED_CONTRAST")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(1.0_f32)
            .max(0.0);
        Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
            gamma_ratios: gpui::get_gamma_correction_ratios(gamma),
            grayscale_enhanced_contrast,
            transparent,
        }
    }

    pub(crate) fn resize(&mut self, width: usize, height: usize) {
        if (width, height) != (self.width, self.height) {
            self.width = width;
            self.height = height;
            self.pixels = vec![0; width * height * 4];
        }
    }

    /// `scene` を塗る。前の絵は消す
    pub(crate) fn draw(&mut self, scene: &Scene, atlas: &Arc<CpuAtlas>) {
        let width = self.width;
        let height = self.height;
        if width == 0 || height == 0 {
            return;
        }
        let batches: Vec<PrimitiveBatch> = scene.batches().collect();
        // `Scene` そのものはスレッドをまたげない（中の木が生のポインターを持つ）ので、塗る部品の並びだけを渡す
        let parts = Parts {
            shadows: &scene.shadows,
            quads: &scene.quads,
            paths: &scene.paths,
            underlines: &scene.underlines,
            monochrome_sprites: &scene.monochrome_sprites,
            subpixel_sprites: &scene.subpixel_sprites,
            polychrome_sprites: &scene.polychrome_sprites,
        };
        let atlas = atlas.0.lock();
        let params = Params {
            gamma_ratios: self.gamma_ratios,
            grayscale_enhanced_contrast: self.grayscale_enhanced_contrast,
        };
        let threads = rayon::current_num_threads().max(1);
        // 帯は 1 本あたり 32 行以上（細かすぎると帯ごとの部品の選り分けが重くなる）
        let rows = height.div_ceil(threads * 2).max(32);
        self.pixels
            .par_chunks_mut(rows * width * 4)
            .enumerate()
            .for_each(|(index, band)| {
                band.fill(0);
                let mut target = Target {
                    pixels: band,
                    width,
                    y0: index * rows,
                    y1: (index * rows + rows).min(height),
                };
                for batch in &batches {
                    paint_batch(&mut target, &parts, batch, &atlas.backend, &params);
                }
            });
        if self.transparent {
            // windowserver は乗算していないアルファで重ねる
            self.pixels.par_chunks_mut(4 * 1024).for_each(|chunk| {
                for pixel in chunk.chunks_exact_mut(4) {
                    let alpha = u32::from(pixel[3]);
                    if alpha != 0 && alpha != 255 {
                        for channel in &mut pixel[..3] {
                            *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                        }
                    }
                }
            });
        } else {
            // 不透明な窓。乗算済みの色は黒の上に重ねたものなので、アルファを 255 にすればそのまま見せられる
            for pixel in self.pixels.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
        }
    }
}

struct Parts<'a> {
    shadows: &'a [Shadow],
    quads: &'a [Quad],
    paths: &'a [Path<ScaledPixels>],
    underlines: &'a [Underline],
    monochrome_sprites: &'a [MonochromeSprite],
    subpixel_sprites: &'a [SubpixelSprite],
    polychrome_sprites: &'a [PolychromeSprite],
}

struct Params {
    gamma_ratios: [f32; 4],
    grayscale_enhanced_contrast: f32,
}

/// 塗る帯（画面の `y0..y1` 行）
struct Target<'a> {
    pixels: &'a mut [u8],
    width: usize,
    y0: usize,
    y1: usize,
}

impl Target<'_> {
    /// 乗算済みの `color` を `(x, y)` の画素の上に重ねる（GPU の PREMULTIPLIED_ALPHA_BLENDING）
    #[inline]
    fn blend(&mut self, x: usize, y: usize, color: [f32; 4]) {
        if color[3] <= 0.0 && color[0] <= 0.0 && color[1] <= 0.0 && color[2] <= 0.0 {
            return;
        }
        let offset = ((y - self.y0) * self.width + x) * 4;
        let pixel = &mut self.pixels[offset..offset + 4];
        let keep = 1.0 - color[3].clamp(0.0, 1.0);
        for channel in 0..4 {
            let value = color[channel] * 255.0 + f32::from(pixel[channel]) * keep;
            pixel[channel] = value.round().clamp(0.0, 255.0) as u8;
        }
    }

    #[inline]
    fn read(&self, x: usize, y: usize) -> [f32; 4] {
        let offset = ((y - self.y0) * self.width + x) * 4;
        let pixel = &self.pixels[offset..offset + 4];
        [
            f32::from(pixel[0]) / 255.0,
            f32::from(pixel[1]) / 255.0,
            f32::from(pixel[2]) / 255.0,
            f32::from(pixel[3]) / 255.0,
        ]
    }

    /// 画素の中心が `[x0, x1) × [y0, y1)` に入り、この帯と画面に収まる画素の範囲
    fn span(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(usize, usize, usize, usize)> {
        let column = |value: f32| ((value - 0.5).ceil().max(0.0) as usize).min(self.width);
        let row = |value: f32| ((value - 0.5).ceil().max(self.y0 as f32) as usize).min(self.y1);
        let (left, right) = (column(x0), column(x1));
        let (top, bottom) = (row(y0), row(y1));
        (left < right && top < bottom).then_some((left, right, top, bottom))
    }
}

fn paint_batch(
    target: &mut Target<'_>,
    scene: &Parts<'_>,
    batch: &PrimitiveBatch,
    textures: &super::atlas::CpuTextures,
    params: &Params,
) {
    match batch {
        PrimitiveBatch::Shadows(range) => {
            for shadow in &scene.shadows[range.clone()] {
                paint_shadow(target, shadow);
            }
        }
        PrimitiveBatch::Quads(range) => {
            for quad in &scene.quads[range.clone()] {
                paint_quad(target, quad);
            }
        }
        PrimitiveBatch::Paths(range) => paint_paths(target, &scene.paths[range.clone()]),
        PrimitiveBatch::Underlines(range) => {
            for underline in &scene.underlines[range.clone()] {
                paint_underline(target, underline);
            }
        }
        PrimitiveBatch::MonochromeSprites { texture_id, range } => {
            if let Some(texture) = textures.get(*texture_id) {
                for sprite in &scene.monochrome_sprites[range.clone()] {
                    paint_mono_sprite(target, sprite, texture, params);
                }
            }
        }
        PrimitiveBatch::SubpixelSprites { texture_id, range } => {
            if let Some(texture) = textures.get(*texture_id) {
                for sprite in &scene.subpixel_sprites[range.clone()] {
                    paint_subpixel_sprite(target, sprite, texture, params);
                }
            }
        }
        PrimitiveBatch::PolychromeSprites { texture_id, range } => {
            if let Some(texture) = textures.get(*texture_id) {
                for sprite in &scene.polychrome_sprites[range.clone()] {
                    paint_poly_sprite(target, sprite, texture, *texture_id);
                }
            }
        }
        // 動画の面（カメラ・画面共有）。BrowserOS では通話を使わないので来ない
        PrimitiveBatch::Surfaces(_) => {}
    }
}

// ── 形と色の計算（shaders.wgsl の関数を写したもの） ──────────────────────────────

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

fn rect(bounds: &Bounds<ScaledPixels>) -> Rect {
    Rect {
        x: bounds.origin.x.0,
        y: bounds.origin.y.0,
        w: bounds.size.width.0,
        h: bounds.size.height.0,
    }
}

fn mask(mask: &ContentMask<ScaledPixels>) -> Rect {
    rect(&mask.bounds)
}

/// `a` と `b` の重なり
fn intersect(a: Rect, b: Rect) -> Rect {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.w).min(b.x + b.w);
    let y1 = (a.y + a.h).min(b.y + b.h);
    Rect {
        x: x0,
        y: y0,
        w: (x1 - x0).max(0.0),
        h: (y1 - y0).max(0.0),
    }
}

#[derive(Clone, Copy)]
struct Radii {
    top_left: f32,
    top_right: f32,
    bottom_right: f32,
    bottom_left: f32,
}

fn radii(corners: &Corners<ScaledPixels>) -> Radii {
    Radii {
        top_left: corners.top_left.0,
        top_right: corners.top_right.0,
        bottom_right: corners.bottom_right.0,
        bottom_left: corners.bottom_left.0,
    }
}

impl Radii {
    fn is_zero(&self) -> bool {
        self.top_left == 0.0
            && self.top_right == 0.0
            && self.bottom_right == 0.0
            && self.bottom_left == 0.0
    }
}

fn saturate(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

fn mix(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

fn hsla_to_rgba(color: Hsla) -> [f32; 4] {
    let rgba = Rgba::from(color);
    [rgba.r, rgba.g, rgba.b, rgba.a]
}

fn srgb_to_linear_component(a: f32) -> f32 {
    if a < 0.04045 {
        a / 12.92
    } else {
        ((a + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_component(a: f32) -> f32 {
    if a < 0.0031308 {
        a * 12.92
    } else {
        1.055 * a.powf(1.0 / 2.4) - 0.055
    }
}

fn linear_to_srgba(color: [f32; 4]) -> [f32; 4] {
    [
        linear_to_srgb_component(color[0]),
        linear_to_srgb_component(color[1]),
        linear_to_srgb_component(color[2]),
        color[3],
    ]
}

fn srgba_to_linear(color: [f32; 4]) -> [f32; 4] {
    [
        srgb_to_linear_component(color[0]),
        srgb_to_linear_component(color[1]),
        srgb_to_linear_component(color[2]),
        color[3],
    ]
}

fn linear_srgb_to_oklab(color: [f32; 4]) -> [f32; 4] {
    let l = 0.4122214708 * color[0] + 0.5363325363 * color[1] + 0.0514459929 * color[2];
    let m = 0.2119034982 * color[0] + 0.6806995451 * color[1] + 0.1073969566 * color[2];
    let s = 0.0883024619 * color[0] + 0.2817188376 * color[1] + 0.6299787005 * color[2];
    let (l, m, s) = (l.cbrt(), m.cbrt(), s.cbrt());
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
        color[3],
    ]
}

fn oklab_to_linear_srgb(color: [f32; 4]) -> [f32; 4] {
    let l = color[0] + 0.3963377774 * color[1] + 0.2158037573 * color[2];
    let m = color[0] - 0.1055613458 * color[1] - 0.0638541728 * color[2];
    let s = color[0] - 0.0894841775 * color[1] - 1.2914855480 * color[2];
    let (l, m, s) = (l * l * l, m * m * m, s * s * s);
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
        color[3],
    ]
}

fn over(below: [f32; 4], above: [f32; 4]) -> [f32; 4] {
    let alpha = above[3] + below[3] * (1.0 - above[3]);
    if alpha <= 0.0 {
        return [0.0; 4];
    }
    let channel =
        |i: usize| (above[i] * above[3] + below[i] * below[3] * (1.0 - above[3])) / alpha;
    [channel(0), channel(1), channel(2), alpha]
}

fn gaussian(x: f32, sigma: f32) -> f32 {
    (-(x * x) / (2.0 * sigma * sigma)).exp() / ((2.0 * PI).sqrt() * sigma)
}

fn erf(v: f32) -> f32 {
    let s = v.signum();
    let a = v.abs();
    let r1 = 1.0 + (0.278393 + (0.230389 + (0.000972 + 0.078108 * a) * a) * a) * a;
    let r2 = r1 * r1;
    s - s / (r2 * r2)
}

fn blur_along_x(x: f32, y: f32, sigma: f32, corner: f32, half_size: (f32, f32)) -> f32 {
    let delta = (half_size.1 - corner - y.abs()).min(0.0);
    let curved = half_size.0 - corner + (corner * corner - delta * delta).max(0.0).sqrt();
    let scale = 0.5_f32.sqrt() / sigma;
    let low = 0.5 + 0.5 * erf((x - curved) * scale);
    let high = 0.5 + 0.5 * erf((x + curved) * scale);
    high - low
}

fn pick_corner_radius(center_to_point: (f32, f32), radii: &Radii) -> f32 {
    if center_to_point.0 < 0.0 {
        if center_to_point.1 < 0.0 {
            radii.top_left
        } else {
            radii.bottom_left
        }
    } else if center_to_point.1 < 0.0 {
        radii.top_right
    } else {
        radii.bottom_right
    }
}

fn quad_sdf_impl(corner_center_to_point: (f32, f32), corner_radius: f32) -> f32 {
    if corner_radius == 0.0 {
        corner_center_to_point.0.max(corner_center_to_point.1)
    } else {
        let outside = (corner_center_to_point.0.max(0.0)).hypot(corner_center_to_point.1.max(0.0));
        let inside = corner_center_to_point.0.max(corner_center_to_point.1).min(0.0);
        outside + inside - corner_radius
    }
}

fn quad_sdf(point: (f32, f32), bounds: Rect, radii: &Radii) -> f32 {
    let half = (bounds.w / 2.0, bounds.h / 2.0);
    let center_to_point = (point.0 - bounds.x - half.0, point.1 - bounds.y - half.1);
    let corner_radius = pick_corner_radius(center_to_point, radii);
    let corner_to_point = (center_to_point.0.abs() - half.0, center_to_point.1.abs() - half.1);
    quad_sdf_impl(
        (corner_to_point.0 + corner_radius, corner_to_point.1 + corner_radius),
        corner_radius,
    )
}

/// 乗算済みにする（shaders.wgsl の `blend_color`。描画先は乗算済み）
fn blend_color(color: [f32; 4], alpha_factor: f32) -> [f32; 4] {
    let alpha = color[3] * alpha_factor;
    [color[0] * alpha, color[1] * alpha, color[2] * alpha, alpha]
}

/// `Background` の中身。gpui は欄を crate の中に閉じているので、GPU に送るのと同じく repr(C) の並びとして読む
#[repr(C)]
#[derive(Clone, Copy)]
struct RawBackground {
    tag: u32,
    color_space: u32,
    solid: Hsla,
    gradient_angle_or_pattern_height: f32,
    colors: [LinearColorStop; 2],
    pad: u32,
}

const _: () = assert!(std::mem::size_of::<RawBackground>() == std::mem::size_of::<Background>());

fn raw_background(background: &Background) -> RawBackground {
    // SAFETY: Background は repr(C) で、欄の並びと大きさは RawBackground と同じ（上で大きさを確かめている）
    unsafe { std::mem::transmute_copy(background) }
}

/// 頂点の段で 1 回だけ決める色（shaders.wgsl の `prepare_gradient_color`）
struct PreparedBackground {
    raw: RawBackground,
    solid: [f32; 4],
    color0: [f32; 4],
    color1: [f32; 4],
}

impl PreparedBackground {
    fn new(background: &Background) -> Self {
        let raw = raw_background(background);
        let mut prepared = Self {
            raw,
            solid: [0.0; 4],
            color0: [0.0; 4],
            color1: [0.0; 4],
        };
        match raw.tag {
            1 => {
                let (color0, color1) = (
                    hsla_to_rgba(raw.colors[0].color),
                    hsla_to_rgba(raw.colors[1].color),
                );
                (prepared.color0, prepared.color1) = match raw.color_space {
                    1 => (linear_srgb_to_oklab(color0), linear_srgb_to_oklab(color1)),
                    _ => (linear_to_srgba(color0), linear_to_srgba(color1)),
                };
            }
            _ => prepared.solid = hsla_to_rgba(raw.solid),
        }
        prepared
    }

    fn is_solid(&self) -> bool {
        self.raw.tag == 0
    }

    /// `position` の色（shaders.wgsl の `gradient_color`）
    fn color(&self, position: (f32, f32), bounds: Rect) -> [f32; 4] {
        let raw = &self.raw;
        match raw.tag {
            1 => {
                let angle = raw.gradient_angle_or_pattern_height;
                let radians = (angle % 360.0 - 90.0) * PI / 180.0;
                let mut direction = (radians.cos(), radians.sin());
                if bounds.w > bounds.h {
                    direction.1 *= bounds.h / bounds.w;
                } else {
                    direction.0 *= bounds.w / bounds.h;
                }
                let half = (bounds.w / 2.0, bounds.h / 2.0);
                let center_to_point = (position.0 - bounds.x - half.0, position.1 - bounds.y - half.1);
                let length = direction.0.hypot(direction.1);
                let mut t = (center_to_point.0 * direction.0 + center_to_point.1 * direction.1) / length;
                t = if direction.0.abs() > direction.1.abs() {
                    (t + half.0) / bounds.w
                } else {
                    (t + half.1) / bounds.h
                };
                let (stop0, stop1) = (raw.colors[0].percentage, raw.colors[1].percentage);
                t = saturate((t - stop0) / (stop1 - stop0));
                let mixed = mix(self.color0, self.color1, t);
                match raw.color_space {
                    1 => oklab_to_linear_srgb(mixed),
                    _ => srgba_to_linear(mixed),
                }
            }
            2 => {
                let value = raw.gradient_angle_or_pattern_height;
                let pattern_width = (value / 65535.0) / 255.0;
                let pattern_interval = (value % 65535.0) / 255.0;
                let pattern_height = pattern_width + pattern_interval;
                let stripe_angle = PI / 4.0;
                let pattern_period = pattern_height * stripe_angle.sin();
                let relative = (position.0 - bounds.x, position.1 - bounds.y);
                // WGSL の mat2x2(c, -s, s, c) * v（列ごとの並び）
                let rotated_x = stripe_angle.cos() * relative.0 + stripe_angle.sin() * relative.1;
                let pattern = rotated_x % pattern_period;
                let distance = pattern.min(pattern_period - pattern)
                    - pattern_period * (pattern_width / pattern_height) / 2.0;
                let mut color = self.solid;
                color[3] *= saturate(0.5 - distance);
                color
            }
            3 => {
                let size = raw.gradient_angle_or_pattern_height;
                let relative = (position.0 - bounds.x, position.1 - bounds.y);
                let index = (relative.0 / size).floor() + (relative.1 / size).floor();
                let mut color = self.solid;
                color[3] *= saturate(index % 2.0);
                color
            }
            _ => self.solid,
        }
    }
}

// ── 四角（shaders.wgsl の fs_quad） ──────────────────────────────────────────────

fn paint_quad(target: &mut Target<'_>, quad: &Quad) {
    let bounds = rect(&quad.bounds);
    let area = intersect(bounds, mask(&quad.content_mask));
    let Some((left, right, top, bottom)) = target.span(area.x, area.y, area.x + area.w, area.y + area.h)
    else {
        return;
    };
    let background = PreparedBackground::new(&quad.background);
    let radii = radii(&quad.corner_radii);
    let borders = [
        quad.border_widths.top.0,
        quad.border_widths.right.0,
        quad.border_widths.bottom.0,
        quad.border_widths.left.0,
    ];
    let unrounded = radii.is_zero();
    let borderless = borders.iter().all(|width| *width == 0.0);

    // 角丸も枠も無い単色の四角は、同じ色で埋めるだけ
    if unrounded && borderless && background.is_solid() {
        let color = blend_color(background.solid, 1.0);
        for y in top..bottom {
            for x in left..right {
                target.blend(x, y, color);
            }
        }
        return;
    }

    let border_color = hsla_to_rgba(quad.border_color);
    let dashed = quad.border_style == gpui::BorderStyle::Dashed;
    for y in top..bottom {
        for x in left..right {
            let position = (x as f32 + 0.5, y as f32 + 0.5);
            let color = quad_color(
                position,
                bounds,
                &background,
                &radii,
                borders,
                border_color,
                dashed,
                unrounded,
                borderless,
            );
            target.blend(x, y, color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn quad_color(
    position: (f32, f32),
    bounds: Rect,
    background: &PreparedBackground,
    radii: &Radii,
    borders: [f32; 4],
    border_color: [f32; 4],
    dashed: bool,
    unrounded: bool,
    borderless: bool,
) -> [f32; 4] {
    let [border_top, border_right, border_bottom, border_left] = borders;
    let background_color = background.color(position, bounds);
    if borderless && unrounded {
        return blend_color(background_color, 1.0);
    }

    let size = (bounds.w, bounds.h);
    let half_size = (size.0 / 2.0, size.1 / 2.0);
    let point = (position.0 - bounds.x, position.1 - bounds.y);
    let center_to_point = (point.0 - half_size.0, point.1 - half_size.1);
    let corner_radius = pick_corner_radius(center_to_point, radii);
    let border = (
        if center_to_point.0 < 0.0 { border_left } else { border_right },
        if center_to_point.1 < 0.0 { border_top } else { border_bottom },
    );
    let reduced_border = (
        if border.0 == 0.0 { -ANTIALIAS_THRESHOLD } else { border.0 },
        if border.1 == 0.0 { -ANTIALIAS_THRESHOLD } else { border.1 },
    );
    let corner_to_point = (center_to_point.0.abs() - half_size.0, center_to_point.1.abs() - half_size.1);
    let corner_center_to_point = (corner_to_point.0 + corner_radius, corner_to_point.1 + corner_radius);
    let is_near_rounded_corner = corner_center_to_point.0 >= 0.0 && corner_center_to_point.1 >= 0.0;
    let straight = (corner_to_point.0 + reduced_border.0, corner_to_point.1 + reduced_border.1);
    let is_beyond_inner_straight_border = straight.0 > 0.0 || straight.1 > 0.0;
    let is_within_inner_straight_border =
        straight.0 < -ANTIALIAS_THRESHOLD && straight.1 < -ANTIALIAS_THRESHOLD;
    if is_within_inner_straight_border && !is_near_rounded_corner {
        return blend_color(background_color, 1.0);
    }

    let outer_sdf = quad_sdf_impl(corner_center_to_point, corner_radius);
    let inner_sdf = if corner_center_to_point.0 <= 0.0 || corner_center_to_point.1 <= 0.0 {
        -straight.0.max(straight.1)
    } else if is_beyond_inner_straight_border {
        -1.0
    } else if reduced_border.0 == reduced_border.1 {
        -(outer_sdf + reduced_border.0)
    } else {
        let ellipse = (
            (corner_radius - reduced_border.0).max(0.0),
            (corner_radius - reduced_border.1).max(0.0),
        );
        quarter_ellipse_sdf(corner_center_to_point, ellipse)
    };
    let border_sdf = inner_sdf.max(outer_sdf);

    let mut color = background_color;
    if border_sdf < ANTIALIAS_THRESHOLD {
        let mut border_color = border_color;
        if dashed {
            border_color[3] *= dash_factor(
                point,
                size,
                center_to_point,
                corner_center_to_point,
                corner_radius,
                is_near_rounded_corner,
                radii,
                borders,
                unrounded,
            );
        }
        let blended_border = over(background_color, border_color);
        color = mix(background_color, blended_border, saturate(ANTIALIAS_THRESHOLD - inner_sdf));
    }
    blend_color(color, saturate(ANTIALIAS_THRESHOLD - outer_sdf))
}

/// 破線の枠の濃さ（shaders.wgsl の fs_quad の `border_style == 1` の段）
#[allow(clippy::too_many_arguments)]
fn dash_factor(
    point: (f32, f32),
    size: (f32, f32),
    center_to_point: (f32, f32),
    corner_center_to_point: (f32, f32),
    corner_radius: f32,
    is_near_rounded_corner: bool,
    radii: &Radii,
    borders: [f32; 4],
    unrounded: bool,
) -> f32 {
    let [w_t, w_r, w_b, w_l] = borders;
    let dash_length_per_width = 2.0;
    let dash_gap_per_width = 1.0;
    let dash_period_per_width = dash_length_per_width + dash_gap_per_width;
    let dv_numerator = 1.0 / dash_period_per_width;
    let t;
    let mut max_t;
    let dash_velocity;
    if unrounded {
        let is_horizontal = corner_center_to_point.0 < corner_center_to_point.1;
        let dashed_border = (w_b.max(w_t), w_r.max(w_l));
        let border_width = if is_horizontal { dashed_border.0 } else { dashed_border.1 };
        dash_velocity = dv_numerator / border_width;
        t = if is_horizontal { point.0 } else { point.1 } * dash_velocity;
        max_t = if is_horizontal { size.0 } else { size.1 } * dash_velocity;
    } else {
        let (r_tr, r_br, r_bl, r_tl) = (radii.top_right, radii.bottom_right, radii.bottom_left, radii.top_left);
        let velocity = |width: f32| if width <= 0.0 { 0.0 } else { dv_numerator / width };
        let (dv_t, dv_r, dv_b, dv_l) = (velocity(w_t), velocity(w_r), velocity(w_b), velocity(w_l));
        let s_t = (size.0 - r_tl - r_tr) * dv_t;
        let s_r = (size.1 - r_tr - r_br) * dv_r;
        let s_b = (size.0 - r_br - r_bl) * dv_b;
        let s_l = (size.1 - r_bl - r_tl) * dv_l;
        let cv_tr = corner_dash_velocity(dv_t, dv_r);
        let cv_br = corner_dash_velocity(dv_b, dv_r);
        let cv_bl = corner_dash_velocity(dv_b, dv_l);
        let cv_tl = corner_dash_velocity(dv_t, dv_l);
        let c_tr = r_tr * (PI / 2.0) * cv_tr;
        let c_br = r_br * (PI / 2.0) * cv_br;
        let c_bl = r_bl * (PI / 2.0) * cv_bl;
        let c_tl = r_tl * (PI / 2.0) * cv_tl;
        let upto_tr = s_t;
        let upto_r = upto_tr + c_tr;
        let upto_br = upto_r + s_r;
        let upto_b = upto_br + c_br;
        let upto_bl = upto_b + s_b;
        let upto_l = upto_bl + c_bl;
        let upto_tl = upto_l + s_l;
        max_t = upto_tl + c_tl;
        if is_near_rounded_corner {
            let corner_t = corner_center_to_point.1.atan2(corner_center_to_point.0) * corner_radius;
            if center_to_point.0 >= 0.0 {
                if center_to_point.1 < 0.0 {
                    dash_velocity = cv_tr;
                    t = upto_r - corner_t * dash_velocity;
                } else {
                    dash_velocity = cv_br;
                    t = upto_br + corner_t * dash_velocity;
                }
            } else if center_to_point.1 >= 0.0 {
                dash_velocity = cv_bl;
                t = upto_l - corner_t * dash_velocity;
            } else {
                dash_velocity = cv_tl;
                t = upto_tl + corner_t * dash_velocity;
            }
        } else {
            let is_horizontal = corner_center_to_point.0 < corner_center_to_point.1;
            if is_horizontal {
                if center_to_point.1 < 0.0 {
                    dash_velocity = dv_t;
                    t = (point.0 - r_tl) * dash_velocity;
                } else {
                    dash_velocity = dv_b;
                    t = upto_bl - (point.0 - r_bl) * dash_velocity;
                }
            } else if center_to_point.0 < 0.0 {
                dash_velocity = dv_l;
                t = upto_tl - (point.1 - r_tl) * dash_velocity;
            } else {
                dash_velocity = dv_r;
                t = upto_r + (point.1 - r_tr) * dash_velocity;
            }
        }
    }
    let dash_length = dash_length_per_width / dash_period_per_width;
    let desired_dash_gap = dash_gap_per_width / dash_period_per_width;
    let _ = desired_dash_gap;
    if unrounded {
        max_t -= dash_length;
    }
    if max_t >= 1.0 {
        let dash_count = max_t.floor();
        let dash_period = max_t / dash_count;
        dash_alpha(t, dash_period, dash_length, dash_velocity)
    } else if unrounded {
        let dash_gap = max_t - dash_length;
        if dash_gap > 0.0 {
            dash_alpha(t, dash_length + dash_gap, dash_length, dash_velocity)
        } else {
            1.0
        }
    } else {
        1.0
    }
}

fn corner_dash_velocity(dv1: f32, dv2: f32) -> f32 {
    if dv1 == 0.0 {
        dv2
    } else if dv2 == 0.0 {
        dv1
    } else {
        dv1.min(dv2)
    }
}

fn dash_alpha(t: f32, period: f32, length: f32, dash_velocity: f32) -> f32 {
    let half_period = period / 2.0;
    let half_length = length / 2.0;
    let centered = fmod(t + half_period - half_length, period) - half_period;
    let signed_distance = centered.abs() - half_length;
    saturate(ANTIALIAS_THRESHOLD - signed_distance / dash_velocity)
}

fn quarter_ellipse_sdf(point: (f32, f32), radii: (f32, f32)) -> f32 {
    let circle = (point.0 / radii.0, point.1 / radii.1);
    let unit_circle_sdf = circle.0.hypot(circle.1) - 1.0;
    unit_circle_sdf * (radii.0 + radii.1) * -0.5
}

fn fmod(a: f32, b: f32) -> f32 {
    a - b * (a / b).trunc()
}

// ── 影（shaders.wgsl の fs_shadow） ─────────────────────────────────────────────

fn paint_shadow(target: &mut Target<'_>, shadow: &Shadow) {
    let bounds = rect(&shadow.bounds);
    let blur = shadow.blur_radius.0;
    let inset = shadow.inset != 0;
    let geometry = if inset {
        rect(&shadow.element_bounds)
    } else {
        let margin = 3.0 * blur;
        Rect {
            x: bounds.x - margin,
            y: bounds.y - margin,
            w: bounds.w + 2.0 * margin,
            h: bounds.h + 2.0 * margin,
        }
    };
    let area = intersect(geometry, mask(&shadow.content_mask));
    let Some((left, right, top, bottom)) = target.span(area.x, area.y, area.x + area.w, area.y + area.h)
    else {
        return;
    };
    let color = hsla_to_rgba(shadow.color);
    let corner_radii = radii(&shadow.corner_radii);
    let element = rect(&shadow.element_bounds);
    let element_radii = radii(&shadow.element_corner_radii);
    let half_size = (bounds.w / 2.0, bounds.h / 2.0);
    let center = (bounds.x + half_size.0, bounds.y + half_size.1);
    for y in top..bottom {
        for x in left..right {
            let position = (x as f32 + 0.5, y as f32 + 0.5);
            let center_to_point = (position.0 - center.0, position.1 - center.1);
            let corner_radius = pick_corner_radius(center_to_point, &corner_radii);
            let mut alpha = if blur == 0.0 {
                saturate(0.5 - quad_sdf(position, bounds, &corner_radii))
            } else {
                let low = center_to_point.1 - half_size.1;
                let high = center_to_point.1 + half_size.1;
                let start = (-3.0 * blur).clamp(low, high);
                let end = (3.0 * blur).clamp(low, high);
                let step = (end - start) / 4.0;
                let mut sample_y = start + step * 0.5;
                let mut alpha = 0.0;
                for _ in 0..4 {
                    let along = blur_along_x(
                        center_to_point.0,
                        center_to_point.1 - sample_y,
                        blur,
                        corner_radius,
                        half_size,
                    );
                    alpha += along * gaussian(sample_y, blur) * step;
                    sample_y += step;
                }
                alpha
            };
            if inset {
                alpha = 1.0 - alpha;
                alpha *= saturate(0.5 - quad_sdf(position, element, &element_radii));
            }
            target.blend(x, y, blend_color(color, alpha));
        }
    }
}

// ── 下線（shaders.wgsl の fs_underline） ─────────────────────────────────────────

fn paint_underline(target: &mut Target<'_>, underline: &Underline) {
    let bounds = rect(&underline.bounds);
    let area = intersect(bounds, mask(&underline.content_mask));
    let Some((left, right, top, bottom)) = target.span(area.x, area.y, area.x + area.w, area.y + area.h)
    else {
        return;
    };
    let color = hsla_to_rgba(underline.color);
    // SAFETY: PaddedBool32 は u32 を 1 つ包んだもの
    let wavy: u32 = unsafe { std::mem::transmute_copy(&underline.wavy) };
    let thickness = underline.thickness.0;
    for y in top..bottom {
        for x in left..right {
            if wavy == 0 {
                target.blend(x, y, blend_color(color, color[3]));
                continue;
            }
            let position = (x as f32 + 0.5, y as f32 + 0.5);
            let half_thickness = thickness * 0.5;
            let st = (
                (position.0 - bounds.x) / bounds.h,
                (position.1 - bounds.y) / bounds.h - 0.5,
            );
            let frequency = PI * 2.0 * thickness / bounds.h;
            let amplitude = (thickness * 0.8) / bounds.h;
            let sine = (st.0 * frequency).sin() * amplitude;
            let d_sine = (st.0 * frequency).cos() * amplitude * frequency;
            let distance = (st.1 - sine) / (1.0 + d_sine * d_sine).sqrt();
            let distance_in_pixels = distance * bounds.h;
            let from_top = distance_in_pixels - half_thickness;
            let from_bottom = distance_in_pixels + half_thickness;
            let alpha = saturate(0.5 - (-from_bottom).max(from_top));
            target.blend(x, y, blend_color(color, alpha * color[3]));
        }
    }
}

// ── 絵（グリフ・SVG・画像） ──────────────────────────────────────────────────────

/// 置き場の絵を `(u, v)`（絵の画素の座標、端は 0 と幅）で双線形に読む。読むのは `channels` バイトの画素
fn sample(texture: &Texture, u: f32, v: f32, channels: usize) -> [f32; 4] {
    let (width, height) = (texture.width, texture.height);
    if width == 0 || height == 0 {
        return [0.0; 4];
    }
    let x = (u - 0.5).clamp(0.0, (width - 1) as f32);
    let y = (v - 0.5).clamp(0.0, (height - 1) as f32);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let texel = |tx: usize, ty: usize| -> [f32; 4] {
        let offset = (ty * width + tx) * channels;
        let mut value = [0.0; 4];
        for (channel, slot) in value.iter_mut().enumerate().take(channels) {
            *slot = f32::from(texture.bytes.get(offset + channel).copied().unwrap_or(0)) / 255.0;
        }
        value
    };
    if fx == 0.0 && fy == 0.0 {
        return texel(x0, y0);
    }
    let top = mix(texel(x0, y0), texel(x1, y0), fx);
    let bottom = mix(texel(x0, y1), texel(x1, y1), fx);
    mix(top, bottom, fy)
}

/// 絵を置く四角を画面の上へ写す変換。単位でなければ、画面の画素から絵の上の位置へ戻すための逆を持つ
struct Placement {
    bounds: Rect,
    /// 画面 = M·点 + t（`TransformationMatrix` の行ごとの並び）の逆。単位なら `None`
    inverse: Option<([[f32; 2]; 2], [f32; 2])>,
    /// 画面の上で絵が覆う範囲
    covered: Rect,
}

impl Placement {
    fn new(bounds: Rect, transformation: &TransformationMatrix) -> Self {
        let m = transformation.rotation_scale;
        let t = transformation.translation;
        let identity = m == [[1.0, 0.0], [0.0, 1.0]] && t == [0.0, 0.0];
        if identity {
            return Self {
                bounds,
                inverse: None,
                covered: bounds,
            };
        }
        let apply = |x: f32, y: f32| (m[0][0] * x + m[0][1] * y + t[0], m[1][0] * x + m[1][1] * y + t[1]);
        let corners = [
            apply(bounds.x, bounds.y),
            apply(bounds.x + bounds.w, bounds.y),
            apply(bounds.x, bounds.y + bounds.h),
            apply(bounds.x + bounds.w, bounds.y + bounds.h),
        ];
        let x0 = corners.iter().map(|c| c.0).fold(f32::INFINITY, f32::min);
        let y0 = corners.iter().map(|c| c.1).fold(f32::INFINITY, f32::min);
        let x1 = corners.iter().map(|c| c.0).fold(f32::NEG_INFINITY, f32::max);
        let y1 = corners.iter().map(|c| c.1).fold(f32::NEG_INFINITY, f32::max);
        let determinant = m[0][0] * m[1][1] - m[0][1] * m[1][0];
        let inverse = (determinant.abs() > f32::EPSILON).then(|| {
            (
                [
                    [m[1][1] / determinant, -m[0][1] / determinant],
                    [-m[1][0] / determinant, m[0][0] / determinant],
                ],
                t,
            )
        });
        Self {
            bounds,
            inverse,
            covered: Rect {
                x: x0,
                y: y0,
                w: x1 - x0,
                h: y1 - y0,
            },
        }
    }

    /// 画面の点を、絵を置く四角の中の割合（0〜1）に戻す。四角の外なら `None`
    fn unit(&self, position: (f32, f32)) -> Option<(f32, f32)> {
        let local = match &self.inverse {
            None => position,
            Some((inverse, t)) => {
                let (x, y) = (position.0 - t[0], position.1 - t[1]);
                (inverse[0][0] * x + inverse[0][1] * y, inverse[1][0] * x + inverse[1][1] * y)
            }
        };
        let u = (local.0 - self.bounds.x) / self.bounds.w;
        let v = (local.1 - self.bounds.y) / self.bounds.h;
        ((0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)).then_some((u, v))
    }
}

/// グリフの濃さの補正（shaders.wgsl の `apply_contrast_and_gamma_correction`）
fn corrected_alpha(sample: f32, color: [f32; 4], params: &Params) -> f32 {
    let brightness = 0.30 * color[0] + 0.59 * color[1] + 0.11 * color[2];
    let multiplier = saturate(4.0 * (0.75 - brightness));
    let k = params.grayscale_enhanced_contrast * multiplier;
    let contrasted = sample * (k + 1.0) / (sample * k + 1.0);
    let g = params.gamma_ratios;
    let brightness_adjustment = g[0] * brightness + g[1];
    let correction = brightness_adjustment * contrasted + (g[2] * brightness + g[3]);
    contrasted + contrasted * (1.0 - contrasted) * correction
}

fn paint_mono_sprite(target: &mut Target<'_>, sprite: &MonochromeSprite, texture: &Texture, params: &Params) {
    paint_glyph(
        target,
        rect(&sprite.bounds),
        &sprite.transformation,
        mask(&sprite.content_mask),
        hsla_to_rgba(sprite.color),
        texture,
        1,
        params,
    );
}

/// サブピクセルのグリフ。BrowserOS では使わないと言っている（`is_subpixel_rendering_supported`）が、来たら単色として塗る
fn paint_subpixel_sprite(target: &mut Target<'_>, sprite: &SubpixelSprite, texture: &Texture, params: &Params) {
    paint_glyph(
        target,
        rect(&sprite.bounds),
        &sprite.transformation,
        mask(&sprite.content_mask),
        hsla_to_rgba(sprite.color),
        texture,
        4,
        params,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_glyph(
    target: &mut Target<'_>,
    bounds: Rect,
    transformation: &TransformationMatrix,
    clip: Rect,
    color: [f32; 4],
    texture: &Texture,
    channels: usize,
    params: &Params,
) {
    let placement = Placement::new(bounds, transformation);
    let area = intersect(placement.covered, clip);
    let Some((left, right, top, bottom)) = target.span(area.x, area.y, area.x + area.w, area.y + area.h)
    else {
        return;
    };
    let (tile_w, tile_h) = (texture.width as f32, texture.height as f32);
    for y in top..bottom {
        for x in left..right {
            let position = (x as f32 + 0.5, y as f32 + 0.5);
            let Some((u, v)) = placement.unit(position) else {
                continue;
            };
            let texel = sample(texture, u * tile_w, v * tile_h, channels);
            let coverage = if channels == 1 {
                texel[0]
            } else {
                (texel[0] + texel[1] + texel[2]) / 3.0
            };
            if coverage <= 0.0 {
                continue;
            }
            let alpha = corrected_alpha(coverage, color, params);
            target.blend(x, y, blend_color(color, alpha));
        }
    }
}

fn paint_poly_sprite(target: &mut Target<'_>, sprite: &PolychromeSprite, texture: &Texture, _id: AtlasTextureId) {
    debug_assert_eq!(texture.kind, AtlasTextureKind::Polychrome);
    let bounds = rect(&sprite.bounds);
    let area = intersect(bounds, mask(&sprite.content_mask));
    let Some((left, right, top, bottom)) = target.span(area.x, area.y, area.x + area.w, area.y + area.h)
    else {
        return;
    };
    let corner_radii = radii(&sprite.corner_radii);
    let rounded = !corner_radii.is_zero();
    // SAFETY: PaddedBool32 は u32 を 1 つ包んだもの
    let grayscale: u32 = unsafe { std::mem::transmute_copy(&sprite.grayscale) };
    let (tile_w, tile_h) = (texture.width as f32, texture.height as f32);
    for y in top..bottom {
        for x in left..right {
            let position = (x as f32 + 0.5, y as f32 + 0.5);
            let u = (position.0 - bounds.x) / bounds.w * tile_w;
            let v = (position.1 - bounds.y) / bounds.h * tile_h;
            // 置き場は BGRA
            let bgra = sample(texture, u, v, 4);
            let mut color = [bgra[2], bgra[1], bgra[0], bgra[3]];
            if color[3] <= 0.0 {
                continue;
            }
            if grayscale != 0 {
                let gray = 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2];
                color = [gray, gray, gray, color[3]];
            }
            let edge = if rounded {
                saturate(0.5 - quad_sdf(position, bounds, &corner_radii))
            } else {
                1.0
            };
            target.blend(x, y, blend_color(color, sprite.opacity * edge));
        }
    }
}

// ── パス（shaders.wgsl の fs_path_rasterization と fs_path） ─────────────────────

/// 4 倍のマルチサンプル（GPU 版のパスの MSAA と同じ数）。画素の中の標本の位置
const SAMPLES: [(f32, f32); 4] = [(0.375, 0.125), (0.875, 0.375), (0.125, 0.625), (0.625, 0.875)];

fn paint_paths(target: &mut Target<'_>, paths: &[Path<ScaledPixels>]) {
    // 帯の中で塗る範囲（パスの外接矩形の和）に、パスをまとめて下書きしてから重ねる（GPU 版の中間のテクスチャ）
    let mut union: Option<Rect> = None;
    for path in paths {
        let bounds = rect(&path.clipped_bounds());
        union = Some(match union {
            None => bounds,
            Some(u) => {
                let x0 = u.x.min(bounds.x);
                let y0 = u.y.min(bounds.y);
                let x1 = (u.x + u.w).max(bounds.x + bounds.w);
                let y1 = (u.y + u.h).max(bounds.y + bounds.h);
                Rect { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
            }
        });
    }
    let Some(union) = union else { return };
    let Some((left, right, top, bottom)) =
        target.span(union.x.floor(), union.y.floor(), (union.x + union.w).ceil() + 1.0, (union.y + union.h).ceil() + 1.0)
    else {
        return;
    };
    let draft_width = right - left;
    let mut draft = vec![[0.0_f32; 4]; draft_width * (bottom - top)];

    for path in paths {
        let clip = rect(&path.clipped_bounds());
        let background = PreparedBackground::new(&path.color);
        for triangle in path.vertices.chunks_exact(3) {
            let p: Vec<(f32, f32)> = triangle.iter().map(|v| (v.xy_position.x.0, v.xy_position.y.0)).collect();
            let st: Vec<(f32, f32)> = triangle.iter().map(|v| (v.st_position.x, v.st_position.y)).collect();
            let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
            if area.abs() < f32::EPSILON {
                continue;
            }
            // st は画面の上で線形（三角形ごとに一定の傾き）
            let ds_dx = ((st[1].0 - st[0].0) * (p[2].1 - p[0].1) - (st[2].0 - st[0].0) * (p[1].1 - p[0].1)) / area;
            let ds_dy = ((st[2].0 - st[0].0) * (p[1].0 - p[0].0) - (st[1].0 - st[0].0) * (p[2].0 - p[0].0)) / area;
            let dt_dx = ((st[1].1 - st[0].1) * (p[2].1 - p[0].1) - (st[2].1 - st[0].1) * (p[1].1 - p[0].1)) / area;
            let dt_dy = ((st[2].1 - st[0].1) * (p[1].0 - p[0].0) - (st[1].1 - st[0].1) * (p[2].0 - p[0].0)) / area;
            let st_at = |x: f32, y: f32| {
                (
                    st[0].0 + ds_dx * (x - p[0].0) + ds_dy * (y - p[0].1),
                    st[0].1 + dt_dx * (x - p[0].0) + dt_dy * (y - p[0].1),
                )
            };
            let inside = |x: f32, y: f32| {
                let edge = |a: (f32, f32), b: (f32, f32)| (b.0 - a.0) * (y - a.1) - (b.1 - a.1) * (x - a.0);
                let (e0, e1, e2) = (edge(p[0], p[1]), edge(p[1], p[2]), edge(p[2], p[0]));
                if area > 0.0 {
                    e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0
                } else {
                    e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0
                }
            };
            let x0 = p.iter().map(|q| q.0).fold(f32::INFINITY, f32::min).max(clip.x);
            let y0 = p.iter().map(|q| q.1).fold(f32::INFINITY, f32::min).max(clip.y);
            let x1 = p.iter().map(|q| q.0).fold(f32::NEG_INFINITY, f32::max).min(clip.x + clip.w);
            let y1 = p.iter().map(|q| q.1).fold(f32::NEG_INFINITY, f32::max).min(clip.y + clip.h);
            let column = |value: f32| (value.floor().max(left as f32) as usize).min(right);
            let row = |value: f32| (value.floor().max(top as f32) as usize).min(bottom);
            let (cx0, cx1, cy0, cy1) = (column(x0), (column(x1) + 1).min(right), row(y0), (row(y1) + 1).min(bottom));
            let gradient_small = ds_dx.hypot(ds_dy) < 0.001;
            for y in cy0..cy1 {
                for x in cx0..cx1 {
                    let covered = SAMPLES
                        .iter()
                        .filter(|(sx, sy)| {
                            let (px, py) = (x as f32 + sx, y as f32 + sy);
                            px >= clip.x && px <= clip.x + clip.w && py >= clip.y && py <= clip.y + clip.h && inside(px, py)
                        })
                        .count();
                    if covered == 0 {
                        continue;
                    }
                    let center = (x as f32 + 0.5, y as f32 + 0.5);
                    let alpha = if gradient_small {
                        1.0
                    } else {
                        let (s, t) = st_at(center.0, center.1);
                        let gradient = (2.0 * s * ds_dx - dt_dx, 2.0 * s * ds_dy - dt_dy);
                        let f = s * s - t;
                        saturate(0.5 - f / gradient.0.hypot(gradient.1))
                    };
                    let color = background.color(center, clip);
                    let weight = covered as f32 / SAMPLES.len() as f32;
                    let a = color[3] * alpha * weight;
                    let source = [color[0] * a, color[1] * a, color[2] * a, a];
                    // 色は One / OneMinusSrcAlpha、アルファは One / One で足す（GPU 版の paths_blend）
                    let slot = &mut draft[(y - top) * draft_width + (x - left)];
                    for channel in 0..3 {
                        slot[channel] = source[channel] + slot[channel] * (1.0 - source[3]);
                    }
                    slot[3] = (slot[3] + source[3]).min(1.0);
                }
            }
        }
    }

    for y in top..bottom {
        for x in left..right {
            let color = draft[(y - top) * draft_width + (x - left)];
            if color[3] > 0.0 {
                let _ = target.read(x, y);
                target.blend(x, y, color);
            }
        }
    }
}
