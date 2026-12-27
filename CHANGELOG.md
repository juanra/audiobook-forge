# Changelog

All notable changes to audiobook-forge will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- **Windows builds use the Media Foundation encoder automatically** (#36): `auto`
  now prefers `aac_mf` over FFmpeg's native `aac` when a short test encode works.
  Because `aac_mf` silently lowers the bitrate below 44.1 kHz and caps mono at
  192 kbps, books with such a target (including every `--quality low` build) use
  `aac` instead, with a warning when `aac_mf` was requested explicitly.

### Reported by
- [@christopherpross](https://github.com/christopherpross): the Media Foundation
  request and its Windows measurements (#36)

## [2.13.1] - 2026-12-27

### Changed
- **Rust 1.88 or later is required** and is now declared in `Cargo.toml`
  (`rust-version`). The locked dependencies already needed it; the docs said 1.85.
  `cargo install --locked audiobook-forge` is the recommended install.
- **The wiki lives in the repository** (`docs/wiki/`) and is published on every push
  to `main`. A new CLI Reference page is generated from the command definitions, and
  tests check that every documented command parses and that the config template
  matches the built-in defaults.

### Fixed
- **Chapter marks drifted away from the audio in books built from MP3 tracks** (#40):
  marks were computed from the durations in the MP3 headers, which can include
  encoder padding or be a mere estimate, so the error grew with every track. They now
  come from the encoded parts that make up the book.
- **Books with a `/` in an ID3v2.3 tag failed without title, artist or cover** (#39):
  an artist such as `Alice / Bob` was read with a NUL character in place of the
  slash, and AtomicParsley could not be started with it. The slash is now kept in
  every text tag, and a NUL in any value written to the M4B no longer fails the
  book.
- **Long Audible descriptions could crash the run**: a description over 4000 bytes
  was cut at a fixed byte, which panicked when that byte fell inside an accented or
  other multi-byte character.
- **A failed or interrupted build could ruin an existing audiobook**: the M4B was
  written straight to its final name, so an error left a file without tags or
  chapters, or replaced a good one. Books, including merged M4B parts, are now
  finished in a hidden folder inside the output folder and moved into place at the
  end. Merging also creates the output folder when it is missing.
- **Builds with `enable_parallel_encoding: false` could contain silent gaps**: the
  sources were joined using their header durations, so a wrong one shifted the audio
  after it. Files are now encoded one at a time and joined afterwards, exactly like
  the parallel path.

### Security
- Upgraded `serde_json` to 1.0.157 and `url` to 2.5.9, clearing RUSTSEC-2026-0592,
  RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659.
- Removed `chrono`, which was unused and is no longer maintained (RUSTSEC-2026-0543).

### Reported by
- [@christopherpross](https://github.com/christopherpross): the drifting chapter
  marks (#40) and the slash in ID3v2.3 tags (#39)

## [2.13.0] - 2026-10-12

### Fixed
- **Books could silently overwrite each other** (#37): a book whose tracks sit in a
  generic subfolder (`Book One/MP3/`) was named after that subfolder, so two such
  books both produced `MP3.m4b` and the second replaced the first while the run
  reported success. Books are now named after their own folder when their only
  audio subfolder is generic (`MP3`, `Audio`, `CD 1`, ...), and any books that
  would still share an output name fail up front with a message naming both
  folders, before anything is written. Same-named books also no longer share a
  temp directory. Disc folders are now folded when they share a prefix
  (`Title - Disc 01`) or are bare numbers (`01`, `02`), as long as they form a
  complete `1..n` set.
- **Books with more than 255 tracks lost most of their chapters** (#35): chapters
  were written with `MP4Box -chap`, whose one-byte count wrapped (300 tracks became
  44 chapters, the last one covering the rest of the book). Chapters are now
  injected with ffmpeg, which writes every chapter, and the count is read back
  from the finished file: a mismatch fails the book instead of reporting success.
  This also makes chapters visible in Apple Books, which ignores the atom MP4Box
  wrote.
- **Merging M4B parts with different formats produced a mistimed file** (#29): the
  merger now checks sample rate, channels and codec across parts before a lossless
  concat and refuses the merge with a clear message on a mismatch. Thanks to
  [@JKamsker](https://github.com/JKamsker) for the fix.
- **Surround sources failed, or would have produced a surround audiobook** (#32):
  multichannel sources are now accepted and downmixed to stereo, and the lossless
  bitrate target follows the channels actually written.

### Removed
- **MP4Box (gpac) is no longer required**: nothing invokes it after the chapter
  change above, so `check` no longer looks for it and `advanced.mp4box_path` is
  dropped from the config (an existing value is ignored).

### Added
- **`--aac-encoder aac_mf`** (#36): the Windows Media Foundation AAC encoder can be
  selected explicitly. It is not auto-detected yet, because Media Foundation
  documents only 44.1/48 kHz and 96-192 kbps.

### Security
- **Upgraded `reqwest` to 0.12** (#34), clearing the `h2` denial-of-service
  advisory (RUSTSEC-2026-0258) and dropping the unmaintained `rustls-pemfile`.

### Internal
- **Clippy warnings now fail CI** (#33), after clearing the backlog.
- **Replaced the deprecated `serde_yaml` with `yaml_serde`**, the fork maintained
  by the YAML organization. This clears RUSTSEC-2024-0449 (unmaintained
  `unsafe-libyaml`) with no change to how config files are read or written.

### Contributors
- [@JKamsker](https://github.com/JKamsker): the M4B stream compatibility check (#29)
- [@AlexIllinois2](https://github.com/AlexIllinois2): the ffmetadata chapter writer
  now used for chapter injection (from #19)

### Reported by
- [@christopherpross](https://github.com/christopherpross): the overwritten books
  (#37), the lost chapters (#35) and the Media Foundation encoder (#36)

## [2.12.0] - 2026-09-08

### Fixed
- **`-j` did not limit how many books were processed at once** (#27): the worker
  count was stored and logged but never reached the semaphore gating book
  processing, which was built from `max_concurrent_encodes` alone. The effective
  limit is now `min(workers, max_concurrent_encodes)`. Thanks to
  [@JKamsker](https://github.com/JKamsker) for the fix.
  **Behaviour change:** with the default config (`parallel_workers: 2`,
  `max_concurrent_encodes: auto`) concurrency drops from one book per CPU core to
  2, which is what `-j` always advertised. Raise `-j` or `parallel_workers` to
  restore the previous level.
- **Chapters in later M4B parts started too early** (#28): the running offset
  advanced by the previous part's last chapter end rather than by the file's
  duration. A chapter marker need not reach the end of the media, and the concat
  demuxer appends whole files, so trailing audio was dropped from the offset and
  the error accumulated across every part. Chapter lists are now paired with the
  duration they came from. Thanks to [@JKamsker](https://github.com/JKamsker) for
  the fix.
- **Multi-disc audiobooks were split into one book per disc** (#26): a folder
  containing `CD1/` and `CD2/` produced two books with disc order lost, because a
  candidate folder was judged only on the files directly inside it. Subfolders are
  now folded into their parent when the parent has no direct audio and every
  subfolder is a numbered part folder forming a complete `1..n` set, which leaves
  ordinary nested `Author/Book` libraries untouched. Thanks to
  [@JKamsker](https://github.com/JKamsker) for the fix.

### Security
- **Updated `time`, `bytes` and `anyhow`** to clear three advisories affecting the
  dependency tree: stack exhaustion parsing RFC 2822 input (RUSTSEC-2026-0009),
  an integer overflow in `BytesMut::reserve` (RUSTSEC-2026-0007), and unsoundness
  in `Error::downcast_mut` (RUSTSEC-2026-0190). Lockfile-only, no API changes.

### Internal
- **CI now runs on every push and pull request**: formatting, clippy and the test
  suite, plus a separate security workflow (CodeQL, and cargo-deny for advisories,
  licences, banned crates and source registries) that also runs weekly.
- **Corrected the documented `-j` range**: the help text said 1-8 while the code
  clamps to 1-16.

### Contributors
- [@JKamsker](https://github.com/JKamsker) — the worker-limit fix (#27), the M4B
  chapter offset fix (#28), and multi-disc directory support (#26)

## [2.11.3] - 2026-09-07

### Fixed
- **M4B files merged in the wrong order** (#31): audiobooks whose track number is
  a filename *prefix* (`001 Author (Year) Title.m4b`) were concatenated in raw
  filesystem order, producing an audiobook that started partway through. The sort
  key was extracted with a suffix-anchored regex that matched nothing on these
  names, so every file collapsed to key `0` and the stable sort silently did
  nothing. M4B files are now ordered with the same natural sort already used for
  MP3 tracks, which handles prefixes, `Part`/`Disc`/`CD` suffixes, and unpadded
  numbers alike. M4B files are also sorted for every book, not only for folders
  matching a merge pattern: `--merge-m4b` can force a merge of any folder, and
  `read_dir` order is never the correct playback order.
- **Merge results missing from the batch summary** (#31): a run consisting only of
  M4B merges reported `Batch complete: 0 successful, 0 failed` even when the merge
  succeeded, because merges were printed but never recorded. Merge outcomes now
  feed the same tally as conversions.
- **Build aborted on a library containing a directory named like an audio file**
  (#30): a subdirectory whose name ends in `.mp3`, `.m4a` or `.m4b` (as produced by
  some usenet downloaders) made the library root look like a single audiobook, and
  the run stopped with the misleading `Current directory does not contain valid
  audiobook files` before any book was processed. The detection helpers counted
  directory entries by extension without checking that they were files, while the
  scanner did check — the two disagreed. Both now share one `is_audio_track_file`
  helper and one extension list, so they cannot drift apart again. This also fixes
  `.flac` folders not being recognised as single audiobooks.
- **FLAC and other lossless sources failing with "No bitrate found"** (#18):
  numeric ffprobe fields are now accepted whether they are reported as JSON strings
  or numbers, and when no bitrate is available at all the error names the missing
  field and suggests a remedy instead of sending users to check their FLAC install.
- **M4B duration probe shared the FLAC bitrate defect** (#18): the duration
  reader parsed `format.duration` as a JSON string only, the same assumption
  that made FLAC sources fail, so a build reporting numeric fields would fail
  when merging. Both readers now accept either shape.
- **Analyzer re-sorted tracks lexicographically** (#25): after analysis, tracks
  were re-sorted with a plain path comparison, which places `track10` before
  `track2` and could silently reorder a book the scanner had already ordered
  correctly. The analyzer probes concurrently with `buffer_unordered`, so this
  sort is what establishes final track order. It now uses the same natural
  ordering as the scanner. Reported and independently fixed by @JKamsker in #25,
  which predates this change.
- **A single unreadable track aborted the whole batch** (#18): one bad file in the
  first book stopped a 60-book run. Unreadable tracks are now skipped with a
  warning; a book is only failed when none of its tracks can be read.

### Changed
- **Lossless sources no longer transcode at the source bitrate**: FLAC, ALAC and
  WAV probe at 900-1000+ kbps, which was passed straight to the AAC encoder,
  producing enormous output files at a bitrate AAC cannot meaningfully use.
  Lossless sources now target 192 kbps AAC (stereo) or 128 kbps (mono) unless an
  explicit `--quality` preset is given. Lossy sources keep their existing bitrate,
  and `--quality source` (which means "auto-detect from the source") clamps too.
- **Skipped tracks are reported in the batch summary**: a book that completed with
  unreadable tracks now says so on its result line, instead of only in the log.

### Internal
- **The codebase is formatted with rustfmt.** This touched most files without
  changing behaviour, so the formatting commit is listed in
  `.git-blame-ignore-revs` and `git blame` skips it.

### Contributors
- [@JKamsker](https://github.com/JKamsker) — diagnosed the analyzer track-ordering
  bug and wrote the same fix in #25, weeks before it was rediscovered and shipped
  here (#25)

### Reported by
- [@virtualistic](https://github.com/virtualistic) — the M4B merge ordering bug (#31)
- [@christopherpross](https://github.com/christopherpross) — the library scan abort,
  with a precise reproduction (#30)
- [@dkuester](https://github.com/dkuester) — the FLAC transcode failure (#18)

## [2.11.2] - 2026-07-09

### Fixed
- **M4B merge failed on sources with embedded cover art** (#17): source M4B files
  that embed cover art as an mjpeg video stream broke the lossless concat step
  (`Could not find tag for codec mjpeg ... Could not write header for output
  file #0`), because the concat command carried all input streams into the
  ipod/M4B muxer in `-c copy` mode. The merge concat now drops video streams
  (`-vn`), matching the existing MP3 concat and single-file conversion paths.
  Cover art is unaffected: it is re-embedded downstream via AtomicParsley from
  the scanner's extracted or standalone cover file.

### Changed
- **Warn when a coverless build has `auto_extract_cover` disabled**: if a book
  has no standalone cover file and `auto_extract_cover` is turned off in config,
  the scanner now logs a warning that the output will have no cover art (the
  embedded source cover is dropped during conversion/merge).

### Reported by
- [@virtualistic](https://github.com/virtualistic) — the M4B merge cover-art regression (#17)

## [2.11.1] - 2026-07-03

### Added
- **FLAC source support** (#13): `.flac` files are now accepted as source tracks
  and transcoded to AAC like MP3/M4A sources, enabling workflows that rip audio
  CDs to FLAC for maximum fidelity. Track metadata (title, artist, album, track
  number, etc.) is read from FLAC Vorbis comments via ffprobe. Thanks to
  @xanium4332 for the initial contribution.

### Fixed
- **AtomicParsley crash on NUL characters in comment tags** (#14): comment
  metadata is now sanitized (embedded NUL characters stripped) before being
  passed to AtomicParsley, which previously failed on such tags. Thanks to
  @Haysdp for the fix.
- **Concat copy-mode codec check now uses an allowlist**: stream copy into the
  M4B container is only attempted for codecs that live natively in MP4 (AAC,
  ALAC). Previously only MP3 was blocklisted, so other non-MP4 codecs (e.g. FLAC)
  would fall through to a failing `-c copy`.
- **`normalize_string` left trailing whitespace after stripping symbols**: titles
  like `"Title! @ # $"` normalized to `"title   "` instead of `"title"`, which
  degraded metadata match scoring. Whitespace runs are now collapsed.

### Contributors
Thanks to the contributors whose work shipped in this release:
- [@xanium4332](https://github.com/xanium4332) — FLAC source support (#13)
- [@Haysdp](https://github.com/Haysdp) — AtomicParsley NUL comment crash fix (#14)

## [2.11.0] - 2026-07-03

### Fixed
- **Interactive `match` selection applied the wrong candidate** (#12): the selected
  option was recovered by scanning the color-escaped menu label for its first
  digit, which misread ANSI color codes (e.g. `\x1b[32m`) as the option number.
  Selection is now dispatched by the chosen list position via `inquire`'s
  `raw_prompt()`.
- **`metadata enrich` accumulated duplicate cover images** (#11): every run
  appended another artwork stream because AtomicParsley's `--artwork` appends.
  Existing artwork is now stripped with `--artwork REMOVE_ALL` before embedding
  the new cover.
- **`build --fetch-audible` did not embed cover art** (#10): the fetched Audible
  cover URL was discarded. The cover is now downloaded and embedded during the
  build, without requiring a separate `enrich` run. Respects an existing local
  cover and the `metadata.audible.download_covers` config.
- **M4B merge of chapterless files failed with 0 chapters** (#15): merging
  incremental audiobooks (one file per chapter, no internal chapters) now
  synthesizes a single chapter per source file from its duration and title. The
  underlying ffmpeg error is also surfaced in full instead of being hidden behind
  a generic "Failed to concatenate M4B files" message.

## [2.9.0] - 2025-12-29

### Added
- **Chapter Update System**: Comprehensive system for updating M4B chapter names from multiple sources
  - Fetch chapters from Audnex API by ASIN
  - Parse chapters from text files (simple, timestamped, MP4Box formats)
  - Extract chapters from EPUB table of contents
  - Read existing chapters from M4B files using ffprobe
- **Chapter Merge Strategies**: Flexible strategies for merging new chapters with existing ones
  - `keep-timestamps`: Update names while preserving existing timestamps
  - `replace-all`: Replace entire chapter list
  - `skip-on-mismatch`: Error if chapter counts don't match
  - `interactive`: Prompt for each file (default)
- **CLI Enhancements**: Extended `metadata enrich` command with chapter update options
  - `--chapters <FILE>`: Import from text/EPUB file
  - `--chapters-asin <ASIN>`: Fetch from Audnex API
  - `--update-chapters-only`: Skip metadata, only update chapters
  - `--merge-strategy <STRATEGY>`: Choose merge approach
- **Build Integration**: Automatic chapter fetching during build process
  - New config option: `metadata.audible.fetch_chapters` (default: false)
  - Fetches chapters from Audnex API after successful metadata fetch
- **New Dependencies**: Added `epub = "2.0"` for EPUB parsing support

### Changed
- Enhanced `AudibleClient` with `fetch_chapters()` method for Audnex API integration
- Updated documentation with comprehensive chapter update examples and usage

### Technical Details
- **New Models**: `AudibleChapter`, `AudnexChaptersResponse`, `ChapterSource`, `ChapterMergeStrategy`, `ChapterComparison`
- **New Functions**: `parse_text_chapters()`, `parse_epub_chapters()`, `merge_chapters()`, `read_m4b_chapters()`
- **Integration Tests**: Added 8 comprehensive integration tests for chapter functionality
- **Files Modified**: 11 files, +1200 lines added across models, audio processing, CLI, and tests

### Reddit Community Request
This feature was implemented based on community feedback addressing the common issue of M4B files with generic chapter names ("Chapter 1", "Chapter 2"). Users can now easily replace these with meaningful titles from Audible chapter data, text files, or EPUB table of contents.

## [2.8.2] - Previous Release

See git history for details on earlier versions.
