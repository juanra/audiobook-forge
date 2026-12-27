//! Integration tests for chapter functionality

use audiobook_forge::audio::{
    merge_chapters, parse_text_chapters, read_m4b_chapters, AacEncoder, Chapter, ChapterComparison,
    ChapterMergeStrategy,
};
use audiobook_forge::core::{Analyzer, Processor};
use audiobook_forge::models::BookFolder;
use std::io::Write;
use tempfile::NamedTempFile;

#[test]
fn test_parse_simple_text_file() {
    let mut temp = NamedTempFile::new().unwrap();
    writeln!(temp, "Prologue").unwrap();
    writeln!(temp, "Chapter 1: The Beginning").unwrap();
    writeln!(temp, "Chapter 2: The Journey").unwrap();
    writeln!(temp).unwrap(); // Empty line should be ignored
    writeln!(temp, "Epilogue").unwrap();
    temp.flush().unwrap();

    let chapters = parse_text_chapters(temp.path()).unwrap();

    assert_eq!(chapters.len(), 4);
    assert_eq!(chapters[0].title, "Prologue");
    assert_eq!(chapters[1].title, "Chapter 1: The Beginning");
    assert_eq!(chapters[2].title, "Chapter 2: The Journey");
    assert_eq!(chapters[3].title, "Epilogue");
}

#[test]
fn test_parse_timestamped_text_file() {
    let mut temp = NamedTempFile::new().unwrap();
    writeln!(temp, "0:00:00 Prologue").unwrap();
    writeln!(temp, "0:05:30 Chapter 1").unwrap();
    writeln!(temp, "0:15:45 Chapter 2").unwrap();
    writeln!(temp, "1:30:00 Epilogue").unwrap();
    temp.flush().unwrap();

    let chapters = parse_text_chapters(temp.path()).unwrap();

    assert_eq!(chapters.len(), 4);
    assert_eq!(chapters[0].start_time_ms, 0);
    assert_eq!(chapters[1].start_time_ms, 330_000); // 5:30
    assert_eq!(chapters[2].start_time_ms, 945_000); // 15:45
    assert_eq!(chapters[3].start_time_ms, 5_400_000); // 1:30:00

    // Check end times are set correctly
    assert_eq!(chapters[0].end_time_ms, 330_000);
    assert_eq!(chapters[1].end_time_ms, 945_000);
    assert_eq!(chapters[2].end_time_ms, 5_400_000);
}

#[test]
fn test_parse_mp4box_format() {
    let mut temp = NamedTempFile::new().unwrap();
    writeln!(temp, "CHAPTER1=00:00:00.000").unwrap();
    writeln!(temp, "CHAPTER1NAME=Prologue").unwrap();
    writeln!(temp, "CHAPTER2=00:05:30.500").unwrap();
    writeln!(temp, "CHAPTER2NAME=Chapter 1: The Beginning").unwrap();
    writeln!(temp, "CHAPTER3=00:15:45.250").unwrap();
    writeln!(temp, "CHAPTER3NAME=Chapter 2: The Journey").unwrap();
    temp.flush().unwrap();

    let chapters = parse_text_chapters(temp.path()).unwrap();

    assert_eq!(chapters.len(), 3);
    assert_eq!(chapters[0].title, "Prologue");
    assert_eq!(chapters[0].start_time_ms, 0);
    assert_eq!(chapters[1].title, "Chapter 1: The Beginning");
    assert_eq!(chapters[1].start_time_ms, 330_500);
    assert_eq!(chapters[2].title, "Chapter 2: The Journey");
    assert_eq!(chapters[2].start_time_ms, 945_250);
}

#[test]
fn test_merge_keep_timestamps_strategy() {
    let existing = vec![
        Chapter::new(1, "Chapter 1".to_string(), 0, 300_000),
        Chapter::new(2, "Chapter 2".to_string(), 300_000, 600_000),
        Chapter::new(3, "Chapter 3".to_string(), 600_000, 900_000),
    ];

    let new = vec![
        Chapter::new(1, "Prologue".to_string(), 0, 0),
        Chapter::new(2, "The Adventure Begins".to_string(), 0, 0),
        Chapter::new(3, "The Journey Continues".to_string(), 0, 0),
    ];

    let merged = merge_chapters(&existing, &new, ChapterMergeStrategy::KeepTimestamps).unwrap();

    assert_eq!(merged.len(), 3);
    // Names updated
    assert_eq!(merged[0].title, "Prologue");
    assert_eq!(merged[1].title, "The Adventure Begins");
    assert_eq!(merged[2].title, "The Journey Continues");
    // Timestamps preserved
    assert_eq!(merged[0].start_time_ms, 0);
    assert_eq!(merged[0].end_time_ms, 300_000);
    assert_eq!(merged[1].start_time_ms, 300_000);
    assert_eq!(merged[1].end_time_ms, 600_000);
    assert_eq!(merged[2].start_time_ms, 600_000);
    assert_eq!(merged[2].end_time_ms, 900_000);
}

#[test]
fn test_merge_replace_all_strategy() {
    let existing = vec![
        Chapter::new(1, "Chapter 1".to_string(), 0, 300_000),
        Chapter::new(2, "Chapter 2".to_string(), 300_000, 600_000),
    ];

    let new = vec![
        Chapter::new(1, "Prologue".to_string(), 0, 200_000),
        Chapter::new(2, "Chapter 1".to_string(), 200_000, 500_000),
        Chapter::new(3, "Chapter 2".to_string(), 500_000, 800_000),
    ];

    let merged = merge_chapters(&existing, &new, ChapterMergeStrategy::ReplaceAll).unwrap();

    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].title, "Prologue");
    assert_eq!(merged[0].start_time_ms, 0);
    assert_eq!(merged[0].end_time_ms, 200_000);
    assert_eq!(merged[2].title, "Chapter 2");
}

#[test]
fn test_merge_skip_on_mismatch_strategy() {
    let existing = vec![
        Chapter::new(1, "Chapter 1".to_string(), 0, 300_000),
        Chapter::new(2, "Chapter 2".to_string(), 300_000, 600_000),
    ];

    let new = vec![Chapter::new(1, "Single Chapter".to_string(), 0, 600_000)];

    let result = merge_chapters(&existing, &new, ChapterMergeStrategy::SkipOnMismatch);

    assert!(result.is_err());
    let err_msg = result.unwrap_err().to_string();
    assert!(err_msg.contains("Chapter count mismatch"));
    assert!(err_msg.contains("existing has 2"));
    assert!(err_msg.contains("new has 1"));
}

#[test]
fn test_merge_with_extra_existing_chapters() {
    let existing = vec![
        Chapter::new(1, "Chapter 1".to_string(), 0, 300_000),
        Chapter::new(2, "Chapter 2".to_string(), 300_000, 600_000),
        Chapter::new(3, "Chapter 3".to_string(), 600_000, 900_000),
        Chapter::new(4, "Chapter 4".to_string(), 900_000, 1_200_000),
    ];

    let new = vec![
        Chapter::new(1, "Prologue".to_string(), 0, 0),
        Chapter::new(2, "Part One".to_string(), 0, 0),
    ];

    let merged = merge_chapters(&existing, &new, ChapterMergeStrategy::KeepTimestamps).unwrap();

    // Should update first 2, keep last 2
    assert_eq!(merged.len(), 4);
    assert_eq!(merged[0].title, "Prologue");
    assert_eq!(merged[1].title, "Part One");
    assert_eq!(merged[2].title, "Chapter 3");
    assert_eq!(merged[3].title, "Chapter 4");
}

#[test]
fn test_chapter_comparison() {
    let chapters_a = vec![
        Chapter::new(1, "Ch1".to_string(), 0, 1000),
        Chapter::new(2, "Ch2".to_string(), 1000, 2000),
    ];

    let chapters_b = vec![
        Chapter::new(1, "Chapter One".to_string(), 0, 1000),
        Chapter::new(2, "Chapter Two".to_string(), 1000, 2000),
    ];

    let chapters_c = vec![Chapter::new(1, "Only One".to_string(), 0, 2000)];

    let comp1 = ChapterComparison::new(&chapters_a, &chapters_b);
    assert!(comp1.matches);
    assert_eq!(comp1.existing_count, 2);
    assert_eq!(comp1.new_count, 2);

    let comp2 = ChapterComparison::new(&chapters_a, &chapters_c);
    assert!(!comp2.matches);
    assert_eq!(comp2.existing_count, 2);
    assert_eq!(comp2.new_count, 1);
}

/// A headerless VBR MP3 only has an estimated duration, so chapter marks must
/// come from the encoded parts that make up the book (issue #40).
#[tokio::test]
async fn test_parallel_build_chapters_follow_encoded_durations() {
    assert_chapters_follow_audio(true).await;
}

/// With parallel encoding off, the estimated durations also used to leave gaps
/// in the audio itself.
#[tokio::test]
async fn test_serial_build_chapters_follow_encoded_durations() {
    assert_chapters_follow_audio(false).await;
}

async fn assert_chapters_follow_audio(parallel_encoding: bool) {
    const TRACKS: usize = 4;
    const TRACK_MS: u64 = 4_000;
    // MP3 and AAC frame padding, per track.
    const TOLERANCE_MS: u64 = 80;

    let dir = tempfile::tempdir().unwrap();
    let mut book = BookFolder::new(dir.path().join("Drift"));
    for i in 1..=TRACKS {
        let mp3 = dir.path().join(format!("track_{i}.mp3"));
        // Silence before noise makes the first frames, which ffprobe
        // extrapolates from, unrepresentative of the whole track.
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i"])
            .arg("anoisesrc=d=4:a=0.3,volume=0:enable='lt(t,1.5)'")
            .args(["-c:a", "libmp3lame", "-q:a", "4", "-write_xing", "0"])
            .arg(&mp3)
            .status()
            .expect("ffmpeg must be installed to run this test");
        assert!(status.success());
        book.mp3_files.push(mp3);
    }
    book.classify();
    Analyzer::with_workers(2)
        .unwrap()
        .analyze_book_folder(&mut book)
        .await
        .unwrap();
    let header_ms = (book.tracks[0].quality.duration * 1000.0) as u64;
    assert!(
        header_ms.abs_diff(TRACK_MS) > 1_000,
        "the fixture needs a misleading header duration, got {header_ms} ms"
    );

    let out = dir.path().join("out");
    let processor =
        Processor::with_options(false, AacEncoder::Native, parallel_encoding, 2, None).unwrap();
    // CI has no AtomicParsley. Tagging runs after the chapters are written, so
    // that one failure does not affect what is checked here.
    if let Err(e) = processor.process_book(&book, &out, "files").await {
        assert_eq!(e.to_string(), "Failed to inject metadata", "{e:?}");
    }

    let chapters = read_m4b_chapters(&out.join(book.get_output_filename()))
        .await
        .unwrap();
    assert_eq!(chapters.len(), TRACKS);
    for (i, chapter) in chapters.iter().enumerate() {
        let expected = i as u64 * TRACK_MS;
        assert!(
            chapter.start_time_ms.abs_diff(expected) <= i as u64 * TOLERANCE_MS,
            "chapter {} starts at {} ms, expected about {} ms",
            i + 1,
            chapter.start_time_ms,
            expected
        );
    }
}
