//! Single book processor

use crate::audio::{
    generate_chapters_from_files, inject_chapters, inject_metadata_atomicparsley, parse_cue_file,
    verify_chapter_count, AacEncoder, FFmpeg,
};
use crate::models::{BookFolder, ProcessingResult};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Semaphore;

/// Processor for converting a single audiobook
pub struct Processor {
    ffmpeg: FFmpeg,
    keep_temp: bool,
    encoder: AacEncoder,
    enable_parallel_encoding: bool,
    max_concurrent_files: usize,
    quality_preset: Option<String>,
}

impl Processor {
    /// Create a new processor
    pub fn new() -> Result<Self> {
        Ok(Self {
            ffmpeg: FFmpeg::new()?,
            keep_temp: false,
            encoder: crate::audio::get_encoder(),
            enable_parallel_encoding: true,
            max_concurrent_files: 8,
            quality_preset: None,
        })
    }

    /// Create processor with options
    pub fn with_options(
        keep_temp: bool,
        encoder: AacEncoder,
        enable_parallel_encoding: bool,
        max_concurrent_files: usize,
        quality_preset: Option<String>,
    ) -> Result<Self> {
        Ok(Self {
            ffmpeg: FFmpeg::new()?,
            keep_temp,
            encoder,
            enable_parallel_encoding,
            max_concurrent_files: max_concurrent_files.clamp(1, 32),
            quality_preset,
        })
    }

    /// Process a single book folder
    pub async fn process_book(
        &self,
        book_folder: &BookFolder,
        output_dir: &Path,
        chapter_source: &str,
    ) -> Result<ProcessingResult> {
        let start_time = Instant::now();
        let result = ProcessingResult::new(book_folder.name.clone());

        tracing::info!("=== Starting book processing: {} ===", book_folder.name);

        // Build in a staging folder; only a finished book reaches `final_path`.
        let output_filename = book_folder.get_output_filename();
        let final_path = output_dir.join(&output_filename);
        let staging_dir = create_staging_dir(output_dir)?;
        let output_path = staging_dir.path().join(&output_filename);

        // Create temp directory
        let temp_dir = self.create_temp_dir(&book_folder.name)?;

        // Check if we can use copy mode
        let use_copy = book_folder.can_use_concat_copy();

        tracing::info!(
            "Processing {} - {} tracks, copy_mode={}",
            book_folder.name,
            book_folder.tracks.len(),
            use_copy
        );

        // Get quality profile (auto-detected from source)
        let mut quality = book_folder
            .get_best_quality_profile(true)
            .context("No tracks found")?
            .clone();

        // Resolve the encode target. `apply_preset` honours an explicit preset and
        // otherwise clamps lossless sources to a sane AAC bitrate (issue #18), so
        // both the "no preset" and "--quality source" paths are covered here.
        let source_bitrate = quality.bitrate;
        let was_lossless = quality.is_lossless();
        quality = quality.apply_preset(self.quality_preset.as_deref());

        if let Some(ref preset) = self.quality_preset {
            tracing::info!("Applying quality preset '{}': {}", preset, quality);
        } else if was_lossless {
            tracing::info!(
                "Lossless source ({} kbps): encoding to {} kbps AAC",
                source_bitrate,
                quality.bitrate
            );
        }

        // Length of each track on the output timeline, for the chapter marks.
        let mut track_durations: Vec<f64> = book_folder
            .tracks
            .iter()
            .map(|t| t.quality.duration)
            .collect();

        // Copy mode never encodes, so there is nothing to resolve.
        let encoder = if use_copy {
            self.encoder
        } else {
            self.encoder.for_target(&quality)
        };
        if encoder != self.encoder {
            let reason = format!(
                "{} cannot encode {} without losing bitrate, using {} for this book",
                self.encoder, quality, encoder
            );
            match self.encoder {
                AacEncoder::MediaFoundation { requested: true } => tracing::warn!("{}", reason),
                _ => tracing::info!("{}", reason),
            }
        }

        if book_folder.tracks.len() == 1 {
            // Single file - just convert
            self.ffmpeg
                .convert_single_file(
                    &book_folder.tracks[0].file_path,
                    &output_path,
                    &quality,
                    use_copy,
                    encoder,
                )
                .await
                .context("Failed to convert audio file")?;
        } else if use_copy {
            // Copy mode - can concatenate directly
            let concat_file = temp_dir.join("concat.txt");
            let file_refs: Vec<&Path> = book_folder
                .tracks
                .iter()
                .map(|t| t.file_path.as_path())
                .collect();
            FFmpeg::create_concat_file(&file_refs, &concat_file)?;

            self.ffmpeg
                .concat_files(&concat_file, &output_path)
                .await
                .context("Failed to concatenate audio files")?;
        } else {
            // Transcode mode - encode each file on its own, then join the parts.
            // Joining the sources directly would trust their header durations and
            // leave gaps in the audio, so serial mode only lowers the limit.
            let effective_limit = if self.enable_parallel_encoding {
                self.max_concurrent_files.min(book_folder.tracks.len())
            } else {
                1
            };

            tracing::info!(
                "Encoding {} files with max {} concurrent",
                book_folder.tracks.len(),
                effective_limit
            );

            // Create semaphore to limit concurrent file encodings
            let semaphore = Arc::new(Semaphore::new(effective_limit));

            // Step 1: Encode all files to AAC/M4A in parallel (with throttling)
            let mut encoded_files = Vec::new();
            let mut tasks = Vec::new();

            for (i, track) in book_folder.tracks.iter().enumerate() {
                let temp_output = temp_dir.join(format!("encoded_{:04}.m4a", i));
                encoded_files.push(temp_output.clone());

                tracing::info!(
                    "[{}/{}] Encoding: {} ({:.1} min)",
                    i + 1,
                    book_folder.tracks.len(),
                    track.file_path.file_name().unwrap().to_string_lossy(),
                    track.quality.duration / 60.0
                );

                let ffmpeg = self.ffmpeg.clone();
                let input = track.file_path.clone();
                let output = temp_output;
                let quality = quality.clone();
                let sem = Arc::clone(&semaphore);

                // Spawn parallel encoding task with semaphore
                let task = tokio::spawn(async move {
                    // Acquire permit before encoding (blocks if limit reached)
                    let _permit = sem.acquire().await.unwrap();

                    ffmpeg
                        .convert_single_file(&input, &output, &quality, false, encoder)
                        .await?;

                    // MP3 headers can overstate or merely estimate the length;
                    // the encoded part is what ends up in the book (issue #40).
                    let (duration_ms, _) = ffmpeg.probe_duration_and_title(&output).await?;
                    Ok::<f64, anyhow::Error>(duration_ms as f64 / 1000.0)
                    // Permit automatically released when _permit drops
                });

                tasks.push(task);
            }

            // Wait for all encoding tasks to complete
            for (i, task) in tasks.into_iter().enumerate() {
                match task.await {
                    Ok(Ok(duration)) => track_durations[i] = duration,
                    Ok(Err(e)) => {
                        return Err(e).context(format!("Track {} encoding failed", i));
                    }
                    Err(e) => {
                        return Err(anyhow::anyhow!("Task {} panicked: {}", i, e));
                    }
                }
            }

            tracing::info!(
                "All {} files encoded, now concatenating...",
                encoded_files.len()
            );

            // Step 2: Concatenate the encoded files (fast, no re-encoding)
            let concat_file = temp_dir.join("concat.txt");
            let file_refs: Vec<&Path> = encoded_files.iter().map(|p| p.as_path()).collect();
            FFmpeg::create_concat_file(&file_refs, &concat_file)?;

            self.ffmpeg
                .concat_files(&concat_file, &output_path)
                .await
                .context("Failed to concatenate encoded files")?;
        }

        tracing::info!("Audio processing complete: {}", output_filename);

        // Step 3: Generate and inject chapters
        let chapters = self.generate_chapters(book_folder, chapter_source, &track_durations)?;

        if !chapters.is_empty() {
            tracing::info!("Injecting {} chapters", chapters.len());

            inject_chapters(&output_path, &chapters)
                .await
                .context("Failed to inject chapters")?;

            tracing::info!("✓ Chapter injection complete");
        }

        // Step 4: Inject metadata
        let title = book_folder.get_album_title();
        let artist = book_folder.get_album_artist();
        let year = book_folder.get_year();
        let genre = book_folder.get_genre();
        let comment = book_folder.get_comment();
        let composer = book_folder.get_composer();

        tracing::info!("Injecting metadata using AtomicParsley");
        tracing::debug!("Metadata: title={:?}, artist={:?}", title, artist);

        inject_metadata_atomicparsley(
            &output_path,
            title.as_deref(),
            artist.as_deref(),
            title.as_deref(),  // Use title as album
            artist.as_deref(), // Album artist
            year,
            genre.as_deref(),
            composer.as_deref(),
            comment.as_deref(),
            book_folder.cover_file.as_deref(),
        )
        .await
        .context("Failed to inject metadata")?;

        tracing::info!("✓ Metadata injection complete");

        // The finished file must still carry every chapter (issue #35).
        if !chapters.is_empty() {
            verify_chapter_count(&output_path, chapters.len()).await?;
        }

        std::fs::rename(&output_path, &final_path)
            .with_context(|| format!("Failed to write {}", final_path.display()))?;

        // Clean up temporary cover files: auto-extracted covers (.extracted_cover.jpg)
        // and Audible covers downloaded during build (audiobook-forge-cover-*.jpg).
        if let Some(cover_path) = &book_folder.cover_file {
            let name = cover_path.file_name().and_then(|n| n.to_str());
            let is_extracted = name == Some(".extracted_cover.jpg");
            let is_audible_temp = name
                .map(|n| n.starts_with("audiobook-forge-cover-"))
                .unwrap_or(false);
            if is_extracted || is_audible_temp {
                if let Err(e) = std::fs::remove_file(cover_path) {
                    tracing::debug!("Failed to remove temporary cover file: {}", e);
                } else {
                    tracing::debug!("Cleaned up temporary cover file");
                }
            }
        }

        // Clean up temp directory
        if !self.keep_temp {
            if let Err(e) = std::fs::remove_dir_all(&temp_dir) {
                tracing::warn!("Failed to remove temp directory: {}", e);
            }
        }

        // Calculate processing time
        let processing_time = start_time.elapsed().as_secs_f64();

        tracing::info!(
            "=== Completed: {} in {:.1}s ===",
            book_folder.name,
            processing_time
        );

        // Return success result
        let mut result = result.success(final_path, processing_time, use_copy);
        result.skipped_tracks = book_folder.skipped_tracks;
        Ok(result)
    }

    /// Generate chapters for the book
    fn generate_chapters(
        &self,
        book_folder: &BookFolder,
        chapter_source: &str,
        track_durations: &[f64],
    ) -> Result<Vec<crate::audio::Chapter>> {
        match chapter_source {
            "cue" => {
                // Use CUE file if available
                if let Some(ref cue_file) = book_folder.cue_file {
                    tracing::info!("Using CUE file for chapters: {}", cue_file.display());
                    return parse_cue_file(cue_file);
                }
                Ok(Vec::new())
            }
            "files" | "auto" => {
                // Generate chapters from files
                if book_folder.tracks.len() > 1 {
                    let files: Vec<&Path> = book_folder
                        .tracks
                        .iter()
                        .map(|t| t.file_path.as_path())
                        .collect();

                    tracing::info!(
                        "Generating {} chapters from files",
                        book_folder.tracks.len()
                    );
                    Ok(generate_chapters_from_files(&files, track_durations))
                } else {
                    // Single file - check for CUE
                    if let Some(ref cue_file) = book_folder.cue_file {
                        tracing::info!("Using CUE file for single-file book");
                        parse_cue_file(cue_file)
                    } else {
                        Ok(Vec::new())
                    }
                }
            }
            "none" => Ok(Vec::new()),
            _ => {
                tracing::warn!("Unknown chapter source: {}, using auto", chapter_source);
                self.generate_chapters(book_folder, "auto", track_durations)
            }
        }
    }

    /// Create temporary directory for processing
    fn create_temp_dir(&self, book_name: &str) -> Result<PathBuf> {
        // Unique per call: two books with the same name processed in parallel
        // must not share (and wipe) each other's intermediate files (issue #37).
        let sanitized_name = sanitize_filename::sanitize(book_name);
        let temp_dir = tempfile::Builder::new()
            .prefix(&format!("audiobook-forge-{}-", sanitized_name))
            .tempdir()
            .context("Failed to create temp directory")?
            .keep();

        Ok(temp_dir)
    }
}

/// Create a hidden folder inside `output_dir` (itself created if missing) to
/// build a book in.
///
/// Being on the same filesystem, the finished file can be renamed into place, so
/// a failed or interrupted run never damages an existing book. The folder is
/// removed on drop, and the scanner ignores hidden folders if one is left behind.
pub(super) fn create_staging_dir(output_dir: &Path) -> Result<tempfile::TempDir> {
    std::fs::create_dir_all(output_dir).context("Failed to create output directory")?;
    tempfile::Builder::new()
        .prefix(".audiobook-forge-")
        .tempdir_in(output_dir)
        .with_context(|| format!("Failed to create a folder in {}", output_dir.display()))
}

impl Default for Processor {
    fn default() -> Self {
        Self::new().expect("Failed to create processor")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_processor_creation() {
        let processor = Processor::new();
        assert!(processor.is_ok());
    }

    #[test]
    fn test_processor_with_options() {
        let processor =
            Processor::with_options(true, AacEncoder::AppleSilicon, true, 8, None).unwrap();
        assert!(processor.keep_temp);
        assert_eq!(processor.encoder, AacEncoder::AppleSilicon);
        assert_eq!(processor.max_concurrent_files, 8);
        assert_eq!(processor.quality_preset, None);

        let processor_with_preset =
            Processor::with_options(false, AacEncoder::Native, true, 4, Some("high".to_string()))
                .unwrap();
        assert_eq!(
            processor_with_preset.quality_preset,
            Some("high".to_string())
        );
    }

    #[test]
    fn test_create_temp_dir() {
        let processor = Processor::new().unwrap();
        let temp_dir = processor.create_temp_dir("Test Book").unwrap();

        assert!(temp_dir.exists());
        assert!(temp_dir.to_string_lossy().contains("audiobook-forge"));

        // Two books with the same name must not share a temp dir (issue #37).
        let other = processor.create_temp_dir("Test Book").unwrap();
        assert_ne!(temp_dir, other);
        assert!(temp_dir.exists());

        // Clean up
        std::fs::remove_dir_all(temp_dir).ok();
        std::fs::remove_dir_all(other).ok();
    }
}
