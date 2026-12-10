use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use super::{
    STICKER_AUDIO_RATE, STICKER_FPS, STICKER_FRAME_MS, STICKER_MILLIS, STICKER_SECONDS,
    STICKER_SIDE,
};

pub(super) fn executable() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(path) = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join(name)))
        .filter(|path| path.is_file())
    {
        return Some(path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(
            ["/opt/homebrew/bin", "/usr/local/bin"]
                .into_iter()
                .filter(|_| cfg!(target_os = "macos"))
                .map(PathBuf::from),
        )
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn ffmpeg_command(program: &Path, path: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    // A media container may not point the decoder at network URLs or playlists.
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-format_whitelist",
            "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,asf,mpeg,mpegts,flv,ogg,rm,ivf,nut,mxf,webp,gif",
            "-threads",
            "2",
            "-i",
        ])
        .arg(path)
        .args(["-t", &STICKER_SECONDS.to_string()])
        .args(args)
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

async fn output(program: &Path, path: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let mut command = ffmpeg_command(program, path, args);
    let output = tokio::time::timeout(Duration::from_secs(60), command.output())
        .await
        .context("Video conversion timed out")??;
    ensure!(
        output.status.success(),
        "FFmpeg could not convert this video"
    );
    Ok(output.stdout)
}

pub(super) async fn convert_sticker(
    program: &Path,
    path: &Path,
    sound: bool,
) -> Result<(Vec<u8>, Option<(Vec<u8>, u32)>)> {
    let audio = if sound {
        let rate = STICKER_AUDIO_RATE.to_string();
        let pcm = output(
            program,
            path,
            &[
                "-map", "0:a:0", "-vn", "-ac", "1", "-ar", &rate, "-f", "f32le",
            ],
        )
        .await
        .context("This video's sound could not be decoded")?;
        Some(
            tokio::task::spawn_blocking(move || {
                let samples: Vec<f32> = pcm
                    .chunks_exact(4)
                    .map(|sample| f32::from_le_bytes(sample.try_into().expect("four bytes")))
                    .collect();
                super::encode_sticker_sound(&samples)
            })
            .await??,
        )
    } else {
        None
    };
    // Bicubic ringing bleeds bright pixels into black bars before crop detection.
    let filter = format!(
        "fps={STICKER_FPS},scale={STICKER_SIDE}:{STICKER_SIDE}:force_original_aspect_ratio=decrease:flags=bilinear,\
         format=rgba,pad={STICKER_SIDE}:{STICKER_SIDE}:(ow-iw)/2:(oh-ih)/2:color=black@0"
    );
    let frame_limit = STICKER_MILLIS / STICKER_FRAME_MS;
    let mut command = ffmpeg_command(
        program,
        path,
        &[
            "-map",
            "0:v:0",
            "-an",
            "-filter_threads",
            "2",
            "-vf",
            &filter,
            "-frames:v",
            &frame_limit.to_string(),
            "-threads:v",
            "1",
            "-pix_fmt",
            "rgba",
            "-f",
            "rawvideo",
        ],
    );
    let frames = tokio::time::timeout(Duration::from_secs(60), async {
        let mut child = command.stdout(Stdio::piped()).spawn()?;
        let mut stdout = child.stdout.take().context("FFmpeg has no output stream")?;
        let mut frames = Vec::new();
        let frame_size = (STICKER_SIDE * STICKER_SIDE * 4) as usize;
        // Keep one buffer per frame instead of collecting a second copy of
        // the whole clip from the pipe at the higher frame rate.
        for index in 0..frame_limit {
            let mut pixels = vec![0; frame_size];
            let read = stdout.read(&mut pixels).await?;
            if read == 0 {
                break;
            }
            stdout.read_exact(&mut pixels[read..]).await?;
            let image = image::RgbaImage::from_raw(STICKER_SIDE, STICKER_SIDE, pixels)
                .expect("one complete RGBA frame");
            frames.push((image, index * STICKER_FRAME_MS));
        }
        drop(stdout);
        ensure!(
            child.wait().await?.success(),
            "FFmpeg could not convert this video"
        );
        Ok::<_, anyhow::Error>(frames)
    })
    .await
    .context("Video conversion timed out")?
    .context("This video's frames could not be decoded")?;
    tokio::task::spawn_blocking(move || {
        let duration = frames.len() as u32 * STICKER_FRAME_MS;
        Ok((super::animated_sticker(frames, duration)?, audio))
    })
    .await?
}
