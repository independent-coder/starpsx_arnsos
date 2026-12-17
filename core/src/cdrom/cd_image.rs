use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use tracing::debug;

use crate::consts::SECTOR_SIZE;

/// Streaming CD-ROM byte source (includes the 2-second pregap in virtual byte offsets).
pub trait SectorSource: Send {
    fn total_bytes(&self) -> usize;
    fn read_bytes(&self, offset: usize, out: &mut [u8]);
}

struct MemorySource(Box<[u8]>);

impl SectorSource for MemorySource {
    fn total_bytes(&self) -> usize {
        self.0.len()
    }

    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        out.fill(0);
        if offset < self.0.len() {
            let avail = (self.0.len() - offset).min(out.len());
            out[..avail].copy_from_slice(&self.0[offset..offset + avail]);
        }
    }
}

pub struct Image {
    read_head: usize,
    source: Box<dyn SectorSource>,
    tracks: Box<[cue::Track]>,
}

impl Image {
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        // Add 2 seconds of zero padding to disk image (missing in rips)
        let mut data = vec![0u8; 2 * 75 * SECTOR_SIZE];
        data.extend(bytes);

        Self {
            read_head: SECTOR_SIZE * 75 * 2, // 2 seconds,
            source: Box::new(MemorySource(data.into_boxed_slice())),
            tracks: Box::new([cue::Track::single()]),
        }
    }

    pub fn from_disc(disc: cue::Disc) -> Self {
        Self {
            read_head: SECTOR_SIZE * 75 * 2, // 2 seconds,
            source: Box::new(MemorySource(disc.sectors)),
            tracks: disc.tracks,
        }
    }

    pub fn from_source(source: Box<dyn SectorSource>, tracks: Box<[cue::Track]>) -> Self {
        Self {
            read_head: SECTOR_SIZE * 75 * 2, // 2 seconds
            source,
            tracks,
        }
    }

    pub fn first_track_id(&self) -> u8 {
        self.tracks.first().expect("first track id").id
    }

    pub fn last_track_id(&self) -> u8 {
        self.tracks.last().expect("last track id").id
    }

    pub fn track_mm_ss_ff(&self, track_id: u8) -> (u8, u8, u8) {
        let track = &self.tracks[track_id as usize - 1];

        let start = if track.indexes[0].id == 1 {
            track.indexes[0].lba
        } else {
            track.indexes[1].lba
        };

        mm_ss_ff(start)
    }

    pub fn last_track_end(&self) -> (u8, u8, u8) {
        mm_ss_ff(self.source.total_bytes()) // total length of the disk
    }

    pub const fn reset_read_head(&mut self) {
        self.read_head = SECTOR_SIZE * 75 * 2; // 2 seconds
    }

    pub fn current_position_info(&self) -> [u8; 8] {
        let current_track = self
            .tracks
            .partition_point(|t| t.indexes[0].lba <= self.read_head)
            .saturating_sub(1);

        let current_track = &self.tracks[current_track];

        let current_index = current_track
            .indexes
            .partition_point(|i| i.lba <= self.read_head)
            .saturating_sub(1);

        let current_index = &current_track.indexes[current_index];

        let track_pos = mm_ss_ff(self.read_head.saturating_sub(current_index.lba));
        let disk_pos = mm_ss_ff(self.read_head);

        [
            current_track.id,
            current_index.id,
            track_pos.0,
            track_pos.1,
            track_pos.2,
            disk_pos.0,
            disk_pos.1,
            disk_pos.2,
        ]
    }

    pub fn current_header_info(&self) -> [u8; 8] {
        let mut hdr = [0u8; 8];
        self.source.read_bytes(self.read_head + 0xC, &mut hdr);
        hdr
    }

    pub const fn seek_location(&mut self, mins: u8, secs: u8, sect: u8) {
        let total_sectors = ((mins as usize) * 60 * 75) + ((secs as usize) * 75) + (sect as usize);
        self.read_head = total_sectors * SECTOR_SIZE;
    }

    pub fn advance_sector(&mut self) -> Vec<u8> {
        debug!(
            target: "cdrom",
            LBA = self.read_head / SECTOR_SIZE,
            read_head = %mm_ss_ff_str(self.read_head),
            "reading sector"
        );

        let start = self.read_head;
        self.read_head += SECTOR_SIZE;
        let mut buf = vec![0u8; SECTOR_SIZE];
        self.source.read_bytes(start, &mut buf);
        buf
    }
}

const fn mm_ss_ff(read_head: usize) -> (u8, u8, u8) {
    let sectors = read_head / SECTOR_SIZE;
    let secs = sectors / 75;
    let sect = sectors % 75;
    let mins = secs / 60;
    let secs = secs % 60;

    (mins as u8, secs as u8, sect as u8)
}

fn mm_ss_ff_str(read_head: usize) -> String {
    let i = mm_ss_ff(read_head);
    format!("{:02}:{:02}:{:02}", i.0, i.1, i.2)
}
