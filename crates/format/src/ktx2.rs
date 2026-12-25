//! KTX2 for phane textures: `VK_FORMAT_R8G8B8A8_SRGB`, premultiplied alpha,
//! a full mip chain, Zstandard supercompression.
//!
//! Only this profile is written. The reader also takes an uncompressed level
//! set and the UNORM variant, and rejects anything else rather than guessing.
//! Decompression is capped at each level's exact expected size, so a hostile
//! file cannot make the reader allocate more than its declared dimensions.

use laminis_color::BlendSpace;
use laminis_render::Image;

use crate::FormatError;
use crate::codec::{Reader, Writer};

const IDENTIFIER: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
const VK_FORMAT_R8G8B8A8_UNORM: u32 = 37;
const VK_FORMAT_R8G8B8A8_SRGB: u32 = 43;
const SUPERCOMPRESSION_NONE: u32 = 0;
const SUPERCOMPRESSION_ZSTD: u32 = 2;
const ZSTD_LEVEL: i32 = 19;
/// Largest texture side accepted, to bound memory before any pixel is read.
const MAX_SIDE: u32 = 16384;

/// Encodes a texture as KTX2.
pub fn encode(image: &Image) -> Result<Vec<u8>, FormatError> {
    let level_count = image.levels().len() as u32;
    let dfd = data_format_descriptor();
    let header_len = 12 + 36 + 32 + 24 * level_count as usize;
    let dfd_offset = header_len;
    let mut data_offset = dfd_offset + dfd.len();

    // Level data is stored smallest first; the level index lists level 0 first.
    let mut compressed: Vec<Vec<u8>> = Vec::with_capacity(image.levels().len());
    for level in image.levels() {
        compressed.push(
            zstd::bulk::compress(level, ZSTD_LEVEL)
                .map_err(|e| FormatError::Image(format!("zstd: {e}")))?,
        );
    }
    let mut offsets = vec![0usize; compressed.len()];
    for (i, bytes) in compressed.iter().enumerate().rev() {
        offsets[i] = data_offset;
        data_offset += bytes.len();
    }

    let mut w = Writer::default();
    w.raw(&IDENTIFIER);
    w.u32(VK_FORMAT_R8G8B8A8_SRGB);
    w.u32(1); // typeSize
    w.u32(image.width());
    w.u32(image.height());
    w.u32(0); // pixelDepth
    w.u32(0); // layerCount
    w.u32(1); // faceCount
    w.u32(level_count);
    w.u32(SUPERCOMPRESSION_ZSTD);
    w.u32(dfd_offset as u32);
    w.u32(dfd.len() as u32);
    w.u32(0); // kvdByteOffset
    w.u32(0); // kvdByteLength
    w.u64(0); // sgdByteOffset
    w.u64(0); // sgdByteLength
    for (i, bytes) in compressed.iter().enumerate() {
        w.u64(offsets[i] as u64);
        w.u64(bytes.len() as u64);
        w.u64(image.levels()[i].len() as u64);
    }
    w.raw(&dfd);
    for bytes in compressed.iter().rev() {
        w.raw(bytes);
    }
    Ok(w.bytes)
}

/// Decodes a KTX2 texture of the phane profile, prepared for `space`.
pub fn decode(bytes: &[u8], space: BlendSpace) -> Result<Image, FormatError> {
    let mut r = Reader::new(bytes);
    if r.take(12)? != IDENTIFIER {
        return Err(FormatError::Malformed("not a KTX2 file"));
    }
    let format = r.u32()?;
    let _type_size = r.u32()?;
    let width = r.u32()?;
    let height = r.u32()?;
    let depth = r.u32()?;
    let layers = r.u32()?;
    let faces = r.u32()?;
    let level_count = r.u32()?;
    let scheme = r.u32()?;
    if format != VK_FORMAT_R8G8B8A8_SRGB && format != VK_FORMAT_R8G8B8A8_UNORM {
        return Err(FormatError::Malformed("texture is not RGBA8"));
    }
    if depth != 0 || layers != 0 || faces != 1 {
        return Err(FormatError::Malformed("texture is not a single 2D image"));
    }
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(FormatError::Malformed("texture size out of range"));
    }
    if level_count != width.max(height).ilog2() + 1 {
        return Err(FormatError::Malformed("bad mip level count"));
    }
    if scheme != SUPERCOMPRESSION_NONE && scheme != SUPERCOMPRESSION_ZSTD {
        return Err(FormatError::Malformed("unsupported supercompression"));
    }
    r.take(32)?; // DFD, KVD and SGD locations: the profile fixes their meaning.

    let mut levels = Vec::with_capacity(level_count as usize);
    for level in 0..level_count {
        let offset = r.u64()?;
        let length = r.u64()?;
        let _uncompressed = r.u64()?;
        let w = (width >> level).max(1) as usize;
        let h = (height >> level).max(1) as usize;
        let expected = w * h * 4;
        let start = usize::try_from(offset).map_err(|_| FormatError::Truncated)?;
        let len = usize::try_from(length).map_err(|_| FormatError::Truncated)?;
        let end = start.checked_add(len).ok_or(FormatError::Truncated)?;
        let data = bytes.get(start..end).ok_or(FormatError::Truncated)?;
        let pixels = if scheme == SUPERCOMPRESSION_ZSTD {
            zstd::bulk::decompress(data, expected)
                .map_err(|e| FormatError::Image(format!("zstd: {e}")))?
        } else {
            data.to_vec()
        };
        if pixels.len() != expected {
            return Err(FormatError::Malformed("mip level has the wrong size"));
        }
        levels.push(pixels);
    }
    Image::from_levels(width, height, space, levels)
        .ok_or(FormatError::Malformed("mip levels do not fit the texture"))
}

/// The Khronos basic data format descriptor of premultiplied sRGB RGBA8.
fn data_format_descriptor() -> Vec<u8> {
    const BLOCK_SIZE: u32 = 24 + 4 * 16;
    let mut w = Writer::default();
    w.u32(4 + BLOCK_SIZE); // dfdTotalSize
    w.u32(0); // vendorId 0 (Khronos), descriptorType 0 (basic)
    w.u32(2 | (BLOCK_SIZE << 16)); // versionNumber 2, descriptorBlockSize
    // colorModel RGBSDA (1), primaries BT.709 (1), transfer sRGB (2), flags ALPHA_PREMULTIPLIED (1)
    w.u32(1 | (1 << 8) | (2 << 16) | (1 << 24));
    w.u32(0); // texel block 1x1x1x1
    w.u32(4); // bytesPlane0 = 4
    w.u32(0);
    // channel ids: R 0, G 1, B 2, A 15; alpha is linear (qualifier bit 0x10).
    for (bit_offset, channel) in [(0u32, 0u32), (8, 1), (16, 2), (24, 15 | 0x10)] {
        w.u32(bit_offset | (7 << 16) | (channel << 24));
        w.u32(0); // samplePosition
        w.u32(0); // sampleLower
        w.u32(255); // sampleUpper
    }
    w.bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_mip_chain() {
        let pixels: Vec<u8> = (0..5 * 3 * 4).map(|i| (i * 7 % 256) as u8).collect();
        let image = Image::new(5, 3, &pixels, BlendSpace::Srgb);
        assert_eq!(image.levels().len(), 3);
        let decoded = decode(&encode(&image).unwrap(), BlendSpace::Srgb).unwrap();
        assert_eq!(decoded, image);
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode(b"not a texture at all", BlendSpace::Srgb).is_err());
        let image = Image::new(2, 2, &[255; 16], BlendSpace::Srgb);
        let mut bytes = encode(&image).unwrap();
        bytes.truncate(bytes.len() - 3);
        assert!(decode(&bytes, BlendSpace::Srgb).is_err());
    }
}
