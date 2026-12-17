use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use core::fmt::Debug;

use super::Track;
use crate::TrackType;

pub const SECTOR_SIZE: usize = 0x930;

pub struct Disc {
    pub sectors: Box<[u8]>,
    pub tracks: Box<[Track]>,
}

impl Debug for Disc {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        fn lba_to_msf(lba: usize) -> String {
            let frames = lba % 75;
            let seconds = (lba / 75) % 60;
            let minutes = lba / 75 / 60;
            format!("{minutes:02}:{seconds:02}:{frames:02}")
        }

        fn track_start(track: &Track) -> usize {
            track
                .indexes
                .iter()
                .find(|idx| idx.id == 1)
                .or_else(|| track.indexes.first())
                .map_or(0, |idx| idx.lba)
        }

        let total_sectors = self.sectors.len() / SECTOR_SIZE;

        writeln!(f, "{:<9} {:<12} {:<10} Length", "#", "Mode", "Start")?;
        writeln!(f, "{}", "-".repeat(45))?;

        for (i, track) in self.tracks.iter().enumerate() {
            let mode = match track.track_type {
                TrackType::Audio => "Audio",
                TrackType::Mode2_2352 => "Mode2/2352",
            };

            let start_lba = track_start(track) / SECTOR_SIZE;
            let end_lba = self
                .tracks
                .get(i + 1)
                .map_or(total_sectors, |t| track_start(t) / SECTOR_SIZE);

            writeln!(
                f,
                "{:<9} {:<12} {:<10} {}",
                format!("Track {}", track.id),
                mode,
                lba_to_msf(start_lba),
                lba_to_msf(end_lba.saturating_sub(start_lba)),
            )?;
        }

        Ok(())
    }
}
