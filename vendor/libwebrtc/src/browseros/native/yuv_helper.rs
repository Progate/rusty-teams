//! libyuv の代わりの、素朴な Rust の色変換。BT.601（映像の標準）。
//! 名前の ARGB / ABGR は libyuv と同じく「リトルエンディアンで読んだ並び」で、
//! メモリ上は ARGB が B,G,R,A、ABGR が R,G,B,A の順。

use crate::video_frame::VideoFormatType;

fn clamp(value: i32) -> u8 {
    value.clamp(0, 255) as u8
}

fn yuv_to_rgb(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = y as i32 - 16;
    let d = u as i32 - 128;
    let e = v as i32 - 128;
    let c = 298 * c;
    (
        clamp((c + 409 * e + 128) >> 8),
        clamp((c - 100 * d - 208 * e + 128) >> 8),
        clamp((c + 516 * d + 128) >> 8),
    )
}

fn rgb_to_yuv(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    (
        clamp(((66 * r + 129 * g + 25 * b + 128) >> 8) + 16),
        clamp(((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128),
        clamp(((112 * r - 94 * g - 18 * b + 128) >> 8) + 128),
    )
}

/// 1 画素の (R, G, B) をメモリ上の 4 バイトにする並び。
fn pack(format: VideoFormatType, (r, g, b): (u8, u8, u8)) -> [u8; 4] {
    match format {
        VideoFormatType::ARGB => [b, g, r, 255],
        VideoFormatType::BGRA => [255, r, g, b],
        VideoFormatType::ABGR => [r, g, b, 255],
        VideoFormatType::RGBA => [255, b, g, r],
    }
}

fn unpack(format: VideoFormatType, px: &[u8]) -> (u8, u8, u8) {
    match format {
        VideoFormatType::ARGB => (px[2], px[1], px[0]),
        VideoFormatType::BGRA => (px[1], px[2], px[3]),
        VideoFormatType::ABGR => (px[0], px[1], px[2]),
        VideoFormatType::RGBA => (px[3], px[2], px[1]),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn i420_to_rgba_order(
    format: VideoFormatType,
    src_y: &[u8],
    stride_y: u32,
    src_u: &[u8],
    stride_u: u32,
    src_v: &[u8],
    stride_v: u32,
    dst: &mut [u8],
    dst_stride: u32,
    width: i32,
    height: i32,
) {
    for row in 0..height.max(0) as usize {
        for col in 0..width.max(0) as usize {
            let y = src_y[row * stride_y as usize + col];
            let u = src_u[(row / 2) * stride_u as usize + col / 2];
            let v = src_v[(row / 2) * stride_v as usize + col / 2];
            let at = row * dst_stride as usize + col * 4;
            dst[at..at + 4].copy_from_slice(&pack(format, yuv_to_rgb(y, u, v)));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn rgba_to_i420(
    format: VideoFormatType,
    src: &[u8],
    src_stride: u32,
    dst_y: &mut [u8],
    stride_y: u32,
    dst_u: &mut [u8],
    stride_u: u32,
    dst_v: &mut [u8],
    stride_v: u32,
    width: i32,
    height: i32,
) {
    let (width, height) = (width.max(0) as usize, height.max(0) as usize);
    let pixel = |row: usize, col: usize| {
        let at = row * src_stride as usize + col * 4;
        unpack(format, &src[at..at + 4])
    };
    for row in 0..height {
        for col in 0..width {
            let (r, g, b) = pixel(row, col);
            dst_y[row * stride_y as usize + col] = rgb_to_yuv(r, g, b).0;
        }
    }
    for row in 0..height.div_ceil(2) {
        for col in 0..width.div_ceil(2) {
            let (mut r, mut g, mut b, mut n) = (0u32, 0u32, 0u32, 0u32);
            for dy in 0..2 {
                for dx in 0..2 {
                    let (sr, sc) = ((row * 2 + dy).min(height - 1), (col * 2 + dx).min(width - 1));
                    let (pr, pg, pb) = pixel(sr, sc);
                    r += pr as u32;
                    g += pg as u32;
                    b += pb as u32;
                    n += 1;
                }
            }
            let (_, u, v) = rgb_to_yuv((r / n) as u8, (g / n) as u8, (b / n) as u8);
            dst_u[row * stride_u as usize + col] = u;
            dst_v[row * stride_v as usize + col] = v;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn argb_to_i420(
    src: &[u8],
    src_stride: u32,
    dst_y: &mut [u8],
    stride_y: u32,
    dst_u: &mut [u8],
    stride_u: u32,
    dst_v: &mut [u8],
    stride_v: u32,
    width: i32,
    height: i32,
) {
    rgba_to_i420(
        VideoFormatType::ARGB, src, src_stride, dst_y, stride_y, dst_u, stride_u, dst_v, stride_v,
        width, height,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn abgr_to_i420(
    src: &[u8],
    src_stride: u32,
    dst_y: &mut [u8],
    stride_y: u32,
    dst_u: &mut [u8],
    stride_u: u32,
    dst_v: &mut [u8],
    stride_v: u32,
    width: i32,
    height: i32,
) {
    rgba_to_i420(
        VideoFormatType::ABGR, src, src_stride, dst_y, stride_y, dst_u, stride_u, dst_v, stride_v,
        width, height,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn i420_to_abgr(
    src_y: &[u8],
    stride_y: u32,
    src_u: &[u8],
    stride_u: u32,
    src_v: &[u8],
    stride_v: u32,
    dst: &mut [u8],
    dst_stride: u32,
    width: i32,
    height: i32,
) {
    i420_to_rgba_order(
        VideoFormatType::ABGR, src_y, stride_y, src_u, stride_u, src_v, stride_v, dst, dst_stride,
        width, height,
    );
}

#[allow(clippy::too_many_arguments)]
pub fn nv12_to_i420(
    src_y: &[u8],
    src_stride_y: u32,
    src_uv: &[u8],
    src_stride_uv: u32,
    dst_y: &mut [u8],
    dst_stride_y: u32,
    dst_u: &mut [u8],
    dst_stride_u: u32,
    dst_v: &mut [u8],
    dst_stride_v: u32,
    width: i32,
    height: i32,
) {
    let (width, height) = (width.max(0) as usize, height.max(0) as usize);
    for row in 0..height {
        let from = row * src_stride_y as usize;
        let to = row * dst_stride_y as usize;
        dst_y[to..to + width].copy_from_slice(&src_y[from..from + width]);
    }
    for row in 0..height.div_ceil(2) {
        for col in 0..width.div_ceil(2) {
            let at = row * src_stride_uv as usize + col * 2;
            dst_u[row * dst_stride_u as usize + col] = src_uv[at];
            dst_v[row * dst_stride_v as usize + col] = src_uv[at + 1];
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn yuy2_to_i420(
    src: &[u8],
    src_stride: u32,
    dst_y: &mut [u8],
    dst_stride_y: u32,
    dst_u: &mut [u8],
    dst_stride_u: u32,
    dst_v: &mut [u8],
    dst_stride_v: u32,
    width: i32,
    height: i32,
) {
    let (width, height) = (width.max(0) as usize, height.max(0) as usize);
    for row in 0..height {
        for col in 0..width {
            dst_y[row * dst_stride_y as usize + col] = src[row * src_stride as usize + col * 2];
        }
    }
    for row in 0..height.div_ceil(2) {
        let (a, b) = (row * 2, (row * 2 + 1).min(height - 1));
        for col in 0..width.div_ceil(2) {
            let at = |r: usize, off: usize| src[r * src_stride as usize + col * 4 + off] as u32;
            dst_u[row * dst_stride_u as usize + col] = ((at(a, 1) + at(b, 1) + 1) / 2) as u8;
            dst_v[row * dst_stride_v as usize + col] = ((at(a, 3) + at(b, 3) + 1) / 2) as u8;
        }
    }
}

/// ARGB の最近傍の縮小・拡大。
#[allow(clippy::too_many_arguments)]
pub fn argb_scale(
    src: &[u8],
    src_stride: u32,
    src_width: i32,
    src_height: i32,
    dst: &mut [u8],
    dst_stride: u32,
    dst_width: i32,
    dst_height: i32,
) {
    if src_width <= 0 || src_height <= 0 {
        return;
    }
    for row in 0..dst_height.max(0) as usize {
        let sy = (row as u64 * src_height as u64 / dst_height as u64) as usize;
        for col in 0..dst_width.max(0) as usize {
            let sx = (col as u64 * src_width as u64 / dst_width as u64) as usize;
            let from = sy * src_stride as usize + sx * 4;
            let to = row * dst_stride as usize + col * 4;
            dst[to..to + 4].copy_from_slice(&src[from..from + 4]);
        }
    }
}
