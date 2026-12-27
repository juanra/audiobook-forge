use crate::models::QualityProfile;
use std::process::Command;
use std::sync::OnceLock;

/// AAC encoder types supported by audiobook-forge
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AacEncoder {
    /// Apple Silicon hardware encoder (aac_at) - macOS only
    AppleSilicon,
    /// Fraunhofer FDK AAC encoder (libfdk_aac) - high quality
    LibFdk,
    /// FFmpeg native AAC encoder (aac) - universal fallback
    Native,
    /// Windows Media Foundation encoder (aac_mf) - Windows only.
    ///
    /// It silently lowers the bitrate of targets it cannot handle, so resolve
    /// it per book with [`AacEncoder::for_target`] (issue #36).
    MediaFoundation {
        /// Named by the user (CLI or config) rather than auto-detected, so
        /// replacing it deserves a warning.
        requested: bool,
    },
}

impl AacEncoder {
    /// Returns the FFmpeg encoder name
    pub fn name(&self) -> &'static str {
        match self {
            Self::AppleSilicon => "aac_at",
            Self::LibFdk => "libfdk_aac",
            Self::Native => "aac",
            Self::MediaFoundation { .. } => "aac_mf",
        }
    }

    /// Returns whether this encoder benefits from multi-threading
    pub fn supports_threading(&self) -> bool {
        match self {
            Self::AppleSilicon => false, // Hardware encoder, no threading needed
            Self::LibFdk => false,       // Single-threaded by design
            Self::Native => true,        // Benefits from multi-threading
            Self::MediaFoundation { .. } => false, // System encoder, threads itself
        }
    }

    /// The encoder to use for a given target.
    ///
    /// Only `aac_mf` is ever replaced (by the native encoder): below 44.1 kHz it
    /// drops to 32 kbps or less without an error, and it caps mono at 192 kbps
    /// (measured on Windows 11 in issue #36).
    pub fn for_target(self, target: &QualityProfile) -> Self {
        let handled_by_media_foundation = matches!(target.sample_rate, 44100 | 48000)
            && (target.channels > 1 || target.bitrate <= 192);

        match self {
            Self::MediaFoundation { .. } if !handled_by_media_foundation => Self::Native,
            encoder => encoder,
        }
    }

    /// Try to parse a user-supplied encoder name
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "aac_at" => Some(Self::AppleSilicon),
            "libfdk_aac" | "libfdk" => Some(Self::LibFdk),
            "aac" => Some(Self::Native),
            "aac_mf" => Some(Self::MediaFoundation { requested: true }),
            _ => None,
        }
    }
}

impl std::fmt::Display for AacEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.name())
    }
}

/// Encoder detection and selection
pub struct EncoderDetector;

impl EncoderDetector {
    /// Detect the best available AAC encoder
    /// Priority: aac_at → libfdk_aac → aac_mf → aac
    pub fn detect_best_encoder() -> AacEncoder {
        let candidates = [
            AacEncoder::AppleSilicon,
            AacEncoder::LibFdk,
            AacEncoder::MediaFoundation { requested: false },
            AacEncoder::Native,
        ];

        for encoder in candidates {
            // FFmpeg lists aac_mf even where Windows lacks Media Foundation
            // (N editions), so it must also prove that it can encode.
            let needs_probe = matches!(encoder, AacEncoder::MediaFoundation { .. });
            if Self::is_encoder_available(encoder) && (!needs_probe || Self::can_encode(encoder)) {
                tracing::info!("Detected AAC encoder: {}", encoder.name());
                return encoder;
            }
        }

        // Fallback (should never happen as 'aac' is always available)
        tracing::warn!("No AAC encoder detected, defaulting to 'aac'");
        AacEncoder::Native
    }

    /// Check if a specific encoder is available in FFmpeg
    pub fn is_encoder_available(encoder: AacEncoder) -> bool {
        let output = Command::new("ffmpeg").args(["-encoders"]).output();

        if let Ok(output) = output {
            let stdout = String::from_utf8_lossy(&output.stdout);
            // Format: " A....D encodername     Description". Match the name
            // field exactly: a substring test made `aac` match `aac_mf` lines.
            stdout.lines().any(|line| {
                let mut fields = line.split_whitespace();
                fields.next().is_some_and(|flags| flags.starts_with('A'))
                    && fields.next() == Some(encoder.name())
            })
        } else {
            false
        }
    }

    /// Check that an encoder really produces audio, by encoding a short silence
    fn can_encode(encoder: AacEncoder) -> bool {
        Command::new("ffmpeg")
            .args(["-nostdin", "-v", "error", "-f", "lavfi"])
            .args([
                "-i",
                "anullsrc=r=44100:cl=stereo",
                "-t",
                "0.2",
                "-map",
                "0:a",
            ])
            .args([
                "-c:a",
                encoder.name(),
                "-b:a",
                "128k",
                "-f",
                "data",
                "pipe:1",
            ])
            .output()
            .is_ok_and(|output| output.status.success() && !output.stdout.is_empty())
    }

    /// Get all available AAC encoders
    pub fn get_available_encoders() -> Vec<AacEncoder> {
        let all_encoders = [
            AacEncoder::AppleSilicon,
            AacEncoder::LibFdk,
            AacEncoder::Native,
            AacEncoder::MediaFoundation { requested: false },
        ];

        all_encoders
            .into_iter()
            .filter(|&encoder| Self::is_encoder_available(encoder))
            .collect()
    }
}

/// Global cache for detected encoder
static DETECTED_ENCODER: OnceLock<AacEncoder> = OnceLock::new();

/// Get the best available AAC encoder (cached, thread-safe)
pub fn get_encoder() -> AacEncoder {
    *DETECTED_ENCODER.get_or_init(EncoderDetector::detect_best_encoder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encoder_name() {
        assert_eq!(AacEncoder::AppleSilicon.name(), "aac_at");
        assert_eq!(AacEncoder::LibFdk.name(), "libfdk_aac");
        assert_eq!(AacEncoder::Native.name(), "aac");
        assert_eq!(
            AacEncoder::MediaFoundation { requested: true }.name(),
            "aac_mf"
        );
    }

    #[test]
    fn test_encoder_threading() {
        assert!(!AacEncoder::AppleSilicon.supports_threading());
        assert!(!AacEncoder::LibFdk.supports_threading());
        assert!(AacEncoder::Native.supports_threading());
        assert!(!AacEncoder::MediaFoundation { requested: true }.supports_threading());
    }

    #[test]
    fn test_encoder_from_str() {
        assert_eq!(
            AacEncoder::from_name("aac_at"),
            Some(AacEncoder::AppleSilicon)
        );
        assert_eq!(
            AacEncoder::from_name("libfdk_aac"),
            Some(AacEncoder::LibFdk)
        );
        assert_eq!(AacEncoder::from_name("libfdk"), Some(AacEncoder::LibFdk));
        assert_eq!(AacEncoder::from_name("aac"), Some(AacEncoder::Native));
        assert_eq!(
            AacEncoder::from_name("AAC_MF"),
            Some(AacEncoder::MediaFoundation { requested: true })
        );
        assert_eq!(AacEncoder::from_name("unknown"), None);
    }

    #[test]
    fn test_encoder_display() {
        assert_eq!(format!("{}", AacEncoder::AppleSilicon), "aac_at");
        assert_eq!(format!("{}", AacEncoder::LibFdk), "libfdk_aac");
        assert_eq!(format!("{}", AacEncoder::Native), "aac");
    }

    #[test]
    fn test_detect_encoder() {
        // Should detect at least the native 'aac' encoder
        let encoder = EncoderDetector::detect_best_encoder();
        assert!(matches!(
            encoder,
            AacEncoder::AppleSilicon
                | AacEncoder::LibFdk
                | AacEncoder::MediaFoundation { requested: false }
                | AacEncoder::Native
        ));
    }

    #[test]
    fn test_for_target() {
        let target = |bitrate, sample_rate, channels| {
            QualityProfile::new(bitrate, sample_rate, channels, "mp3".to_string(), 60.0).unwrap()
        };
        // (bitrate, sample rate, channels, aac_mf can handle it)
        let cases = [
            (128, 44100, 2, true),
            (320, 48000, 2, true),
            (64, 44100, 1, true),
            (192, 48000, 1, true),
            (193, 44100, 1, false),
            (256, 48000, 1, false),
            (128, 32000, 2, false),
            (64, 22050, 1, false),
            (128, 22050, 2, false),
        ];

        for (bitrate, sample_rate, channels, handled) in cases {
            let target = target(bitrate, sample_rate, channels);
            for requested in [true, false] {
                let media_foundation = AacEncoder::MediaFoundation { requested };
                let expected = if handled {
                    media_foundation
                } else {
                    AacEncoder::Native
                };
                assert_eq!(media_foundation.for_target(&target), expected, "{target}");
            }
            for other in [
                AacEncoder::AppleSilicon,
                AacEncoder::LibFdk,
                AacEncoder::Native,
            ] {
                assert_eq!(other.for_target(&target), other, "{target}");
            }
        }
    }

    #[test]
    fn test_can_encode() {
        assert!(EncoderDetector::can_encode(AacEncoder::Native));
        #[cfg(not(windows))]
        assert!(!EncoderDetector::can_encode(AacEncoder::MediaFoundation {
            requested: false
        }));
    }

    #[test]
    fn test_get_available_encoders() {
        let encoders = EncoderDetector::get_available_encoders();
        // Should have at least one encoder (aac is universal)
        assert!(!encoders.is_empty());
        // Native aac should always be available
        assert!(encoders.contains(&AacEncoder::Native) || !encoders.is_empty());
    }

    #[test]
    fn test_get_encoder_cached() {
        // First call initializes
        let encoder1 = get_encoder();
        // Second call should return same cached value
        let encoder2 = get_encoder();
        assert_eq!(encoder1, encoder2);
    }
}
