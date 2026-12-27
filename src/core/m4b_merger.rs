//! M4B file merger for lossless concatenation

use crate::audio::{inject_chapters, inject_metadata_atomicparsley, verify_chapter_count};
use crate::audio::{merge_chapter_lists, read_m4b_chapters, Chapter, FFmpeg};
use crate::models::{BookFolder, QualityProfile};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Merger for combining multiple M4B files
pub struct M4bMerger {
    ffmpeg: FFmpeg,
    keep_temp: bool,
}

impl M4bMerger {
    /// Create a new M4B merger
    pub fn new() -> Result<Self> {
        Ok(Self {
            ffmpeg: FFmpeg::new()?,
            keep_temp: false,
        })
    }

    /// Create merger with options
    pub fn with_options(keep_temp: bool) -> Result<Self> {
        Ok(Self {
            ffmpeg: FFmpeg::new()?,
            keep_temp,
        })
    }

    /// Merge multiple M4B files into one
    pub async fn merge_m4b_files(
        &self,
        book_folder: &BookFolder,
        output_dir: &Path,
    ) -> Result<PathBuf> {
        // The scanner already ordered these naturally; re-sorting here would be a
        // second source of truth for playback order, which is what allowed the
        // ordering bug in issue #31 to hide.
        let m4b_files = book_folder.m4b_files.clone();

        tracing::info!(
            "Merging {} M4B files for: {}",
            m4b_files.len(),
            book_folder.name
        );

        let source_profiles: Vec<QualityProfile> = futures::future::try_join_all(
            m4b_files
                .iter()
                .map(|file| self.ffmpeg.probe_audio_file(file)),
        )
        .await
        .context("Failed to inspect source M4B audio streams")?;
        Self::validate_copy_compatibility(&source_profiles)?;

        // Create temp directory
        let temp_dir = self.create_temp_dir(&book_folder.name)?;

        // Step 1: Extract chapters from all files
        tracing::info!("Extracting chapters from source files...");
        let mut chapter_parts: Vec<(Vec<Chapter>, u64)> = Vec::new();

        for m4b_file in &m4b_files {
            // The full media duration is required to position every later
            // chapter correctly. Continuing without it would knowingly emit
            // shifted chapter metadata, so a probe failure aborts the merge.
            let (duration_ms, embedded_title) = self
                .ffmpeg
                .probe_duration_and_title(m4b_file)
                .await
                .with_context(|| {
                    format!("Failed to determine duration of {}", m4b_file.display())
                })?;
            let chapters = match read_m4b_chapters(m4b_file).await {
                Ok(chapters) => {
                    tracing::debug!(
                        "  {} chapters from: {}",
                        chapters.len(),
                        m4b_file.file_name().unwrap_or_default().to_string_lossy()
                    );
                    chapters
                }
                Err(e) => {
                    tracing::warn!("Could not read chapters from {}: {}", m4b_file.display(), e);
                    Vec::new()
                }
            };

            // Fallback: when a source file carries no internal chapters, treat the
            // whole file as a single chapter so merging incremental (one-file-per-
            // chapter) audiobooks still produces a chapterized output (issue #15).
            let chapters = if chapters.is_empty() {
                vec![self.synthesize_file_chapter(m4b_file, duration_ms, embedded_title)]
            } else {
                chapters
            };

            chapter_parts.push((chapters, duration_ms));
        }

        // Merge chapter lists with adjusted timestamps
        let merged_chapters = merge_chapter_lists(&chapter_parts);
        tracing::info!("Total merged chapters: {}", merged_chapters.len());

        // Step 2: Create concat file for FFmpeg
        let concat_file = temp_dir.join("concat.txt");
        let file_refs: Vec<&Path> = m4b_files.iter().map(|p| p.as_path()).collect();
        FFmpeg::create_concat_file(&file_refs, &concat_file)?;

        // Step 3: Concatenate audio losslessly
        let output_filename = book_folder.get_output_filename();
        let final_path = output_dir.join(&output_filename);
        let staging_dir = super::processor::create_staging_dir(output_dir)?;
        let output_path = staging_dir.path().join(&output_filename);

        tracing::info!("Concatenating audio (lossless copy mode)...");

        self.ffmpeg
            .concat_files(&concat_file, &output_path)
            .await
            .context("Failed to concatenate M4B files")?;

        // Step 4: Inject merged chapters
        if !merged_chapters.is_empty() {
            tracing::info!("Injecting {} merged chapters...", merged_chapters.len());

            inject_chapters(&output_path, &merged_chapters)
                .await
                .context("Failed to inject chapters")?;
        }

        // Step 5: Copy metadata from first file
        tracing::info!("Copying metadata from first source file...");
        self.copy_metadata_from_first(&m4b_files[0], &output_path, book_folder)
            .await?;

        // The finished file must still carry every chapter (issue #35).
        if !merged_chapters.is_empty() {
            verify_chapter_count(&output_path, merged_chapters.len()).await?;
        }

        std::fs::rename(&output_path, &final_path)
            .with_context(|| format!("Failed to write {}", final_path.display()))?;

        // Clean up
        if !self.keep_temp {
            if let Err(e) = std::fs::remove_dir_all(&temp_dir) {
                tracing::warn!("Failed to remove temp directory: {}", e);
            }
        }

        tracing::info!("M4B merge complete: {}", final_path.display());

        Ok(final_path)
    }

    /// Reject streams that cannot be safely passed to FFmpeg copy-concat.
    /// The concat demuxer accepts incompatible streams without an error, which
    /// can produce an M4B with incorrect timing or channel parameters.
    fn validate_copy_compatibility(profiles: &[QualityProfile]) -> Result<()> {
        let Some(first) = profiles.first() else {
            anyhow::bail!("No M4B audio streams were found to concatenate");
        };

        if !matches!(first.codec.to_lowercase().as_str(), "aac" | "alac") {
            anyhow::bail!(
                "M4B stream codec '{}' cannot be concatenated losslessly; normalize the source files first",
                first.codec
            );
        }

        if let Some(incompatible) = profiles[1..]
            .iter()
            .find(|profile| !Self::is_copy_compatible(first, profile))
        {
            anyhow::bail!(
                "M4B audio streams are incompatible for lossless concatenation (first: {} Hz/{} ch/{}, incompatible: {} Hz/{} ch/{}); normalize the source files first",
                first.sample_rate,
                first.channels,
                first.codec,
                incompatible.sample_rate,
                incompatible.channels,
                incompatible.codec
            );
        }

        Ok(())
    }

    /// FFmpeg copy-concat requires stable stream structure, but measured average
    /// bitrate may legitimately differ between otherwise compatible VBR parts.
    fn is_copy_compatible(first: &QualityProfile, other: &QualityProfile) -> bool {
        first.sample_rate == other.sample_rate
            && first.channels == other.channels
            && first.codec.eq_ignore_ascii_case(&other.codec)
    }

    /// Synthesize a single chapter spanning the full duration of a source file.
    ///
    /// Used as a fallback when a source M4B has no internal chapters (issue #15).
    /// The chapter title is taken from the file's embedded `title` tag, falling
    /// back to the filename stem. The chapter number is provisional — the caller's
    /// `merge_chapter_lists` renumbers chapters sequentially across all files.
    fn synthesize_file_chapter(
        &self,
        m4b_file: &Path,
        duration_ms: u64,
        embedded_title: Option<String>,
    ) -> Chapter {
        let title = embedded_title.unwrap_or_else(|| {
            m4b_file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "Chapter".to_string())
        });

        Chapter::new(1, title, 0, duration_ms)
    }

    /// Copy metadata from first source file to output
    async fn copy_metadata_from_first(
        &self,
        source: &Path,
        output: &Path,
        book_folder: &BookFolder,
    ) -> Result<()> {
        // Extract metadata from first file using ffprobe
        let metadata = self.ffmpeg.probe_metadata(source).await?;

        // Use folder name as title if not in metadata
        let title = metadata.title.or_else(|| Some(book_folder.name.clone()));
        let artist = metadata.artist;
        let album = metadata.album.or_else(|| title.clone());
        let album_artist = metadata.album_artist;
        let year = metadata.year;
        let genre = metadata.genre;
        let composer = metadata.composer;
        let comment = metadata.comment;

        inject_metadata_atomicparsley(
            output,
            title.as_deref(),
            artist.as_deref(),
            album.as_deref(),
            album_artist.as_deref(),
            year,
            genre.as_deref(),
            composer.as_deref(),
            comment.as_deref(),
            book_folder.cover_file.as_deref(),
        )
        .await
        .context("Failed to inject metadata")?;

        Ok(())
    }

    /// Create temporary directory
    fn create_temp_dir(&self, book_name: &str) -> Result<PathBuf> {
        // Unique per call: two books with the same name processed in parallel
        // must not share (and wipe) each other's intermediate files (issue #37).
        let sanitized_name = sanitize_filename::sanitize(book_name);
        let temp_dir = tempfile::Builder::new()
            .prefix(&format!("audiobook-forge-merge-{}-", sanitized_name))
            .tempdir()
            .context("Failed to create temp directory")?
            .keep();

        Ok(temp_dir)
    }
}

impl Default for M4bMerger {
    fn default() -> Self {
        Self::new().expect("Failed to create M4B merger")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::QualityProfile;

    #[test]
    fn incompatible_streams_are_rejected_before_concat() {
        let mono_44khz = QualityProfile::new(64, 44_100, 1, "aac".to_string(), 1.0).unwrap();
        let stereo_48khz = QualityProfile::new(128, 48_000, 2, "aac".to_string(), 1.0).unwrap();

        assert!(M4bMerger::validate_copy_compatibility(&[mono_44khz, stereo_48khz]).is_err());
    }

    #[test]
    fn compatible_vbr_streams_keep_copy_concat() {
        let part1 = QualityProfile::new(62, 48_000, 2, "aac".to_string(), 1.0).unwrap();
        let part2 = QualityProfile::new(63, 48_000, 2, "aac".to_string(), 1.0).unwrap();

        assert!(M4bMerger::validate_copy_compatibility(&[part1, part2]).is_ok());
    }

    #[test]
    fn compatible_surround_streams_keep_copy_concat() {
        let part1 = QualityProfile::new(256, 48_000, 6, "aac".to_string(), 1.0).unwrap();
        let part2 = QualityProfile::new(255, 48_000, 6, "aac".to_string(), 1.0).unwrap();

        assert!(M4bMerger::validate_copy_compatibility(&[part1, part2]).is_ok());
    }
}
