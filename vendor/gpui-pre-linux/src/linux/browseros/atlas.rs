//! GPU の無い窓のための絵の置き場（グリフ・SVG・画像）。
//!
//! GPU の置き場は大きなテクスチャに詰めるが、CPU で塗るなら詰める意味が無いので、1 枚の絵を 1 つのテクスチャとして持つ。
//! 画素の並びは GPUI が渡すまま: 単色（グリフ・SVG）は 1 画素 1 バイトの濃さ、多色（画像・絵文字）は BGRA。

use std::borrow::Cow;

use anyhow::Result;
use gpui::{
    AtlasBackend, AtlasKey, AtlasState, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds,
    DevicePixels, PlatformAtlas, Point, Size, TileId,
};
use parking_lot::Mutex;

pub(crate) struct Texture {
    pub(crate) kind: AtlasTextureKind,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) bytes: Vec<u8>,
}

#[derive(Default)]
pub(crate) struct CpuTextures {
    textures: Vec<Option<Texture>>,
    free: Vec<u32>,
}

impl CpuTextures {
    pub(crate) fn get(&self, id: AtlasTextureId) -> Option<&Texture> {
        self.textures.get(id.index as usize)?.as_ref()
    }
}

impl AtlasBackend for CpuTextures {
    fn insert(
        &mut self,
        kind: AtlasTextureKind,
        size: Size<DevicePixels>,
        bytes: &[u8],
    ) -> Result<AtlasTile> {
        let texture = Texture {
            kind,
            width: size.width.0.max(0) as usize,
            height: size.height.0.max(0) as usize,
            bytes: bytes.to_vec(),
        };
        let index = match self.free.pop() {
            Some(index) => {
                self.textures[index as usize] = Some(texture);
                index
            }
            None => {
                self.textures.push(Some(texture));
                (self.textures.len() - 1) as u32
            }
        };
        Ok(AtlasTile {
            texture_id: AtlasTextureId { index, kind },
            tile_id: TileId(index),
            padding: 0,
            bounds: Bounds {
                origin: Point::default(),
                size,
            },
        })
    }

    fn remove(&mut self, tile: AtlasTile) {
        let index = tile.texture_id.index;
        if let Some(slot) = self.textures.get_mut(index as usize) {
            if slot.take().is_some() {
                self.free.push(index);
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct CpuAtlas(pub(crate) Mutex<AtlasState<CpuTextures>>);

impl PlatformAtlas for CpuAtlas {
    fn get_or_insert_with<'a>(
        &self,
        key: AtlasKey,
        build: &mut dyn FnMut() -> Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
    ) -> Result<Option<AtlasTile>> {
        self.0.lock().get_or_insert_with(key, build)
    }

    fn remove(&self, key: &AtlasKey) {
        self.0.lock().remove(key);
    }
}
