//! The local speech model is a Q8_0 GGUF published
//! by handy-computer for transcribe.cpp, pinned to one Hugging Face revision and
//! verified by its exact size and SHA-256 after downloading.

/// The speech model used for new transcriptions.
#[derive(Debug, PartialEq, Eq)]
pub struct SpeechModel {
    /// The value saved in `TranscriptionSettings::model`.
    pub id: &'static str,
    /// Identifies the engine and model that produced a stored transcript.
    pub name: &'static str,
    /// Shown in Settings and transcript tooltips (a product name, not translated).
    pub title: &'static str,
    /// Credit the model's license asks for, shown in Settings.
    pub attribution: Option<&'static str>,
    repository: &'static str,
    revision: &'static str,
    pub(super) file: &'static str,
    sha256: &'static str,
    pub bytes: u64,
    /// The GGUF's `general.architecture` and variant, checked after loading.
    pub(super) architecture: &'static str,
    pub(super) variant: &'static str,
}

/// The languages Parakeet TDT 0.6B v3 transcribes. It detects which one it
/// hears and takes no language hint.
pub const PARAKEET_V3_LANGUAGES: [&str; 25] = [
    "bg", "hr", "cs", "da", "nl", "en", "et", "fi", "fr", "de", "el", "hu", "it", "lv", "lt", "mt",
    "pl", "pt", "ro", "ru", "sk", "sl", "es", "sv", "uk",
];

pub const DEFAULT_MODEL: &str = "parakeet-v3";
pub const MODELS: [SpeechModel; 1] = [SpeechModel {
    id: DEFAULT_MODEL,
    name: "parakeet-tdt-0.6b-v3-q8_0",
    title: "Parakeet v3",
    attribution: Some(
        "Parakeet TDT 0.6B v3 by NVIDIA, licensed under CC BY 4.0; converted to GGUF by handy-computer.",
    ),
    repository: "handy-computer/parakeet-tdt-0.6b-v3-gguf",
    revision: "85ac09ea12fc4b1112fa76810059364bc6adc9de",
    file: "parakeet-tdt-0.6b-v3-Q8_0.gguf",
    sha256: "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7",
    bytes: 739_508_576,
    architecture: "parakeet",
    variant: "tdt-0.6b-v3",
}];

/// Remove old weights after Parakeet is ready. Archived transcripts stay intact.
pub(super) const LEGACY_FILES: [&str; 6] = [
    "whisper-base-Q8_0.gguf",
    "whisper-small-Q8_0.gguf",
    "whisper-large-v3-turbo-Q8_0.gguf",
    "ggml-base-q5_1.bin",
    "ggml-small-q5_1.bin",
    "ggml-large-v3-turbo-q5_0.bin",
];

impl SpeechModel {
    /// The model saved in settings; unknown values fall back to the default.
    pub fn find(id: &str) -> &'static SpeechModel {
        Self::get(id).unwrap_or(&MODELS[0])
    }
    pub fn get(id: &str) -> Option<&'static SpeechModel> {
        MODELS.iter().find(|m| m.id == id)
    }

    /// Older transcripts keep the name of the engine that actually produced them.
    pub fn transcript_title(name: &str) -> Option<&'static str> {
        match name {
            "whisper-base-q5_1" | "whisper-base-q8_0" => Some("Whisper base"),
            "whisper-small-q5_1" | "whisper-small-q8_0" => Some("Whisper small"),
            "whisper-large-v3-turbo-q5_0" | "whisper-large-v3-turbo-q8_0" => {
                Some("Whisper large-v3 turbo")
            }
            _ => MODELS.iter().find(|m| m.name == name).map(|m| m.title),
        }
    }

    pub(super) fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repository, self.revision, self.file
        )
    }
    pub(super) fn sha256(&self) -> &'static str {
        self.sha256
    }
    pub(super) fn path(&self, cache: &std::path::Path) -> std::path::PathBuf {
        super::files::folder(cache).join(self.file)
    }
    pub fn downloaded(&self, cache: &std::path::Path) -> bool {
        std::fs::metadata(self.path(cache)).map(|m| m.len()).ok() == Some(self.bytes)
    }
    /// Whisper takes the app language as a hint; Parakeet always detects it.
    #[cfg_attr(not(feature = "transcription"), allow(dead_code))]
    pub(super) fn takes_language_hint(&self) -> bool {
        self.architecture == "whisper"
    }
}
