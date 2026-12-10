use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageDecoder, codecs::webp::WebPDecoder};
use sha2::{Digest, Sha256};
use std::io::Cursor;

/// Space for the VP8X header (if needed) and the WhatsApp EXIF metadata.
pub(crate) const RESERVED_BYTES: usize = 192;

/// Associates the WebP with the plaintext audio attachment uploaded separately.
pub(crate) fn attach(webp: &mut Vec<u8>, audio: &[u8]) -> Result<()> {
    ensure!(
        webp.starts_with(b"RIFF") && webp.get(8..12) == Some(b"WEBP"),
        "Invalid sticker image"
    );
    if webp.get(12..16) == Some(b"VP8X") {
        ensure!(
            webp.len() >= 30 && webp[16..20] == 10u32.to_le_bytes(),
            "Invalid sticker image"
        );
        ensure!(webp[20] & 0x08 == 0, "Sticker already has EXIF metadata");
        webp[20] |= 0x08;
    } else {
        let decoder = WebPDecoder::new(Cursor::new(webp.as_slice()))?;
        let (width, height) = decoder.dimensions();
        let mut vp8x = [0; 18];
        vp8x[..4].copy_from_slice(b"VP8X");
        vp8x[4..8].copy_from_slice(&10u32.to_le_bytes());
        vp8x[8] = 0x08;
        if decoder.color_type().has_alpha() {
            vp8x[8] |= 0x10;
        }
        vp8x[12..15].copy_from_slice(&(width - 1).to_le_bytes()[..3]);
        vp8x[15..18].copy_from_slice(&(height - 1).to_le_bytes()[..3]);
        webp.splice(12..12, vp8x);
    }

    let json = serde_json::to_vec(&serde_json::json!({
        "sticker-pack-id": "org.brazap.sound-stickers",
        "emojis": ["🔊"],
        "sound-sha256": STANDARD.encode(Sha256::digest(audio))
    }))?;
    // Big-endian TIFF with one IFD entry: the WhatsApp tag 0x5741 ("WA"),
    // type UNDEFINED, and the JSON immediately following the IFD.
    let exif_len = 26 + u32::try_from(json.len())?;
    webp.extend_from_slice(b"EXIF");
    webp.extend_from_slice(&exif_len.to_le_bytes());
    webp.extend_from_slice(b"MM\0*\0\0\0\x08\0\x01WA\0\x07");
    webp.extend_from_slice(&(exif_len - 26).to_be_bytes());
    webp.extend_from_slice(&26u32.to_be_bytes());
    webp.extend_from_slice(&0u32.to_be_bytes());
    webp.extend_from_slice(&json);
    if exif_len % 2 != 0 {
        webp.push(0);
    }
    update_riff_size(webp)
}

/// Replaces the old Brazap-only hash chunk on a copy prepared for a new send.
pub(super) fn upgrade_legacy(webp: &mut Vec<u8>, audio: &[u8]) -> Result<bool> {
    const OLD_CHUNK_SIZE: usize = 40;
    let Some(start) = webp
        .len()
        .checked_sub(OLD_CHUNK_SIZE)
        .filter(|at| *at >= 12)
    else {
        return Ok(false);
    };
    let chunk = &webp[start..];
    if !chunk.starts_with(b"BZAS\x20\0\0\0") || chunk[8..] != Sha256::digest(audio)[..] {
        return Ok(false);
    }
    webp.truncate(start);
    update_riff_size(webp)?;
    attach(webp, audio)?;
    Ok(true)
}

fn update_riff_size(webp: &mut [u8]) -> Result<()> {
    let size = u32::try_from(webp.len() - 8)?;
    webp[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(())
}
