//! Audio metadata extraction and manipulation

use crate::models::{AudibleMetadata, Track};
use anyhow::{Context, Result};
use id3::TagLike;
use std::path::Path;

/// Replace the NUL separators of a tag value with `/`.
///
/// The id3 crate reads the `/` of an ID3v2.3 text frame as a value separator and
/// joins the values with NUL, which cannot be passed as a process argument
/// (issue #39). Trailing NULs are terminators, not separators, so they are dropped.
fn nul_to_slash(value: &str) -> String {
    value.trim_end_matches('\0').replace('\0', "/")
}

/// Extract metadata from MP3 file using ID3 tags
pub fn extract_mp3_metadata(track: &mut Track) -> Result<()> {
    let tag = id3::Tag::read_from_path(&track.file_path).context("Failed to read ID3 tags")?;

    // Extract basic metadata
    track.title = tag.title().map(nul_to_slash);
    track.artist = tag.artist().map(nul_to_slash);
    track.album = tag.album().map(nul_to_slash);
    track.album_artist = tag.album_artist().map(nul_to_slash);
    track.genre = tag.genre().map(nul_to_slash);
    track.year = tag.year().map(|y| y as u32);
    track.comment = tag.comments().next().map(|c| c.text.clone());
    track.composer = tag
        .get("TCOM")
        .and_then(|frame| frame.content().text())
        .map(nul_to_slash);

    // Extract track number
    track.track_number = tag.track();

    Ok(())
}

/// Extract metadata from M4A/M4B file
pub fn extract_m4a_metadata(track: &mut Track) -> Result<()> {
    let tag =
        mp4ameta::Tag::read_from_path(&track.file_path).context("Failed to read M4A metadata")?;

    // Extract basic metadata
    track.title = tag.title().map(|s| s.to_string());
    track.artist = tag.artist().map(|s| s.to_string());
    track.album = tag.album().map(|s| s.to_string());
    track.album_artist = tag.album_artist().map(|s| s.to_string());
    track.genre = tag.genre().map(|s| s.to_string());
    track.year = tag.year().and_then(|s| s.parse::<u32>().ok());
    track.comment = tag.comment().map(|s| s.to_string());
    track.composer = tag.composer().map(|s| s.to_string());

    // Extract track number
    if let Some(track_num) = tag.track_number() {
        track.track_number = Some(track_num as u32);
    }

    Ok(())
}

/// Extract metadata from a FLAC file via ffprobe (reads Vorbis comments).
///
/// FLAC tags are Vorbis comments, which id3/mp4ameta cannot read. ffprobe is
/// already a runtime dependency and exposes them under `format.tags`, so we reuse
/// it rather than pulling in a new crate. Vorbis comment keys are conventionally
/// uppercase but not case-canonical, so lookups are case-insensitive.
pub async fn extract_flac_metadata(track: &mut Track) -> Result<()> {
    // Use tokio's async Command so this does not block the runtime worker thread
    // when called from the parallel analysis pipeline, matching every other
    // ffprobe/ffmpeg call site in the codebase.
    let output = tokio::process::Command::new("ffprobe")
        .args(["-v", "quiet", "-print_format", "json", "-show_format"])
        .arg(&track.file_path)
        .output()
        .await
        .context("Failed to execute ffprobe for FLAC metadata")?;

    if !output.status.success() {
        anyhow::bail!("ffprobe failed to read FLAC metadata");
    }

    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).context("Failed to parse ffprobe JSON output")?;

    // Vorbis comment keys can be any case; collect them lowercased for lookup.
    let tags: std::collections::HashMap<String, String> = json["format"]["tags"]
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.to_lowercase(), s.to_string())))
                .collect()
        })
        .unwrap_or_default();

    let get = |key: &str| tags.get(key).map(|s| s.to_string());

    track.title = get("title");
    track.artist = get("artist");
    track.album = get("album");
    // Vorbis convention is ALBUMARTIST; ffmpeg also maps to album_artist.
    track.album_artist = get("albumartist").or_else(|| get("album_artist"));
    track.genre = get("genre");
    // Vorbis DATE is often a full date or just a year; take the leading 4 digits.
    track.year = get("date")
        .as_deref()
        .and_then(|s| s.get(..4))
        .and_then(|y| y.parse::<u32>().ok());
    track.comment = get("comment").or_else(|| get("description"));
    track.composer = get("composer");

    // TRACKNUMBER may be "5" or "5/12"; take the part before the slash.
    track.track_number = get("tracknumber").or_else(|| get("track")).and_then(|s| {
        s.split('/')
            .next()
            .and_then(|n| n.trim().parse::<u32>().ok())
    });

    Ok(())
}

/// Extract metadata from any audio file (auto-detect format)
pub async fn extract_metadata(track: &mut Track) -> Result<()> {
    if track.is_mp3() {
        extract_mp3_metadata(track)
    } else if track.is_m4a() {
        extract_m4a_metadata(track)
    } else if track.is_flac() {
        extract_flac_metadata(track).await
    } else {
        // Unknown format - skip metadata extraction
        Ok(())
    }
}

/// Extract embedded cover art from MP3 file (APIC frame)
pub fn extract_mp3_cover_art(file_path: &Path, output_path: &Path) -> Result<bool> {
    let tag = id3::Tag::read_from_path(file_path).context("Failed to read ID3 tag")?;

    // Collect pictures to avoid borrow checker issues
    let pictures: Vec<_> = tag.pictures().collect();

    // Get first picture (APIC frame)
    if let Some(picture) = pictures.first() {
        tracing::debug!(
            "Extracting embedded cover from MP3: {} ({} bytes, type: {:?})",
            file_path.display(),
            picture.data.len(),
            picture.picture_type
        );

        std::fs::write(output_path, &picture.data).context("Failed to write extracted cover")?;

        Ok(true)
    } else {
        tracing::debug!("No embedded cover found in MP3: {}", file_path.display());
        Ok(false)
    }
}

/// Extract embedded cover art from M4A/M4B file
pub fn extract_m4a_cover_art(file_path: &Path, output_path: &Path) -> Result<bool> {
    let tag = mp4ameta::Tag::read_from_path(file_path).context("Failed to read M4A tag")?;

    // Get artwork (first image)
    if let Some(artwork) = tag.artwork() {
        tracing::debug!(
            "Extracting embedded cover from M4A: {} ({} bytes)",
            file_path.display(),
            artwork.data.len()
        );

        std::fs::write(output_path, artwork.data).context("Failed to write extracted cover")?;

        Ok(true)
    } else {
        tracing::debug!("No embedded cover found in M4A: {}", file_path.display());
        Ok(false)
    }
}

/// Extract embedded cover art from any audio file (auto-detect format)
pub fn extract_embedded_cover(file_path: &Path, output_path: &Path) -> Result<bool> {
    let extension = file_path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("");

    match extension.to_lowercase().as_str() {
        "mp3" => extract_mp3_cover_art(file_path, output_path),
        "m4a" | "m4b" => extract_m4a_cover_art(file_path, output_path),
        _ => {
            tracing::debug!("Unsupported format for cover extraction: {}", extension);
            Ok(false)
        }
    }
}

/// Build the AtomicParsley artwork arguments for a cover image.
///
/// Emits `--artwork REMOVE_ALL` before the new artwork so repeated runs replace
/// the cover instead of appending duplicate image streams (issue #11). Returns an
/// empty vec when there is no cover to embed.
fn artwork_args(cover_art: Option<&Path>) -> Vec<String> {
    match cover_art {
        Some(cover) => vec![
            "--artwork".to_string(),
            "REMOVE_ALL".to_string(),
            "--artwork".to_string(),
            cover.display().to_string(),
        ],
        None => Vec::new(),
    }
}

/// Inject metadata into M4B file using AtomicParsley
#[allow(clippy::too_many_arguments)] // one optional value per AtomicParsley tag
pub async fn inject_metadata_atomicparsley(
    file_path: &Path,
    title: Option<&str>,
    artist: Option<&str>,
    album: Option<&str>,
    album_artist: Option<&str>,
    year: Option<u32>,
    genre: Option<&str>,
    composer: Option<&str>,
    comment: Option<&str>,
    cover_art: Option<&Path>,
) -> Result<()> {
    let mut cmd = tokio::process::Command::new("AtomicParsley");
    cmd.arg(file_path);

    if let Some(title) = title {
        cmd.args(["--title", &nul_to_slash(title)]);
    }
    if let Some(artist) = artist {
        cmd.args(["--artist", &nul_to_slash(artist)]);
    }
    if let Some(album) = album {
        cmd.args(["--album", &nul_to_slash(album)]);
    }
    if let Some(album_artist) = album_artist {
        cmd.args(["--albumArtist", &nul_to_slash(album_artist)]);
    }
    if let Some(year) = year {
        cmd.args(["--year", &year.to_string()]);
    }
    if let Some(genre) = genre {
        cmd.args(["--genre", &nul_to_slash(genre)]);
    }
    if let Some(composer) = composer {
        cmd.args(["--composer", &nul_to_slash(composer)]);
    }
    if let Some(comment) = comment {
        // Comments drop NULs rather than turning them into `/` (issue #14).
        let comment = comment.replace('\0', "");
        if !comment.is_empty() {
            cmd.args(["--comment", &comment]);
        }
    }
    cmd.args(artwork_args(cover_art));

    cmd.args(["--overWrite"]);

    // Log command for debugging
    tracing::debug!("AtomicParsley command: {:?}", cmd.as_std());

    let output = cmd
        .output()
        .await
        .context("Failed to execute AtomicParsley")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("AtomicParsley failed: {}", stderr);
    }

    Ok(())
}

/// Limit a description to 4000 bytes to avoid issues with AtomicParsley.
fn truncate_description(desc: &str) -> String {
    if desc.len() <= 4000 {
        return desc.to_string();
    }

    let mut end = 4000;
    while !desc.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &desc[..end])
}

/// Inject Audible metadata into M4B file
pub async fn inject_audible_metadata(
    file_path: &Path,
    audible: &AudibleMetadata,
    cover_art: Option<&Path>,
) -> Result<()> {
    let mut cmd = tokio::process::Command::new("AtomicParsley");
    cmd.arg(file_path);

    // Title (with subtitle if present)
    let full_title = if let Some(subtitle) = &audible.subtitle {
        format!("{}: {}", audible.title, subtitle)
    } else {
        audible.title.clone()
    };
    cmd.args(["--title", &nul_to_slash(&full_title)]);

    // Album (use title for audiobooks)
    cmd.args(["--album", &nul_to_slash(&audible.title)]);

    // Artist (primary author)
    if let Some(author) = audible.primary_author() {
        cmd.args(["--artist", &nul_to_slash(author)]);
        cmd.args(["--albumArtist", &nul_to_slash(author)]);
    }

    // Narrator as composer (audiobook convention)
    if let Some(narrator) = audible.primary_narrator() {
        cmd.args(["--composer", &nul_to_slash(narrator)]);
    }

    // Subtitle (if present and not already in title)
    if let Some(subtitle) = &audible.subtitle {
        cmd.args(["--description", &nul_to_slash(subtitle)]);
    }

    // Description/Summary
    if let Some(desc) = &audible.description {
        let truncated_desc = truncate_description(desc);
        cmd.args(["--longdesc", &nul_to_slash(&truncated_desc)]);
        cmd.args(["--comment", &nul_to_slash(&truncated_desc)]);
    }

    // Publisher
    if let Some(publisher) = &audible.publisher {
        cmd.args([
            "--rDNSatom",
            &nul_to_slash(publisher),
            "name=publisher",
            "domain=com.apple.iTunes",
        ]);
    }

    // Year
    if let Some(year) = audible.published_year {
        cmd.args(["--year", &year.to_string()]);
    }

    // Genre (first genre)
    if let Some(genre) = audible.genres.first() {
        cmd.args(["--genre", &nul_to_slash(genre)]);
    }

    // ASIN as custom atom (for Audiobookshelf)
    cmd.args([
        "--rDNSatom",
        &nul_to_slash(&audible.asin),
        "name=asin",
        "domain=com.audible",
    ]);

    // Cover art (strips existing artwork first — issue #11)
    cmd.args(artwork_args(cover_art));

    // Overwrite
    cmd.args(["--overWrite"]);

    let output = cmd
        .output()
        .await
        .context("Failed to execute AtomicParsley")?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("AtomicParsley failed: {}", stderr);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::QualityProfile;
    use std::path::PathBuf;

    #[test]
    fn test_extract_metadata_mp3() {
        // This test requires an actual MP3 file with metadata
        // For now, just test that the function signature is correct
        let quality = QualityProfile::new(128, 44100, 2, "mp3".to_string(), 3600.0).unwrap();
        let mut track = Track::new(PathBuf::from("test.mp3"), quality);

        // If file doesn't exist, this will fail - that's OK for now
        let _ = extract_mp3_metadata(&mut track);
    }

    #[test]
    fn test_extract_metadata_m4a() {
        let quality = QualityProfile::new(128, 44100, 2, "aac".to_string(), 3600.0).unwrap();
        let mut track = Track::new(PathBuf::from("test.m4a"), quality);

        // If file doesn't exist, this will fail - that's OK for now
        let _ = extract_m4a_metadata(&mut track);
    }

    // Regression test for issue #11: cover embedding must strip existing artwork
    // before adding the new image, otherwise every run appends a duplicate cover.
    #[test]
    fn artwork_args_strips_existing_before_adding() {
        let cover = PathBuf::from("/tmp/cover.jpg");
        let args = artwork_args(Some(&cover));
        assert_eq!(
            args,
            vec![
                "--artwork".to_string(),
                "REMOVE_ALL".to_string(),
                "--artwork".to_string(),
                "/tmp/cover.jpg".to_string(),
            ]
        );
        // REMOVE_ALL must come before the new artwork path.
        let remove_pos = args.iter().position(|a| a == "REMOVE_ALL").unwrap();
        let path_pos = args.iter().position(|a| a == "/tmp/cover.jpg").unwrap();
        assert!(remove_pos < path_pos);
    }

    #[test]
    fn artwork_args_empty_without_cover() {
        assert!(artwork_args(None).is_empty());
    }

    /// Write every text frame with an ID3v2.3 tag and read them back.
    fn read_v23_track(value: &str) -> Track {
        let file = tempfile::NamedTempFile::with_suffix(".mp3").unwrap();
        let mut tag = id3::Tag::new();
        tag.set_title(value);
        tag.set_artist(value);
        tag.set_album(value);
        tag.set_album_artist(value);
        tag.set_genre(value);
        tag.set_text("TCOM", value);
        tag.write_to_path(file.path(), id3::Version::Id3v23)
            .unwrap();

        let quality = QualityProfile::new(128, 44100, 2, "mp3".to_string(), 10.0).unwrap();
        let mut track = Track::new(file.path().to_path_buf(), quality);
        extract_mp3_metadata(&mut track).unwrap();
        track
    }

    // Regression test for issue #39: the id3 crate turns the `/` of an ID3v2.3
    // text frame into a NUL, which no process argument can carry.
    #[test]
    fn id3v23_slashes_survive_extraction() {
        for value in ["Alice / Bob", "AC/DC"] {
            let track = read_v23_track(value);
            for field in [
                &track.title,
                &track.artist,
                &track.album,
                &track.album_artist,
                &track.genre,
                &track.composer,
            ] {
                assert_eq!(field.as_deref(), Some(value));
            }
        }
    }

    /// Create a short M4B, or `None` when the external tools are missing.
    fn sample_m4b(dir: &Path) -> Option<PathBuf> {
        if which::which("ffmpeg").is_err() || which::which("AtomicParsley").is_err() {
            eprintln!("skipping: ffmpeg or AtomicParsley not installed");
            return None;
        }
        let path = dir.join("book.m4b");
        let status = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=duration=1"])
            .args(["-c:a", "aac"])
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        Some(path)
    }

    #[tokio::test]
    async fn injection_accepts_nul_in_any_tag() {
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = sample_m4b(dir.path()) else {
            return;
        };
        let value = Some("Alice \0 Bob\0");

        inject_metadata_atomicparsley(
            &path, value, value, value, value, None, value, value, value, None,
        )
        .await
        .unwrap();

        let tag = mp4ameta::Tag::read_from_path(&path).unwrap();
        for field in [
            tag.title(),
            tag.artist(),
            tag.album(),
            tag.album_artist(),
            tag.genre(),
            tag.composer(),
        ] {
            assert_eq!(field, Some("Alice / Bob"));
        }
        // Comments keep dropping NULs instead (issue #14).
        assert_eq!(tag.comment(), Some("Alice  Bob"));
    }

    #[tokio::test]
    async fn audible_injection_accepts_nul_in_any_tag() {
        let dir = tempfile::tempdir().unwrap();
        let Some(path) = sample_m4b(dir.path()) else {
            return;
        };
        let audible: AudibleMetadata = serde_json::from_value(serde_json::json!({
            "asin": "B000\0",
            "title": "Slash\0Title",
            "subtitle": "Sub\0title",
            "authors": [{ "asin": null, "name": "Alice\0Bob" }],
            "narrators": ["Carol\0Dave"],
            "publisher": "Pub\0lisher",
            "published_year": 2020,
            "description": "Some\0text",
            "genres": ["Fiction\0Drama"],
            "series": [],
            "is_abridged": null,
        }))
        .unwrap();

        inject_audible_metadata(&path, &audible, None)
            .await
            .unwrap();

        let tag = mp4ameta::Tag::read_from_path(&path).unwrap();
        assert_eq!(tag.title(), Some("Slash/Title: Sub/title"));
        assert_eq!(tag.artist(), Some("Alice/Bob"));
        assert_eq!(tag.composer(), Some("Carol/Dave"));
    }

    // Byte 4000 can fall inside a multi-byte character, where slicing panics.
    #[test]
    fn long_description_is_cut_on_a_char_boundary() {
        let desc = format!("a{}", "é".repeat(2500));
        assert_eq!(
            truncate_description(&desc),
            format!("a{}...", "é".repeat(1999))
        );
        assert_eq!(truncate_description("Años"), "Años");
        let ascii = "a".repeat(4001);
        assert_eq!(truncate_description(&ascii).len(), 4003);
    }
}
