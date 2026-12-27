//! Batch processor for parallel audiobook processing

use crate::audio::AacEncoder;
use crate::core::{smart_retry_async, Processor, RetryConfig};
use crate::models::{BookFolder, ProcessingResult};
use anyhow::Result;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::{mpsc, Semaphore};

/// Batch processor for converting multiple audiobooks in parallel
pub struct BatchProcessor {
    /// Number of parallel workers
    workers: usize,
    /// Keep temporary files for debugging
    keep_temp: bool,
    /// AAC encoder to use
    encoder: AacEncoder,
    /// Enable parallel file encoding
    enable_parallel_encoding: bool,
    /// Effective maximum number of books processed concurrently
    max_concurrent_encodes: usize,
    /// Maximum concurrent file encodings per book
    max_concurrent_files: usize,
    /// Quality preset override
    quality_preset: Option<String>,
    /// Retry configuration
    retry_config: RetryConfig,
}

impl BatchProcessor {
    /// Create a new batch processor with default settings
    pub fn new(workers: usize) -> Self {
        let workers = workers.clamp(1, 16);
        Self {
            workers,
            keep_temp: false,
            encoder: crate::audio::get_encoder(),
            enable_parallel_encoding: true,
            // The default safety cap is two books, or fewer when the worker
            // count itself is lower.
            max_concurrent_encodes: 2.min(workers),
            max_concurrent_files: 8, // Default: 8 concurrent files per book
            quality_preset: None,
            retry_config: RetryConfig::new(),
        }
    }

    /// Create batch processor with custom options
    #[allow(clippy::too_many_arguments)] // mirrors independent CLI/config settings
    pub fn with_options(
        workers: usize,
        keep_temp: bool,
        encoder: AacEncoder,
        enable_parallel_encoding: bool,
        max_concurrent_encodes: usize,
        max_concurrent_files: usize,
        quality_preset: Option<String>,
        retry_config: RetryConfig,
    ) -> Self {
        let workers = workers.clamp(1, 16);
        Self {
            workers,
            keep_temp,
            encoder,
            enable_parallel_encoding,
            // `workers` is the user-facing batch concurrency setting. The
            // encoding cap may lower it further, but must never let `-j` be
            // exceeded.
            max_concurrent_encodes: max_concurrent_encodes.clamp(1, 16).min(workers),
            max_concurrent_files: max_concurrent_files.clamp(1, 32),
            quality_preset,
            retry_config,
        }
    }

    /// Process multiple books in parallel
    pub async fn process_batch(
        &self,
        books: Vec<BookFolder>,
        output_dir: &Path,
        chapter_source: &str,
    ) -> Vec<ProcessingResult> {
        let total_books = books.len();

        if total_books == 0 {
            return Vec::new();
        }

        tracing::info!(
            "Starting batch processing: {} books with {} workers (max {} concurrent encodes)",
            total_books,
            self.workers,
            self.max_concurrent_encodes
        );

        // Each permit covers one complete book-processing task.
        let book_semaphore = Arc::new(Semaphore::new(self.max_concurrent_encodes));

        // Create channel for collecting results
        let (result_tx, mut result_rx) = mpsc::channel(total_books);

        // Spawn tasks for each book
        let mut handles = Vec::new();

        for (index, book) in books.into_iter().enumerate() {
            let result_tx = result_tx.clone();
            let output_dir = output_dir.to_path_buf();
            let chapter_source = chapter_source.to_string();
            let keep_temp = self.keep_temp;
            let encoder = self.encoder;
            let enable_parallel_encoding = self.enable_parallel_encoding;
            let max_concurrent_files = self.max_concurrent_files;
            let quality_preset = self.quality_preset.clone();
            let book_semaphore = Arc::clone(&book_semaphore);
            let retry_config = self.retry_config.clone();

            let handle = tokio::spawn(async move {
                // Acquire one worker permit for the full lifetime of this book.
                let _permit = book_semaphore.acquire().await.unwrap();

                tracing::info!("[{}/{}] Processing: {}", index + 1, total_books, book.name);

                // Process with retry logic
                let result = smart_retry_async(&retry_config, || {
                    Self::process_single_book(
                        &book,
                        &output_dir,
                        &chapter_source,
                        keep_temp,
                        encoder,
                        enable_parallel_encoding,
                        max_concurrent_files,
                        quality_preset.clone(),
                    )
                })
                .await
                .unwrap_or_else(|e| {
                    // If all retries fail, return a failure result
                    tracing::error!("✗ {}: {:?}", book.name, e);
                    ProcessingResult::new(book.name.clone())
                        .failure(format!("All retries failed: {:?}", e), 0.0)
                });

                // Send result through channel
                let _ = result_tx.send(result).await;
            });

            handles.push(handle);
        }

        // Drop the original sender so the receiver knows when all tasks are done
        drop(result_tx);

        // Collect all results
        let mut results = Vec::new();
        while let Some(result) = result_rx.recv().await {
            results.push(result);
        }

        // Wait for all tasks to complete
        for handle in handles {
            let _ = handle.await;
        }

        tracing::info!(
            "Batch processing complete: {}/{} successful",
            results.iter().filter(|r| r.success).count(),
            results.len()
        );

        results
    }

    /// Process a single book (internal helper)
    #[allow(clippy::too_many_arguments)] // per-task copies of the batch settings
    async fn process_single_book(
        book: &BookFolder,
        output_dir: &Path,
        chapter_source: &str,
        keep_temp: bool,
        encoder: AacEncoder,
        enable_parallel_encoding: bool,
        max_concurrent_files: usize,
        quality_preset: Option<String>,
    ) -> Result<ProcessingResult> {
        let processor = Processor::with_options(
            keep_temp,
            encoder,
            enable_parallel_encoding,
            max_concurrent_files,
            quality_preset,
        )?;

        let result = processor
            .process_book(book, output_dir, chapter_source)
            .await?;

        tracing::info!("✓ {}: {:.1}s", book.name, result.processing_time);
        Ok(result)
    }

    /// Get recommended worker count based on system
    pub fn recommended_workers() -> usize {
        let cpu_count = num_cpus::get();

        // Use 50% of CPU cores for parallel processing
        // (reserves cores for FFmpeg itself which is multi-threaded)
        (cpu_count / 2).clamp(1, 8)
    }
}

impl Default for BatchProcessor {
    fn default() -> Self {
        Self::new(Self::recommended_workers())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_batch_processor_creation() {
        let processor = BatchProcessor::new(4);
        assert_eq!(processor.workers, 4);
        assert_eq!(processor.max_concurrent_encodes, 2);
        assert!(!processor.keep_temp);
        // Encoder is auto-detected, just verify it's one of the valid options
        assert!(matches!(
            processor.encoder,
            AacEncoder::AppleSilicon
                | AacEncoder::LibFdk
                | AacEncoder::MediaFoundation { requested: false }
                | AacEncoder::Native
        ));
    }

    #[test]
    fn test_batch_processor_with_options() {
        let processor = BatchProcessor::with_options(
            8,
            true,
            AacEncoder::AppleSilicon,
            true,
            4,
            8,
            None,
            RetryConfig::new(),
        );
        assert_eq!(processor.workers, 8);
        assert_eq!(processor.max_concurrent_encodes, 4);
        assert_eq!(processor.max_concurrent_files, 8);
        assert!(processor.keep_temp);
        assert_eq!(processor.encoder, AacEncoder::AppleSilicon);
    }

    #[test]
    fn test_worker_clamping() {
        // Test lower bound
        let processor = BatchProcessor::new(0);
        assert_eq!(processor.workers, 1);

        // Test upper bound
        let processor = BatchProcessor::new(100);
        assert_eq!(processor.workers, 16);
    }

    #[test]
    fn test_concurrent_encode_and_worker_clamping() {
        let processor = BatchProcessor::with_options(
            4,
            false,
            AacEncoder::Native,
            true,
            0,
            8,
            None,
            RetryConfig::new(),
        );
        assert_eq!(processor.max_concurrent_encodes, 1);

        let clamped_to_supported_max = BatchProcessor::with_options(
            16,
            false,
            AacEncoder::Native,
            true,
            100,
            8,
            None,
            RetryConfig::new(),
        );
        assert_eq!(clamped_to_supported_max.max_concurrent_encodes, 16);

        let clamped_to_workers = BatchProcessor::with_options(
            4,
            false,
            AacEncoder::Native,
            true,
            100,
            8,
            None,
            RetryConfig::new(),
        );
        assert_eq!(clamped_to_workers.max_concurrent_encodes, 4);
    }

    #[test]
    fn test_worker_count_limits_batch_encodes() {
        let processor = BatchProcessor::with_options(
            1,
            false,
            AacEncoder::Native,
            true,
            8,
            8,
            None,
            RetryConfig::new(),
        );

        assert_eq!(processor.max_concurrent_encodes, 1);
    }

    #[test]
    fn test_recommended_workers() {
        let workers = BatchProcessor::recommended_workers();
        assert!(workers >= 1);
        assert!(workers <= 8);
    }

    #[tokio::test]
    async fn test_empty_batch() {
        let processor = BatchProcessor::new(4);
        let results = processor
            .process_batch(Vec::new(), Path::new("/tmp"), "auto")
            .await;
        assert_eq!(results.len(), 0);
    }
}
