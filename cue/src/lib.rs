#![no_std]

extern crate alloc;

mod builder;
mod parser;
mod scanner;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use builder::Disc;
pub use builder::SECTOR_SIZE;
use parser::CueParser;
use scanner::Scanner;

/// Parsed CUE file entry (filename + tracks) for streaming or in-memory disc loading.
#[derive(Debug)]
pub struct CueFileEntry {
    pub filename: String,
    pub tracks: Vec<Track>,
}

/// Parse a `.cue` sheet from raw UTF-8 bytes without touching `std::fs`.
///
/// # Errors
/// Returns an error if the CUE sheet contains invalid tokens or malformed syntax.
pub fn parse_cue_bytes(cue_bytes: Vec<u8>) -> anyhow::Result<Vec<CueFileEntry>> {
    let tokens = Scanner::with_source(cue_bytes).tokenize()?;
    let cue_sheet = CueParser::new(tokens).parse_cuesheet()?;
    Ok(cue_sheet
        .files
        .into_iter()
        .map(|f| CueFileEntry {
            filename: f.path,
            tracks: f.tracks,
        })
        .collect())
}

#[derive(Debug)]
struct CueSheet {
    files: Vec<File>,
}

#[derive(Debug)]
struct File {
    #[expect(unused)]
    format: FileType,
    path: String,
    tracks: Vec<Track>,
}

#[derive(Debug)]
enum FileType {
    Binary,
}

#[derive(Debug)]
pub struct Track {
    pub id: u8,
    pub indexes: Vec<TrackIndex>,
    pub track_type: TrackType,
}

impl Track {
    #[must_use]
    pub fn single() -> Self {
        Self {
            track_type: TrackType::Mode2_2352,
            id: 1,
            indexes: vec![TrackIndex { id: 1, lba: 0 }],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackType {
    Audio,
    Mode2_2352,
}

#[derive(Debug)]
pub struct TrackIndex {
    pub id: u8,
    pub lba: usize,
}
