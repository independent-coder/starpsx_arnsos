//! **StarPSX for ArnsOS** — Ring 3 x86_64 ELF64 PlayStation 1 Emulator.
//!
//! Powered by `starpsx-core` + `starpsx-renderer` (GPL-3.0) running in Ring 3
//! over `arns_sdk` (ABI v2: dynamic mmap heap, streaming FAT32/NTFS CD-ROM I/O,
//! direct RGB32 framebuffer blit, and 48 kHz AC'97 stereo audio).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use arns_sdk::File;
use starpsx_core::gamepad::Button;
use starpsx_core::{Media, PSXBuilder, SectorSource};

arns_sdk::entry!(main);

const PREGAP_BYTES: usize = cue::SECTOR_SIZE * 75 * 2; // 2-second pregap

/// Streaming single-BIN or multi-BIN CD-ROM source backed directly by `arns_sdk::File::read_at`.
struct StreamingDisc {
    /// Each slice is `(virtual_start_byte, file_byte_offset, byte_len, File)`.
    segments: Vec<(usize, usize, usize, File)>,
    total_bytes: usize,
}

impl StreamingDisc {
    fn from_single_bin(file: File) -> (Self, Box<[cue::Track]>) {
        let len = file.size() as usize;
        let segs = vec![(PREGAP_BYTES, 0, len, file)];
        let disc = Self {
            segments: segs,
            total_bytes: PREGAP_BYTES + len,
        };
        (disc, Box::new([cue::Track::single()]))
    }

    fn from_cue(cue_path: &str) -> Result<(Self, Box<[cue::Track]>), String> {
        let cue_file = File::open(cue_path).map_err(|e| format!("Failed to open CUE '{cue_path}' (err {e})"))?;
        let cue_bytes = cue_file
            .read_all()
            .map_err(|e| format!("Failed to read CUE '{cue_path}' (err {e})"))?;
        let entries = cue::parse_cue_bytes(cue_bytes).map_err(|e| format!("CUE parse error: {e}"))?;

        let parent = match cue_path.rfind('/') {
            Some(pos) => &cue_path[..=pos],
            None => "",
        };

        let mut cur = PREGAP_BYTES;
        let mut segments = Vec::new();
        let mut tracks = Vec::new();

        for mut entry in entries {
            let bin_path = format!("{parent}{}", entry.filename);
            let bin_file = File::open(&bin_path)
                .map_err(|e| format!("Failed to open track BIN '{bin_path}' (err {e})"))?;
            let mut file_len = bin_file.size() as usize;
            let mut file_off = 0usize;

            if let Some(t0) = entry.tracks.first_mut() {
                if let Some(i0) = t0.indexes.first_mut() {
                    if i0.id == 1 && i0.lba == PREGAP_BYTES && file_len >= PREGAP_BYTES {
                        file_off = PREGAP_BYTES;
                        file_len -= PREGAP_BYTES;
                        i0.lba = 0;
                    }
                }
            }

            for mut track in entry.tracks {
                for idx in &mut track.indexes {
                    idx.lba += cur;
                }
                tracks.push(track);
            }

            segments.push((cur, file_off, file_len, bin_file));
            cur += file_len;
        }

        Ok((
            Self {
                segments,
                total_bytes: cur,
            },
            tracks.into_boxed_slice(),
        ))
    }
}

impl SectorSource for StreamingDisc {
    fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    fn read_bytes(&self, offset: usize, out: &mut [u8]) {
        out.fill(0);
        if offset < PREGAP_BYTES || offset >= self.total_bytes {
            return;
        }
        for (vstart, foff, flen, file) in &self.segments {
            let vend = vstart + flen;
            if offset >= *vstart && offset < vend {
                let rel = offset - vstart;
                let take = (vend - offset).min(out.len());
                let _ = file.read_at((foff + rel) as u64, &mut out[..take]);
                return;
            }
        }
    }
}

fn load_bios(custom: Option<&str>) -> Result<Box<[u8; 0x80000]>, String> {
    let candidates: [&str; 6] = [
        custom.unwrap_or(""),
        "/fat/SCPH1001.BIN",
        "/fat/scph1001.bin",
        "/ntfs/SCPH1001.BIN",
        "/ntfs/scph1001.bin",
        "SCPH1001.BIN",
    ];
    for path in candidates {
        if path.is_empty() {
            continue;
        }
        if let Ok(f) = File::open(path) {
            if let Ok(bytes) = f.read_all() {
                if bytes.len() == 0x80000 {
                    arns_sdk::println!("[StarPSX] Loaded BIOS: {} (512 KiB)", path);
                    let boxed: Box<[u8; 0x80000]> = bytes
                        .into_boxed_slice()
                        .try_into()
                        .map_err(|_| String::from("BIOS size mismatch"))?;
                    return Ok(boxed);
                }
            }
        }
    }
    Err(String::from(
        "PS1 BIOS (512 KiB SCPH1001.BIN) not found! Place it at /fat/SCPH1001.BIN",
    ))
}

/// Continuous-phase linear resampler: SPU 44.1 kHz stereo -> AC'97 48 kHz interleaved stereo.
struct AudioResampler {
    /// Fixed-point input position (16.16) relative to the current chunk.
    frac_pos: u64,
    prev: [i16; 2],
}

impl AudioResampler {
    const STEP_FP: u64 = (44_100u64 << 16) / 48_000;

    const fn new() -> Self {
        Self {
            frac_pos: 0,
            prev: [0, 0],
        }
    }

    fn process(&mut self, src: &[[i16; 2]], dst: &mut Vec<i16>) {
        dst.clear();
        if src.is_empty() {
            return;
        }
        let end_fp = (src.len() as u64) << 16;
        let mut pos = self.frac_pos;
        while pos < end_fp {
            let idx = (pos >> 16) as usize;
            let frac = (pos & 0xFFFF) as i32;
            let s0 = if idx == 0 { self.prev } else { src[idx - 1] };
            let s1 = src[idx];
            let l = s0[0] as i32 + (((s1[0] as i32 - s0[0] as i32) * frac) >> 16);
            let r = s0[1] as i32 + (((s1[1] as i32 - s0[1] as i32) * frac) >> 16);
            dst.push(l.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
            dst.push(r.clamp(i16::MIN as i32, i16::MAX as i32) as i16);
            pos += Self::STEP_FP;
        }
        self.frac_pos = pos - end_fp;
        self.prev = src[src.len() - 1];
    }
}

/// Map PS/2 Set 1 scancodes to PS1 Digital Gamepad bitmask (active-low: 0 = pressed, 1 = released).
/// Returns `true` if quit (Esc) was pressed.
fn apply_scancode(buttons: &mut u16, extended: &mut bool, turbo: &mut bool, sc: u8) -> bool {
    if sc == 0xE0 {
        *extended = true;
        return false;
    }
    let is_ext = *extended;
    *extended = false;
    let released = (sc & 0x80) != 0;
    let code = sc & 0x7F;

    if !is_ext && code == 0x01 && !released {
        return true; // Esc -> quit
    }
    if !is_ext && code == 0x0F {
        *turbo = !released; // Hold Tab for uncapped turbo
        return false;
    }

    let btn_opt: Option<Button> = if is_ext {
        match code {
            0x48 => Some(Button::Up),
            0x50 => Some(Button::Down),
            0x4B => Some(Button::Left),
            0x4D => Some(Button::Right),
            _ => None,
        }
    } else {
        match code {
            0x1C => Some(Button::Start),    // Enter
            0x36 | 0x0E => Some(Button::Select), // RShift / Backspace
            0x2C => Some(Button::Cross),    // Z
            0x2D => Some(Button::Circle),   // X
            0x1E => Some(Button::Square),   // A
            0x1F => Some(Button::Triangle), // S
            0x10 => Some(Button::L1),       // Q
            0x11 => Some(Button::R1),       // W
            0x02 => Some(Button::L2),       // 1
            0x03 => Some(Button::R2),       // 2
            _ => None,
        }
    };

    if let Some(btn) = btn_opt {
        let bit = 1u16 << (btn as u16);
        if released {
            *buttons |= bit;
        } else {
            *buttons &= !bit;
        }
    }
    false
}

fn main() -> i32 {
    let raw_args = arns_sdk::args();
    let media_path = raw_args.trim();

    arns_sdk::println!("=== StarPSX (ArnsOS Ring 3 PlayStation 1 Emulator) ===");
    arns_sdk::println!("Controls: Arrows=D-Pad | Z=Cross X=Circle A=Square S=Triangle");
    arns_sdk::println!("          Q/W=L1/R1 | 1/2=L2/R2 | Enter=Start | RShift=Select | Esc=Quit");

    let bios = match load_bios(None) {
        Ok(b) => b,
        Err(e) => {
            arns_sdk::println!("[StarPSX] ERROR: {}", e);
            return 1;
        }
    };

    let mut builder = PSXBuilder::new(bios);

    if !media_path.is_empty() {
        let lower = media_path.to_ascii_lowercase();
        if lower.ends_with(".cue") {
            arns_sdk::println!("[StarPSX] Streaming CUE: {}", media_path);
            match StreamingDisc::from_cue(media_path) {
                Ok((disc, tracks)) => {
                    builder = builder.with_media(Media::Streaming(Box::new(disc), tracks));
                }
                Err(e) => {
                    arns_sdk::println!("[StarPSX] ERROR: {}", e);
                    return 1;
                }
            }
        } else if lower.ends_with(".bin") || lower.ends_with(".img") {
            arns_sdk::println!("[StarPSX] Streaming BIN: {}", media_path);
            match File::open(media_path) {
                Ok(f) => {
                    let (disc, tracks) = StreamingDisc::from_single_bin(f);
                    builder = builder.with_media(Media::Streaming(Box::new(disc), tracks));
                }
                Err(e) => {
                    arns_sdk::println!("[StarPSX] ERROR opening '{}': {}", media_path, e);
                    return 1;
                }
            }
        } else if lower.ends_with(".exe") || lower.ends_with(".ps-exe") {
            arns_sdk::println!("[StarPSX] Loading PS-EXE: {}", media_path);
            match File::open(media_path).and_then(|f| f.read_all()) {
                Ok(bytes) => {
                    builder = builder.with_media(Media::Executable(bytes));
                }
                Err(e) => {
                    arns_sdk::println!("[StarPSX] ERROR reading '{}': {}", media_path, e);
                    return 1;
                }
            }
        } else {
            arns_sdk::println!("[StarPSX] Unsupported media format: {}", media_path);
            return 1;
        }
    } else {
        arns_sdk::println!("[StarPSX] No game argument -> booting PlayStation BIOS shell...");
    }

    let mut psx = match builder.build() {
        Ok(s) => s,
        Err(e) => {
            arns_sdk::println!("[StarPSX] System init failed: {}", e);
            return 1;
        }
    };

    arns_sdk::audio_start("StarPSX PS1");

    // Clear screen to black before blitting frames
    let (fb_w, fb_h) = arns_sdk::fb_info();
    arns_sdk::fb_rect(0, 0, fb_w, fb_h, 0x000000);

    let mut buttons: u16 = 0xFFFF;
    let mut extended = false;
    let mut turbo = false;
    let mut rgb_buf: Vec<u32> = Vec::new();
    let mut pcm_48k: Vec<i16> = Vec::with_capacity(1600 * 2);
    let mut resampler = AudioResampler::new();
    let mut last_tick = arns_sdk::ticks();
    let mut frames: u64 = 0;

    loop {
        // 1. Drain keyboard scancodes
        loop {
            let sc = arns_sdk::read_scancode();
            if sc == 0 {
                break;
            }
            if apply_scancode(&mut buttons, &mut extended, &mut turbo, sc) {
                arns_sdk::println!("[StarPSX] Exiting after {} frames.", frames);
                return 0;
            }
        }

        // 2. Update PS1 controller & step one full frame
        psx.gamepad_mut().set_buttons(buttons);
        psx.run_frame(false);

        // 3. Blit software-rendered PS1 framebuffer
        if let Some(fb) = psx.frame_buffer.take() {
            let [w, h] = fb.resolution;
            if w > 0 && h > 0 && fb.rgba.len() >= w * h {
                rgb_buf.clear();
                rgb_buf.reserve(w * h);
                for c in &fb.rgba[..w * h] {
                    rgb_buf.push(((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32));
                }
                arns_sdk::fb_blit_centered(&rgb_buf, w, h);
            }
        }

        // 4. Resample SPU 44.1 kHz -> 48 kHz (continuous phase) and push to AC'97
        if !turbo && !psx.audio_samples.is_empty() {
            resampler.process(&psx.audio_samples, &mut pcm_48k);
            arns_sdk::audio_push_pcm(&pcm_48k);
        }

        // 5. Lock to 60 FPS using ArnsOS 60 Hz PIT tick (unless holding Tab for turbo)
        if !turbo {
            while arns_sdk::ticks() == last_tick {
                arns_sdk::sleep_ms(1);
            }
            last_tick = arns_sdk::ticks();
        } else {
            last_tick = arns_sdk::ticks();
        }

        frames += 1;
    }
}
