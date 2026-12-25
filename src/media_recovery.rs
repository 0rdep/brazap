use crate::media_retry::RecoveryError;
use crate::model::Message;
use anyhow::{Context, Result};
use std::path::Path;
use whatsapp_rust::download::{ClientDownloadError, DownloadLimits, Downloadable, MediaType};
use whatsapp_rust::{
    Client, MediaRetryResult, MediaReuploadError, MediaReuploadRequest, MessageRef,
};

// Preserve the original encryption key and integrity hashes. Only the expired
// CDN reference changes; retained message protobufs remain untouched.
struct Refreshed<'a> {
    original: &'a dyn Downloadable,
    path: String,
}
impl Downloadable for Refreshed<'_> {
    fn direct_path(&self) -> Option<&str> {
        Some(&self.path)
    }
    fn media_key(&self) -> Option<&[u8]> {
        self.original.media_key()
    }
    fn file_enc_sha256(&self) -> Option<&[u8]> {
        self.original.file_enc_sha256()
    }
    fn file_sha256(&self) -> Option<&[u8]> {
        self.original.file_sha256()
    }
    fn file_length(&self) -> Option<u64> {
        self.original.file_length()
    }
    fn app_info(&self) -> MediaType {
        self.original.app_info()
    }
}

/// Media up to this size downloads into memory and may be kept in SQLite. Larger media
/// streams straight to a file; documents are never kept, at any size.
pub(crate) const KEEP_LIMIT: u64 = 128 * 1024 * 1024;

pub(crate) async fn download(
    client: &Client,
    message: &Message,
    media: &dyn Downloadable,
) -> Result<Vec<u8>> {
    let limits = DownloadLimits::new(KEEP_LIMIT * 2, KEEP_LIMIT);
    match client.download(media, limits).await {
        Ok(bytes) => return Ok(bytes),
        Err(ClientDownloadError::ReferenceRejected(_)) => {}
        Err(error) => return Err(error.into()),
    }
    let path = renew(client, message, media).await?;
    client
        .download(
            &Refreshed {
                original: media,
                path,
            },
            limits,
        )
        .await
        .context("Could not download the restored attachment")
}

/// Downloads media of any size into `path` without holding it in memory. It is written
/// beside `path` first, so a failed download leaves an existing file untouched.
pub(crate) async fn download_to_file(
    client: &Client,
    message: &Message,
    media: &dyn Downloadable,
    path: &Path,
) -> Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let partial = tempfile::Builder::new()
        .prefix(".brazap-download-")
        .tempfile_in(dir)
        .context("Cannot write to the chosen folder")?;
    // Bounded limits make the library stream into the file instead of buffering it.
    let limits = DownloadLimits::new(u64::MAX, u64::MAX);
    let file = match client
        .download_to_writer(media, partial.reopen()?, limits)
        .await
    {
        Ok(file) => file,
        Err(ClientDownloadError::ReferenceRejected(_)) => {
            let renewed = renew(client, message, media).await?;
            let file = partial.reopen()?;
            file.set_len(0)?;
            client
                .download_to_writer(
                    &Refreshed {
                        original: media,
                        path: renewed,
                    },
                    file,
                    limits,
                )
                .await
                .context("Could not download the restored attachment")?
        }
        Err(error) => return Err(error.into()),
    };
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || -> Result<()> {
        file.sync_all()?;
        drop(file);
        partial
            .persist(&path)
            .map_err(|error| error.error)
            .context("Cannot save the attachment there")?;
        Ok(())
    })
    .await?
}

/// Asks the phone to upload media again when its CDN reference expired, returning the new path.
async fn renew(client: &Client, message: &Message, media: &dyn Downloadable) -> Result<String> {
    let key: &[u8; 32] = media
        .media_key()
        .context("This attachment link expired and cannot be renewed on this device.")?
        .try_into()
        .context("This attachment has an invalid encryption key.")?;
    let chat = message.chat.parse()?;
    let sender = if message.sender == "self" {
        None
    } else {
        Some(message.sender.parse::<whatsapp_rust::Jid>()?)
    };
    // Some media entry points project the saved payload without its from_me
    // flag. An own PN/LID still identifies our original upload accurately.
    let from_me = message.from_me
        || message.sender == "self"
        || sender.as_ref().is_some_and(|sender| {
            [client.pn(), client.lid()]
                .iter()
                .flatten()
                .any(|own| own.to_non_ad() == sender.to_non_ad())
        });
    let target = MessageRef::new(
        &chat,
        whatsapp_rust::MessageId::new(&message.id)?,
        sender.as_ref(),
        from_me,
    )?;
    let result = client
        .media_reupload()
        .request(&MediaReuploadRequest {
            target,
            media_key: key,
        })
        .await;
    match result {
        Ok(MediaRetryResult::Success { direct_path }) => Ok(direct_path),
        Ok(MediaRetryResult::NotFound) => Err(RecoveryError::NotFound.into()),
        Ok(_) => Err(RecoveryError::Failed.into()),
        Err(error) => {
            log::debug!("Attachment renewal failed: {error:?}");
            Err(match error {
                MediaReuploadError::Timeout { .. } | MediaReuploadError::Rejected { .. } => {
                    RecoveryError::Unanswered
                }
                _ => RecoveryError::Interrupted,
            }
            .into())
        }
    }
}
