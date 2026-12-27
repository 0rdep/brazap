//! Converts media for stickers and the clipboard: frames from WhatsApp videos and GIFs
//! (H.264 in MP4), animated WebP stickers, and GIF exports.
use crate::stickers::{ANIMATED_STICKER_LIMIT, STATIC_STICKER_LIMIT, sound_metadata};
use anyhow::{Context, Result, bail, ensure};
use image::{
    AnimationDecoder, Delay, Frame, RgbaImage,
    codecs::{gif::GifEncoder, webp::WebPDecoder},
    imageops::{self, FilterType},
};
use std::io::{Cursor, Read, Seek};
use symphonia::core::{
    audio::{Layout, SampleBuffer},
    codecs::{CODEC_TYPE_AAC, CODEC_TYPE_NULL, CodecParameters, DecoderOptions},
    errors::Error as AudioError,
    formats::{FormatOptions, Packet},
    io::MediaSourceStream,
    meta::MetadataOptions,
    probe::Hint,
};

mod ffmpeg;

/// WhatsApp's sticker canvas.
pub const STICKER_SIDE: u32 = 512;
/// Animated stickers loop, so only the opening seconds of a longer video are used.
const STICKER_MILLIS: u32 = 10_000;
const STICKER_SECONDS: f64 = STICKER_MILLIS as f64 / 1_000.0;
const STICKER_FPS: u32 = 25;
const STICKER_FRAME_MS: u32 = 1_000 / STICKER_FPS;
const STICKER_AUDIO_RATE: u32 = 48_000;
const GIF_SECONDS: f64 = 30.0;

/// Decodes a video's frames in display order, resized to fit `max_side`, and passes each with
/// its time in milliseconds to `frame` until it returns `false` or `max_seconds` pass.
pub fn video_frames(
    mp4: &[u8],
    max_side: u32,
    max_seconds: f64,
    mut frame: impl FnMut(RgbaImage, u32) -> Result<bool>,
) -> Result<()> {
    decoded_video_frames(mp4, max_seconds, |video, yuv, at| {
        frame(video.image(yuv, max_side)?, at)
    })
}

fn decoded_video_frames(
    mp4: &[u8],
    max_seconds: f64,
    mut frame: impl FnMut(&H264Track, &openh264::decoder::DecodedYUV<'_>, u32) -> Result<bool>,
) -> Result<()> {
    let (mut reader, video) = H264Track::open(Cursor::new(mp4), mp4.len() as u64)?;
    let timescale = f64::from(video.timescale);
    // The decoder returns frames in display order, while samples are stored in decode order.
    let mut times = Vec::with_capacity(video.samples as usize);
    let mut samples = Vec::with_capacity(video.samples as usize);
    for id in 1..=video.samples {
        let Some(sample) = reader.read_sample(video.id, id)? else {
            continue;
        };
        let time = (sample.start_time as f64 + f64::from(sample.rendering_offset)) / timescale;
        times.push(time.max(0.0));
        samples.push(sample.bytes);
    }
    times.sort_by(f64::total_cmp);
    // Flushing after every packet breaks videos with B-frames; frames are flushed at the end.
    let mut decoder = h264_decoder()?;
    let mut shown = 0usize;
    let mut emit = |yuv: &openh264::decoder::DecodedYUV<'_>, shown: &mut usize| -> Result<bool> {
        let Some(&time) = times.get(*shown) else {
            return Ok(false);
        };
        *shown += 1;
        if time > max_seconds {
            return Ok(false);
        }
        frame(&video, yuv, (time * 1000.0).round() as u32)
    };
    let mut packet = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        video.write_packet(sample, index == 0, &mut packet)?;
        // A damaged frame is skipped; the next keyframe recovers the picture.
        if let Ok(Some(yuv)) = decoder.decode(&packet)
            && !emit(&yuv, &mut shown)?
        {
            return Ok(());
        }
    }
    for yuv in decoder.flush_remaining().unwrap_or_default() {
        if !emit(&yuv, &mut shown)? {
            break;
        }
    }
    ensure!(shown > 0, "This video has no frames that could be decoded");
    Ok(())
}

pub(crate) struct H264Track {
    pub(crate) id: u32,
    samples: u32,
    timescale: u32,
    length_size: usize,
    header: Vec<u8>,
    /// Clockwise degrees to turn decoded frames upright.
    pub(crate) rotation: u16,
}

impl H264Track {
    pub(crate) fn open<R: Read + Seek>(
        source: R,
        length: u64,
    ) -> Result<(mp4::Mp4Reader<R>, Self)> {
        let reader =
            mp4::Mp4Reader::read_header(source, length).context("This video could not be read")?;
        let (&id, track) = reader
            .tracks()
            .iter()
            .find(|(_, track)| matches!(track.media_type(), Ok(mp4::MediaType::H264)))
            .context("Only H.264 videos can be converted")?;
        let avc = track
            .trak
            .mdia
            .minf
            .stbl
            .stsd
            .avc1
            .as_ref()
            .context("This video has no H.264 configuration")?;
        let mut header = Vec::new();
        for nal in avc
            .avcc
            .sequence_parameter_sets
            .iter()
            .chain(&avc.avcc.picture_parameter_sets)
        {
            header.extend_from_slice(&[0, 0, 0, 1]);
            header.extend_from_slice(&nal.bytes);
        }
        let matrix = &track.trak.tkhd.matrix;
        let rotation = match (matrix.a, matrix.b, matrix.c, matrix.d) {
            (0, b, c, 0) if b > 0 && c < 0 => 90,
            (a, 0, 0, d) if a < 0 && d < 0 => 180,
            (0, b, c, 0) if b < 0 && c > 0 => 270,
            _ => 0,
        };
        let video = Self {
            id,
            samples: track.sample_count(),
            timescale: track.timescale().max(1),
            length_size: usize::from(avc.avcc.length_size_minus_one & 3) + 1,
            header,
            rotation,
        };
        Ok((reader, video))
    }

    pub(crate) fn write_packet(
        &self,
        mut sample: &[u8],
        first: bool,
        packet: &mut Vec<u8>,
    ) -> Result<()> {
        packet.clear();
        if first {
            packet.extend_from_slice(&self.header);
        }
        while sample.len() > self.length_size {
            let size = sample[..self.length_size]
                .iter()
                .fold(0usize, |size, byte| size << 8 | usize::from(*byte));
            sample = &sample[self.length_size..];
            ensure!(size <= sample.len(), "This video is damaged");
            packet.extend_from_slice(&[0, 0, 0, 1]);
            packet.extend_from_slice(&sample[..size]);
            sample = &sample[size..];
        }
        Ok(())
    }

    fn image(&self, yuv: &openh264::decoder::DecodedYUV<'_>, max_side: u32) -> Result<RgbaImage> {
        use openh264::formats::YUVSource;
        let (width, height) = yuv.dimensions();
        ensure!(
            width > 0 && height > 0 && width <= 4096 && height <= 4096,
            "This video is too large to convert"
        );
        let mut rgba = vec![0; width * height * 4];
        yuv.write_rgba8(&mut rgba);
        // Video frames are opaque; the decoder leaves alpha unset on some platforms.
        for pixel in rgba.chunks_exact_mut(4) {
            pixel[3] = 255;
        }
        let image = RgbaImage::from_raw(width as u32, height as u32, rgba)
            .context("Invalid video frame")?;
        let image = match self.rotation {
            90 => imageops::rotate90(&image),
            180 => imageops::rotate180(&image),
            270 => imageops::rotate270(&image),
            _ => image,
        };
        if image.width().max(image.height()) > max_side {
            return Ok(fit(&image, max_side));
        }
        Ok(image)
    }
}

pub(crate) fn h264_decoder() -> Result<openh264::decoder::Decoder> {
    Ok(openh264::decoder::Decoder::with_api_config(
        openh264::OpenH264API::from_source(),
        openh264::decoder::DecoderConfig::new()
            .flush_after_decode(openh264::decoder::Flush::NoFlush),
    )?)
}

/// Reads only enough packets to produce the first frame in display order.
pub fn first_frame(source: impl Read + Seek, length: u64, max_side: u32) -> Result<RgbaImage> {
    let (mut reader, video) = H264Track::open(source, length)?;
    let mut decoder = h264_decoder()?;
    let mut packet = Vec::new();
    for index in 1..=video.samples {
        let Some(sample) = reader.read_sample(video.id, index)? else {
            continue;
        };
        video.write_packet(&sample.bytes, index == 1, &mut packet)?;
        if let Ok(Some(frame)) = decoder.decode(&packet) {
            return video.image(&frame, max_side);
        }
    }
    let frames = decoder.flush_remaining()?;
    let frame = frames
        .first()
        .context("This video has no frames that could be decoded")?;
    video.image(frame, max_side)
}

/// The first frame of a video as PNG bytes, fitting within `max_side`.
pub fn first_frame_png(mp4: &[u8], max_side: u32) -> Result<Vec<u8>> {
    let image = first_frame(Cursor::new(mp4), mp4.len() as u64, max_side)?;
    let mut png = Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(png.into_inner())
}

/// Fits an image to the requested longest side without changing its proportions.
fn fit(image: &RgbaImage, side: u32) -> RgbaImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest == side || longest == 0 {
        return image.clone();
    }
    let scale = f64::from(side) / f64::from(longest);
    let size = |pixels: u32| ((f64::from(pixels) * scale).round() as u32).max(1);
    imageops::resize(image, size(width), size(height), FilterType::Triangle)
}

/// Centers an image on the transparent square sticker canvas.
fn canvas(image: &RgbaImage) -> RgbaImage {
    let image = fit(image, STICKER_SIDE);
    if image.dimensions() == (STICKER_SIDE, STICKER_SIDE) {
        return image;
    }
    let mut canvas = RgbaImage::new(STICKER_SIDE, STICKER_SIDE);
    let x = (STICKER_SIDE - image.width()) / 2;
    let y = (STICKER_SIDE - image.height()) / 2;
    imageops::replace(&mut canvas, &image, i64::from(x), i64::from(y));
    canvas
}

/// Finds the same opaque, nearly black border on both edges of one axis.
fn black_bars(
    frames: &[(RgbaImage, u32)],
    along: std::ops::Range<u32>,
    across: std::ops::Range<u32>,
    horizontal: bool,
) -> u32 {
    // Keep at least a quarter of the picture. Completely dark frames do not
    // establish the crop; a lit frame has to show where the bars end.
    let limit = (along.end - along.start) * 3 / 8;
    let mut start = limit;
    let mut end = limit;
    for (frame, _) in frames {
        let black = |line: &u32| {
            across.clone().all(|offset| {
                let (x, y) = if horizontal {
                    (offset, *line)
                } else {
                    (*line, offset)
                };
                let [r, g, b, alpha] = frame.get_pixel(x, y).0;
                alpha >= 240 && r.max(g).max(b) <= 20
            })
        };
        start = (along.start..along.start + start).take_while(black).count() as u32;
        end = (along.end - end..along.end).rev().take_while(black).count() as u32;
        if start.min(end) < 4 {
            return 0;
        }
    }
    let thinner = start.min(end);
    if thinner < limit && start.abs_diff(end) <= (thinner / 4).max(2) {
        thinner
    } else {
        0
    }
}

fn trim_video_borders(frames: &mut [(RgbaImage, u32)]) {
    if frames.len() < 2 {
        return;
    }
    // Both decoders already place each frame on a transparent square. Ignore
    // that padding and inspect only the rectangle occupied by the input video.
    let (mut left, mut top, mut right, mut bottom) = (STICKER_SIDE, STICKER_SIDE, 0, 0);
    for (x, y, pixel) in frames[0].0.enumerate_pixels() {
        if pixel[3] != 0 {
            left = left.min(x);
            top = top.min(y);
            right = right.max(x + 1);
            bottom = bottom.max(y + 1);
        }
    }
    if right <= left || bottom <= top {
        return;
    }
    let rows = black_bars(frames, top..bottom, left..right, true);
    let columns = black_bars(frames, left..right, top..bottom, false);
    if rows == 0 && columns == 0 {
        return;
    }
    if frames.iter().skip(1).any(|(frame, _)| {
        frame.enumerate_pixels().any(|(x, y, pixel)| {
            (x < left || x >= right || y < top || y >= bottom) && pixel[3] != 0
        })
    }) {
        return;
    }
    for (frame, _) in frames {
        let crop = imageops::crop_imm(
            frame,
            left + columns,
            top + rows,
            right - left - 2 * columns,
            bottom - top - 2 * rows,
        );
        *frame = canvas(&crop.to_image());
    }
}

/// A still WebP sticker from a photo, within WhatsApp's size limit.
pub fn image_sticker(bytes: &[u8]) -> Result<Vec<u8>> {
    let image = image::load_from_memory(bytes)
        .context("This image could not be read")?
        .into_rgba8();
    image_sticker_from(&canvas(&image))
}

fn encode_still(image: &RgbaImage, quality: f32) -> Result<Vec<u8>> {
    let width = i32::try_from(image.width())?;
    let height = i32::try_from(image.height())?;
    let stride = width.checked_mul(4).context("This image is too large")?;
    let mut output = std::ptr::null_mut();
    // SAFETY: RgbaImage contains width × height tightly packed RGBA pixels.
    let length = unsafe {
        libwebp_sys::WebPEncodeRGBA(image.as_ptr(), width, height, stride, quality, &mut output)
    };
    ensure!(
        length > 0 && !output.is_null(),
        "Could not create the sticker"
    );
    // SAFETY: On success libwebp hands over a buffer of `length` bytes.
    let webp = unsafe { std::slice::from_raw_parts(output, length) }.to_vec();
    unsafe { libwebp_sys::WebPFree(output.cast()) };
    Ok(webp)
}

/// An animated WebP sticker from a video or GIF, within WhatsApp's size limit.
fn video_sticker(mp4: &[u8]) -> Result<Vec<u8>> {
    let mut frames = Vec::new();
    let mut start = None;
    let mut last_source_frame = 0;
    let mut duration = 0;
    let mut next = 0u32;
    decoded_video_frames(mp4, f64::INFINITY, |video, yuv, at| {
        let elapsed = at - *start.get_or_insert(at);
        if elapsed >= STICKER_MILLIS {
            duration = STICKER_MILLIS;
            return Ok(false);
        }
        if elapsed > last_source_frame {
            duration = elapsed + (elapsed - last_source_frame).max(20);
            last_source_frame = elapsed;
        }
        if elapsed >= next {
            let image = video.image(yuv, STICKER_SIDE)?;
            frames.push((canvas(&image), elapsed));
            // Sample against the clip's clock so rounding and late source
            // timestamps don't move every later sample back by another frame.
            next = (elapsed / STICKER_FRAME_MS + 1) * STICKER_FRAME_MS;
        }
        Ok(true)
    })?;
    animated_sticker(frames, duration)
}

fn animated_sticker(mut frames: Vec<(RgbaImage, u32)>, duration: u32) -> Result<Vec<u8>> {
    ensure!(!frames.is_empty(), "This video has no frames");
    if frames.len() == 1 {
        return encode_still_sticker(
            &frames[0].0,
            STATIC_STICKER_LIMIT - sound_metadata::RESERVED_BYTES,
        );
    }
    trim_video_borders(&mut frames);
    let duration = duration.min(STICKER_MILLIS);
    let limit = ANIMATED_STICKER_LIMIT - sound_metadata::RESERVED_BYTES;
    let encode_all = |frames: &[(RgbaImage, u32)], quality| {
        encode_animation(&frames.iter().collect::<Vec<_>>(), quality, duration)
    };
    let webp = encode_all(&frames, 68.0)?;
    if webp.len() <= limit {
        return Ok(webp);
    }
    if webp.len() <= limit * 3 / 2 {
        let webp = encode_all(&frames, 36.0)?;
        if webp.len() <= limit {
            return Ok(webp);
        }
    }
    // Trade away fine detail before motion. Keep the 512px canvas, artwork
    // bounds and transparency. A clip far over budget needs a stronger filter.
    let (detail, quality) = if webp.len() <= limit * 2 {
        (224, 32.0)
    } else {
        (128, 22.0)
    };
    soften_sticker_frames(&mut frames, detail)?;
    let mut webp = encode_all(&frames, quality)?;
    if webp.len() <= limit {
        return Ok(webp);
    }
    // Estimate how many frames will fit, then sample across the whole clip.
    // The selected timestamps and loop duration stay intact.
    let mut count = frames.len();
    while count > 2 {
        count = (count * (limit * 95 / 100) / webp.len()).clamp(2, count - 1);
        let sampled: Vec<_> = (0..count)
            .map(|index| &frames[index * frames.len() / count])
            .collect();
        webp = encode_animation(&sampled, quality, duration)?;
        if webp.len() <= limit {
            return Ok(webp);
        }
    }
    bail!("This video is too detailed to fit in a sticker")
}

fn soften_sticker_frames(frames: &mut [(RgbaImage, u32)], detail: u32) -> Result<()> {
    use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};

    let mut resizer = Resizer::new();
    let reduce = ResizeOptions::new()
        .resize_alg(ResizeAlg::Convolution(FilterType::Box))
        .use_alpha(false);
    let enlarge = reduce.resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
    let mut small = RgbaImage::new(detail, detail);
    let mut softened = RgbaImage::new(STICKER_SIDE, STICKER_SIDE);
    for (image, _) in frames {
        resizer.resize(image, &mut small, &reduce)?;
        resizer.resize(&small, &mut softened, &enlarge)?;
        // Keep the shape and transparency at the original resolution.
        for (pixel, original) in softened.chunks_exact_mut(4).zip(image.chunks_exact(4)) {
            pixel[3] = original[3];
        }
        std::mem::swap(image, &mut softened);
    }
    Ok(())
}

/// Converts an already downloaded file. Prefer FFmpeg's native decoding and
/// scaling when installed; the bundled decoder can still handle WhatsApp MP4s.
pub(crate) async fn video_file_sticker(
    file: tempfile::TempPath,
    sound: bool,
) -> Result<(Vec<u8>, Option<(Vec<u8>, u32)>)> {
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let _permit = SLOTS.acquire().await?;
    let ffmpeg = match ffmpeg::executable() {
        Some(program) => Some(ffmpeg::convert_sticker(&program, file.as_ref(), sound).await),
        None => None,
    };
    let (mut webp, audio) = match ffmpeg {
        Some(Ok(sticker)) => sticker,
        failure => {
            let native = tokio::task::spawn_blocking(move || -> Result<_> {
                let path: &std::path::Path = file.as_ref();
                ensure!(
                    path.metadata()?.len() <= crate::media_recovery::KEEP_LIMIT,
                    "This video requires FFmpeg for conversion"
                );
                let bytes = std::fs::read(path)?;
                let audio = sound.then(|| video_sound(&bytes)).transpose()?;
                Ok((video_sticker(&bytes)?, audio))
            })
            .await?;
            match native {
                Ok(sticker) => sticker,
                Err(error) if error.to_string() == "This video has no sound" => return Err(error),
                Err(error) => {
                    log::debug!("Bundled decoder could not create a sticker: {error:#}");
                    if let Some(ffmpeg_error) = failure.and_then(Result::err) {
                        return Err(ffmpeg_error);
                    }
                    bail!("Install FFmpeg to convert this video format.")
                }
            }
        }
    };
    if let Some((opus, _)) = &audio {
        sound_metadata::attach(&mut webp, opus)?;
    }
    Ok((webp, audio))
}

fn image_sticker_from(image: &RgbaImage) -> Result<Vec<u8>> {
    encode_still_sticker(image, STATIC_STICKER_LIMIT)
}

fn encode_still_sticker(image: &RgbaImage, limit: usize) -> Result<Vec<u8>> {
    for quality in [85.0, 70.0, 55.0, 40.0, 25.0] {
        let webp = encode_still(image, quality)?;
        if webp.len() <= limit {
            return Ok(webp);
        }
    }
    bail!("This image is too detailed to fit in a sticker")
}

fn encode_animation(frames: &[&(RgbaImage, u32)], quality: f32, duration: u32) -> Result<Vec<u8>> {
    let error = |error| anyhow::anyhow!("Could not create the sticker: {error:?}");
    let mut encoder = webp_animation::Encoder::new_with_options(
        (STICKER_SIDE, STICKER_SIDE),
        webp_animation::EncoderOptions {
            encoding_config: Some(webp_animation::EncodingConfig::new_lossy(quality)),
            ..Default::default()
        },
    )
    .map_err(error)?;
    let start = frames[0].1;
    for (image, at) in frames {
        encoder
            .add_frame(image.as_raw(), (at - start) as i32)
            .map_err(error)?;
    }
    Ok(encoder.finalize(duration as i32).map_err(error)?.to_vec())
}

/// Whether WebP bytes hold an animation.
pub fn animated_webp(bytes: &[u8]) -> bool {
    crate::assets::animated_webp(bytes)
}

/// A GIF from an animated WebP sticker, keeping its timing and transparency. Stickers are
/// shown small, and GIFs at full sticker size are several megabytes.
pub fn webp_to_gif(webp: &[u8]) -> Result<Vec<u8>> {
    let frames = WebPDecoder::new(Cursor::new(webp))?
        .into_frames()
        .collect_frames()
        .context("This sticker could not be read")?
        .into_iter()
        .map(|frame| {
            let delay = frame.delay();
            let image = frame.into_buffer();
            let image = if image.width().max(image.height()) > 320 {
                fit(&image, 320)
            } else {
                image
            };
            Frame::from_parts(image, 0, 0, delay)
        });
    let mut gif = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut gif, 10);
        encoder.set_repeat(image::codecs::gif::Repeat::Infinite)?;
        encoder.encode_frames(frames)?;
    }
    Ok(gif)
}

/// A GIF from a WhatsApp GIF, which is sent as a short video.
pub fn video_to_gif(mp4: &[u8]) -> Result<Vec<u8>> {
    let mut gif = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut gif, 10);
        encoder.set_repeat(image::codecs::gif::Repeat::Infinite)?;
        // GIF delays are in hundredths of a second; 15 frames a second keeps files small.
        let mut pending: Option<(RgbaImage, u32)> = None;
        let mut next = 0u32;
        decoded_video_frames(mp4, GIF_SECONDS, |video, yuv, at| {
            if at < next {
                return Ok(true);
            }
            next = at + 66;
            let image = video.image(yuv, 480)?;
            if let Some((previous, started)) = pending.replace((image, at)) {
                let delay = Delay::from_numer_denom_ms((at - started).max(20), 1);
                encoder.encode_frame(Frame::from_parts(previous, 0, 0, delay))?;
            }
            Ok(true)
        })?;
        if let Some((last, _)) = pending {
            let delay = Delay::from_numer_denom_ms(66, 1);
            encoder.encode_frame(Frame::from_parts(last, 0, 0, delay))?;
        }
    }
    Ok(gif)
}

/// The sound of the part of a video an animated sticker shows, as WhatsApp's
/// stickers with sound carry it: Ogg Opus, mono, 48 kHz. Returns the audio and
/// its length in seconds.
fn video_sound(mp4: &[u8]) -> Result<(Vec<u8>, u32)> {
    let (mono, rate) = read_video_sound(mp4)?;
    ensure!(rate > 0, "This video has no sound");
    // Opus runs at 48 kHz; linear resampling is plenty for a sticker's sound.
    let resampled: Vec<f32> = if rate == STICKER_AUDIO_RATE {
        mono
    } else {
        let length = (mono.len() as u64 * u64::from(STICKER_AUDIO_RATE) / u64::from(rate)) as usize;
        (0..length)
            .map(|i| {
                let at = i as f64 * f64::from(rate) / f64::from(STICKER_AUDIO_RATE);
                let index = at as usize;
                let next = mono.get(index + 1).copied().unwrap_or(mono[index]);
                let fraction = (at - index as f64) as f32;
                mono[index] * (1.0 - fraction) + next * fraction
            })
            .collect()
    };
    encode_sticker_sound(&resampled)
}

fn encode_sticker_sound(samples: &[f32]) -> Result<(Vec<u8>, u32)> {
    ensure!(
        samples.iter().any(|sample| sample.abs() > 1e-4),
        "This video has no sound"
    );
    let seconds = (samples.len() as u64).div_ceil(u64::from(STICKER_AUDIO_RATE)) as u32;
    Ok((opus_ogg(samples, STICKER_AUDIO_RATE)?, seconds))
}

fn read_video_sound(mp4: &[u8]) -> Result<(Vec<f32>, u32)> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(mp4.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp4");
    let mut demux = match symphonia::default::get_probe().format(
        &hint,
        stream,
        &FormatOptions::default(),
        &MetadataOptions::default(),
    ) {
        Ok(probed) => probed.format,
        // MP4 sample tables already give us the AAC packet boundaries. The
        // sync layer descriptor that Symphonia rejects is not needed here.
        Err(AudioError::Unsupported("isomp4: sl descriptor predefined not mp4")) => {
            return read_mp4_aac(mp4);
        }
        Err(error) => return Err(error).context("This video could not be read"),
    };
    let track = demux
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
        .context("This video has no sound")?;
    let id = track.id;
    let params = track.codec_params.clone();
    decode_sticker_audio(&params, || {
        loop {
            match demux.next_packet() {
                Ok(packet) if packet.track_id() == id => return Ok(Some(packet)),
                Ok(_) => continue,
                Err(AudioError::IoError(error))
                    if error.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(AudioError::ResetRequired) => return Ok(None),
                Err(error) => return Err(error).context("This video's sound could not be read"),
            }
        }
    })
}

/// An MP4's first AAC track and how to decode it.
pub(crate) fn aac_track<R: Read + Seek>(
    reader: &mp4::Mp4Reader<R>,
) -> Result<(u32, CodecParameters)> {
    use mp4::AudioObjectType::{AacLowComplexity, ParametricStereo, SpectralBandReplication};

    let (id, track) = reader
        .tracks()
        .iter()
        .filter(|(_, track)| matches!(track.media_type(), Ok(mp4::MediaType::AAC)))
        .min_by_key(|(id, _)| *id)
        .context("This video has no sound")?;
    let config = track
        .trak
        .mdia
        .minf
        .stbl
        .stsd
        .mp4a
        .as_ref()
        .and_then(|entry| entry.esds.as_ref())
        .map(|esds| &esds.es_desc.dec_config.dec_specific)
        .context("This video's sound is in an unsupported format")?;
    // Explicit HE-AAC and HE-AACv2 signal the AAC-LC core rate and channels
    // first. Symphonia can decode the core and skips the SBR/PS extension data.
    ensure!(
        matches!(
            mp4::AudioObjectType::try_from(config.profile),
            Ok(AacLowComplexity | SpectralBandReplication | ParametricStereo)
        ),
        "This video's sound is in an unsupported format"
    );
    let layout = match config.chan_conf {
        1 => Layout::Mono,
        2 => Layout::Stereo,
        _ => bail!("This video's sound is in an unsupported format"),
    };
    let rate = mp4::SampleFreqIndex::try_from(config.freq_index)
        .context("This video's sound is in an unsupported format")?
        .freq();
    let mut params = CodecParameters::new();
    params
        .for_codec(CODEC_TYPE_AAC)
        .with_sample_rate(rate)
        .with_channel_layout(layout);
    Ok((*id, params))
}

fn read_mp4_aac(mp4: &[u8]) -> Result<(Vec<f32>, u32)> {
    let mut reader = mp4::Mp4Reader::read_header(Cursor::new(mp4), mp4.len() as u64)
        .context("This video could not be read")?;
    let (id, params) = aac_track(&reader)?;
    let mut samples = 1..=reader.sample_count(id)?;
    decode_sticker_audio(&params, || {
        let Some(index) = samples.next() else {
            return Ok(None);
        };
        Ok(reader
            .read_sample(id, index)
            .context("This video's sound could not be read")?
            .map(|sample| {
                Packet::new_from_slice(id, sample.start_time, sample.duration.into(), &sample.bytes)
            }))
    })
}

fn decode_sticker_audio(
    params: &CodecParameters,
    mut next_packet: impl FnMut() -> Result<Option<Packet>>,
) -> Result<(Vec<f32>, u32)> {
    let mut decoder = symphonia::default::get_codecs()
        .make(params, &DecoderOptions::default())
        .context("This video's sound is in an unsupported format")?;
    let mut rate = 0;
    let mut limit = 0;
    let mut mono = Vec::new();
    while let Some(packet) = next_packet()? {
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged packet is skipped, as players do.
            Err(AudioError::DecodeError(_)) => continue,
            Err(error) => return Err(error).context("This video's sound could not be decoded"),
        };
        let spec = *decoded.spec();
        if rate == 0 {
            // HE-AAC can advertise a higher output rate in MP4 than the
            // AAC-LC core Symphonia actually decodes.
            rate = spec.rate;
            limit = (STICKER_SECONDS * f64::from(rate)) as usize;
            mono.reserve(limit);
        }
        ensure!(
            spec.rate == rate && rate > 0,
            "This video's sound could not be decoded"
        );
        let channels = spec.channels.count().max(1);
        let mut samples = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        samples.copy_interleaved_ref(decoded);
        for frame in samples.samples().chunks(channels) {
            mono.push(frame.iter().sum::<f32>() / channels as f32);
        }
        if mono.len() >= limit {
            mono.truncate(limit);
            break;
        }
    }
    Ok((mono, rate))
}

/// Mono samples as an Ogg Opus stream, with the headers WhatsApp's audio uses.
fn opus_ogg(samples: &[f32], rate: u32) -> Result<Vec<u8>> {
    use ogg::writing::{PacketWriteEndInfo, PacketWriter};
    const FRAME: usize = 960;
    let mut encoder = opus::Encoder::new(rate, opus::Channels::Mono, opus::Application::Audio)?;
    encoder.set_bitrate(opus::Bitrate::Bits(48_000))?;
    let pre_skip = u16::try_from(encoder.get_lookahead()?)?;
    let mut writer = PacketWriter::new(Vec::new());
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend(pre_skip.to_le_bytes());
    head.extend(rate.to_le_bytes());
    head.extend([0, 0, 0]);
    writer.write_packet(head, 1, PacketWriteEndInfo::EndPage, 0)?;
    let mut tags = b"OpusTags".to_vec();
    tags.extend(6u32.to_le_bytes());
    tags.extend(b"Brazap");
    tags.extend(0u32.to_le_bytes());
    writer.write_packet(tags, 1, PacketWriteEndInfo::EndPage, 0)?;
    let end = samples.len() + usize::from(pre_skip);
    let packets = end.div_ceil(FRAME);
    let mut encoded = 0u64;
    // Pad through the encoder lookahead even when the PCM ends on a packet boundary.
    for i in 0..packets {
        let start = i * FRAME;
        let mut frame = [0.0; FRAME];
        if let Some(rest) = samples.get(start..) {
            let len = rest.len().min(FRAME);
            frame[..len].copy_from_slice(&rest[..len]);
        }
        let mut packet = vec![0; 4000];
        let size = encoder.encode_float(&frame, &mut packet)?;
        packet.truncate(size);
        encoded += FRAME as u64;
        let last = i + 1 == packets;
        writer.write_packet(
            packet,
            1,
            if last {
                PacketWriteEndInfo::EndStream
            } else {
                PacketWriteEndInfo::NormalPacket
            },
            if last { end as u64 } else { encoded },
        )?;
    }
    Ok(writer.into_inner())
}
