//! A failed build or merge must not touch what is already in the output folder.

use audiobook_forge::audio::AacEncoder;
use audiobook_forge::core::{Analyzer, M4bMerger, Processor};
use audiobook_forge::models::BookFolder;
use std::path::{Path, PathBuf};

fn make_audio(path: &Path) {
    let status = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
        .arg(path)
        .status()
        .expect("ffmpeg must be installed to run this test");
    assert!(status.success());
}

/// A book whose tagging step always fails: its cover does not exist (and on CI
/// AtomicParsley itself is missing). By then all the audio has been written.
fn failing_book(dir: &Path) -> BookFolder {
    let mut book = BookFolder::new(dir.join("Book"));
    book.cover_file = Some(dir.join("missing.jpg"));
    book
}

/// Create an output folder that already holds a finished version of the book.
fn existing_output(dir: &Path, book: &BookFolder) -> (PathBuf, PathBuf) {
    let out = dir.join("out");
    std::fs::create_dir(&out).unwrap();
    let file = out.join(book.get_output_filename());
    std::fs::write(&file, "previous version").unwrap();
    (out, file)
}

fn assert_untouched(out: &Path, file: &Path) {
    let content = std::fs::read(file).unwrap();
    assert!(content == b"previous version", "existing output replaced");
    assert_eq!(
        std::fs::read_dir(out).unwrap().count(),
        1,
        "leftovers in the output folder"
    );
}

#[tokio::test]
async fn failed_build_keeps_the_existing_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = failing_book(dir.path());
    for name in ["1.mp3", "2.mp3"] {
        let track = dir.path().join(name);
        make_audio(&track);
        book.mp3_files.push(track);
    }
    book.classify();
    Analyzer::with_workers(2)
        .unwrap()
        .analyze_book_folder(&mut book)
        .await
        .unwrap();
    let (out, file) = existing_output(dir.path(), &book);

    let error = Processor::with_options(false, AacEncoder::Native, true, 2, None)
        .unwrap()
        .process_book(&book, &out, "files")
        .await
        .unwrap_err();

    assert_eq!(error.to_string(), "Failed to inject metadata", "{error:?}");
    assert_untouched(&out, &file);
}

#[tokio::test]
async fn failed_merge_keeps_the_existing_output() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = failing_book(dir.path());
    for name in ["Part 1.m4b", "Part 2.m4b"] {
        let part = dir.path().join(name);
        make_audio(&part);
        book.m4b_files.push(part);
    }
    let (out, file) = existing_output(dir.path(), &book);

    let error = M4bMerger::new()
        .unwrap()
        .merge_m4b_files(&book, &out)
        .await
        .unwrap_err();

    assert_eq!(error.to_string(), "Failed to inject metadata", "{error:?}");
    assert_untouched(&out, &file);
}
