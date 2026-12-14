use std::fmt::Debug;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum VideoRotation {
    VideoRotation0 = 0,
    VideoRotation90 = 90,
    VideoRotation180 = 180,
    VideoRotation270 = 270,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum VideoFormatType {
    ARGB,
    BGRA,
    ABGR,
    RGBA,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoBufferType {
    Native,
    I420,
}

#[derive(Debug)]
pub struct VideoFrame<T>
where
    T: AsRef<dyn VideoBuffer>,
{
    pub rotation: VideoRotation,
    pub timestamp_us: i64,
    pub buffer: T,
}

impl<T: AsRef<dyn VideoBuffer>> VideoFrame<T> {
    pub fn new(rotation: VideoRotation, buffer: T) -> Self {
        Self { rotation, timestamp_us: 0, buffer }
    }
}

pub type BoxVideoBuffer = Box<dyn VideoBuffer>;
pub type BoxVideoFrame = VideoFrame<BoxVideoBuffer>;

pub trait VideoBuffer: Send + Sync + Debug {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn buffer_type(&self) -> VideoBufferType;
    fn to_i420(&self) -> I420Buffer;
    fn to_argb(
        &self,
        format: VideoFormatType,
        dst: &mut [u8],
        dst_stride: u32,
        dst_width: i32,
        dst_height: i32,
    );
    fn as_i420(&self) -> Option<&I420Buffer> {
        None
    }
}

#[derive(Clone)]
pub struct I420Buffer {
    width: u32,
    height: u32,
    stride_y: u32,
    stride_u: u32,
    stride_v: u32,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

impl Debug for I420Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("I420Buffer")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl AsRef<dyn VideoBuffer> for I420Buffer {
    fn as_ref(&self) -> &(dyn VideoBuffer + 'static) {
        self
    }
}

impl I420Buffer {
    pub fn with_strides(
        width: u32,
        height: u32,
        stride_y: u32,
        stride_u: u32,
        stride_v: u32,
    ) -> I420Buffer {
        let chroma_height = height.div_ceil(2) as usize;
        I420Buffer {
            width,
            height,
            stride_y,
            stride_u,
            stride_v,
            y: vec![0; stride_y as usize * height as usize],
            u: vec![0; stride_u as usize * chroma_height],
            v: vec![0; stride_v as usize * chroma_height],
        }
    }

    pub fn new(width: u32, height: u32) -> I420Buffer {
        Self::with_strides(width, height, width, width.div_ceil(2), width.div_ceil(2))
    }

    /// 黒（Y=0, U=V=128）で埋めた版。
    pub fn new_black(width: u32, height: u32) -> I420Buffer {
        let mut buffer = Self::new(width, height);
        buffer.u.fill(128);
        buffer.v.fill(128);
        buffer
    }

    pub fn chroma_width(&self) -> u32 {
        self.width.div_ceil(2)
    }

    pub fn chroma_height(&self) -> u32 {
        self.height.div_ceil(2)
    }

    pub fn strides(&self) -> (u32, u32, u32) {
        (self.stride_y, self.stride_u, self.stride_v)
    }

    pub fn data(&self) -> (&[u8], &[u8], &[u8]) {
        (&self.y, &self.u, &self.v)
    }

    pub fn data_mut(&mut self) -> (&mut [u8], &mut [u8], &mut [u8]) {
        (&mut self.y, &mut self.u, &mut self.v)
    }

    /// 最近傍で縮める・伸ばす。
    pub fn scale(&mut self, scaled_width: i32, scaled_height: i32) -> I420Buffer {
        let (dw, dh) = (scaled_width.max(1) as u32, scaled_height.max(1) as u32);
        let mut out = I420Buffer::new(dw, dh);
        scale_plane(&self.y, self.stride_y, self.width, self.height, &mut out.y, dw, dw, dh);
        let (cw, ch) = (self.chroma_width(), self.chroma_height());
        let (ocw, och) = (out.chroma_width(), out.chroma_height());
        let ostride = out.stride_u;
        scale_plane(&self.u, self.stride_u, cw, ch, &mut out.u, ostride, ocw, och);
        let ostride = out.stride_v;
        scale_plane(&self.v, self.stride_v, cw, ch, &mut out.v, ostride, ocw, och);
        out
    }
}

#[allow(clippy::too_many_arguments)]
fn scale_plane(
    src: &[u8],
    src_stride: u32,
    src_w: u32,
    src_h: u32,
    dst: &mut [u8],
    dst_stride: u32,
    dst_w: u32,
    dst_h: u32,
) {
    if src_w == 0 || src_h == 0 {
        return;
    }
    for row in 0..dst_h as usize {
        let sy = (row as u64 * src_h as u64 / dst_h as u64) as usize;
        for col in 0..dst_w as usize {
            let sx = (col as u64 * src_w as u64 / dst_w as u64) as usize;
            dst[row * dst_stride as usize + col] = src[sy * src_stride as usize + sx];
        }
    }
}

impl VideoBuffer for I420Buffer {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn buffer_type(&self) -> VideoBufferType {
        VideoBufferType::I420
    }

    fn to_i420(&self) -> I420Buffer {
        self.clone()
    }

    fn to_argb(
        &self,
        format: VideoFormatType,
        dst: &mut [u8],
        dst_stride: u32,
        dst_width: i32,
        dst_height: i32,
    ) {
        let src = if dst_width as u32 == self.width && dst_height as u32 == self.height {
            None
        } else {
            Some(self.clone().scale(dst_width, dst_height))
        };
        let src = src.as_ref().unwrap_or(self);
        let (y, u, v) = src.data();
        let (sy, su, sv) = src.strides();
        crate::native::yuv_helper::i420_to_rgba_order(
            format, y, sy, u, su, v, sv, dst, dst_stride, dst_width, dst_height,
        );
    }

    fn as_i420(&self) -> Option<&I420Buffer> {
        Some(self)
    }
}
