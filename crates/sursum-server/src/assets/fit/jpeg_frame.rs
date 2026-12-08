// SPDX-License-Identifier: GPL-3.0-or-later
//! What a JPEG's header says about the memory its decoder (zune-jpeg 0.5, through `image`) keeps
//! besides the pixels it returns (ADR 0034).
//!
//! A baseline JPEG whose first scan holds every component (what phones and cameras write) is
//! decoded a row of blocks at a time: its coefficients never take more than a few megabytes. A
//! progressive JPEG, or a baseline one with a scan per component, is decoded scan by scan, so every
//! coefficient of the picture is kept until the last one: 2 bytes each, as many as the picture has
//! samples once padded to whole blocks (3 bytes a pixel for usual colour with halved chroma, 8 for
//! CMYK). Which of the two a file is, the header says: the frame's marker (SOF0 and SOF1 baseline,
//! SOF2 progressive) and how many components the first scan (SOS) holds.
//!
//! zune-jpeg tells the frame's marker, size and component count, but not each component's
//! sampling factors nor the first scan's component count, so the header is read here too, marker
//! by marker. A reader of our own may still read a file otherwise than the decoder does (zune-jpeg
//! 0.5.15 reads a byte past an APP0 segment of 4 bytes, say), and a crafted file could then show
//! this reader a cheap frame and the decoder a costly one. So this reader is trusted only where
//! the decoder agrees with it: zune-jpeg's own header parse must end exactly where this reader's
//! first scan header ends and report the same kind of frame, size, component count and largest
//! sampling factors. Anything else counts as the costliest picture of its size.

use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{ImageInfo, SampleRatios};

/// A JPEG's frame and first scan, as far as the decoder's memory depends on them.
#[derive(Debug, PartialEq, Eq)]
struct Frame {
    progressive: bool,
    width: u16,
    height: u16,
    /// Each component's horizontal and vertical sampling factors.
    sampling: Vec<(u8, u8)>,
    /// How many components the first scan holds.
    first_scan: u8,
    /// Where the first scan's header ends in the file, which is where the decoder's header parse
    /// stops if it reads the same scan.
    scan_end: usize,
}

/// What both this reader and zune-jpeg read of a frame, to compare them.
#[derive(Debug, PartialEq, Eq)]
struct Summary {
    progressive: bool,
    size: (u16, u16),
    components: usize,
    /// The largest horizontal and vertical sampling factors (at least 1).
    largest_sampling: (usize, usize),
}

/// Bytes of coefficients the decoder keeps for the whole picture of `size` while it decodes
/// `bytes`: none for a baseline picture decoded a row at a time (its few rows of blocks are within
/// the fitting's margin), every coefficient for any other, and for a header this cannot read as
/// the decoder does, as many as the costliest picture of this size could take.
pub(super) fn coefficient_bytes(bytes: &[u8], size: (u32, u32)) -> u64 {
    let Some(frame) = Frame::read(bytes) else { return costliest(size) };
    verdict(&frame, decoder_summary(bytes, frame.scan_end).as_ref(), size)
}

/// Bytes of coefficients for `frame` as this reader read it, if the decoder read it alike
/// (`decoder`); else as many as the costliest picture of this size could take.
fn verdict(frame: &Frame, decoder: Option<&Summary>, size: (u32, u32)) -> u64 {
    if decoder != Some(&frame.summary()) {
        return costliest(size);
    }
    if !frame.progressive && usize::from(frame.first_scan) == frame.sampling.len() {
        0
    } else {
        all_coefficients(&frame.sampling, size)
    }
}

impl Frame {
    /// The frame and first scan of a JPEG, read marker by marker up to its first scan, or `None`
    /// where zune-jpeg might read the header differently: it skips stray bytes between segments
    /// looking for the next marker, reads a length after markers that have none, and keeps the
    /// first progressive frame's mode if a second frame follows. Segments are skipped by their
    /// length, as zune-jpeg skips or reads them.
    fn read(bytes: &[u8]) -> Option<Frame> {
        let mut rest = bytes.strip_prefix(&[0xff, 0xd8])?;
        let mut frame = None;
        loop {
            let Some((&0xff, after)) = rest.split_first() else { return None };
            // Fill bytes may precede a marker's code.
            let fill = after.iter().take_while(|&&byte| byte == 0xff).count();
            let (&code, after) = after[fill..].split_first()?;
            // A stuffed zero, TEM, RSTn, SOI or EOI: no segment may start with them here.
            if matches!(code, 0x00 | 0x01 | 0xd0..=0xd9) {
                return None;
            }
            let length = usize::from(u16::from_be_bytes([*after.first()?, *after.get(1)?]));
            // zune-jpeg 0.5.15 reads the first 5 bytes of an APP0 segment longer than 5, then skips
            // what is left of it, so of one 6 long (4 bytes after its length) it reads a byte past
            // its end.
            if code == 0xe0 && length == 6 {
                return None;
            }
            let segment = after.get(2..length)?;
            rest = &after[length..];
            match code {
                0xc0..=0xc2 if frame.is_none() => frame = Some(Frame::start(code == 0xc2, segment)?),
                0xc0..=0xc2 => return None,
                0xda => {
                    let mut frame = frame?;
                    frame.first_scan = *segment.first()?;
                    // 1 to 4 components of 2 bytes each, and 4 more bytes, as zune-jpeg checks.
                    let scan_components = 1..=4;
                    if !scan_components.contains(&frame.first_scan)
                        || segment.len() != 4 + 2 * usize::from(frame.first_scan)
                    {
                        return None;
                    }
                    frame.scan_end = bytes.len() - rest.len();
                    return Some(frame);
                }
                _ => {}
            }
        }
    }

    /// A frame header (SOFn) after its length: precision (8 bits, the only one zune-jpeg
    /// decodes), height, width, the number of components (at least one), then each component's
    /// id, sampling factors and quantisation table. The first scan is filled in later.
    fn start(progressive: bool, segment: &[u8]) -> Option<Frame> {
        let [8, height_high, height_low, width_high, width_low, count, components @ ..] = segment else {
            return None;
        };
        let (components, []) = components.as_chunks::<3>() else { return None };
        if *count == 0 || components.len() != usize::from(*count) {
            return None;
        }
        let sampling = components.iter().map(|&[_, factors, _]| (factors >> 4, factors & 0x0f));
        Some(Frame {
            progressive,
            width: u16::from_be_bytes([*width_high, *width_low]),
            height: u16::from_be_bytes([*height_high, *height_low]),
            sampling: sampling.collect(),
            first_scan: 0,
            scan_end: 0,
        })
    }

    fn summary(&self) -> Summary {
        Summary {
            progressive: self.progressive,
            size: (self.width, self.height),
            components: self.sampling.len(),
            largest_sampling: {
                let (horizontal, vertical) = largest_sampling(&self.sampling);
                (usize::from(horizontal), usize::from(vertical))
            },
        }
    }
}

impl Summary {
    /// What zune-jpeg read of the frame. It sorts its largest sampling factors into named ratios.
    fn of(info: &ImageInfo) -> Summary {
        let largest_sampling = match info.sample_ratio {
            SampleRatios::None => (1, 1),
            SampleRatios::H => (2, 1),
            SampleRatios::V => (1, 2),
            SampleRatios::HV => (2, 2),
            SampleRatios::Generic(horizontal, vertical) => (horizontal, vertical),
        };
        Summary {
            progressive: info.sof.is_progressive(),
            size: (info.width, info.height),
            components: usize::from(info.components),
            largest_sampling,
        }
    }
}

/// The frame as zune-jpeg reads it, if its header parse ends exactly where this reader's first
/// scan header does (`scan_end`): it reads the file cut there, and not the file cut a byte
/// shorter. The decoder reads a header from its start, byte after byte, and stops right after the
/// first scan's header, so both cuts tell where it stops; and it then has read the same scan
/// header as this reader, of the same length.
fn decoder_summary(bytes: &[u8], scan_end: usize) -> Option<Summary> {
    let info = decoder_info(bytes.get(..scan_end)?)?;
    let shorter = bytes.get(..scan_end.checked_sub(1)?)?;
    if decoder_info(shorter).is_some() {
        return None;
    }
    Some(Summary::of(&info))
}

/// zune-jpeg's reading of a JPEG's header, with the options `image` 0.25.10 reads it with
/// (`JpegDecoder::new`): not strict, so stray bytes between segments are skipped, and the sides
/// not limited (they are checked once the header is read). It reads every segment up to the first
/// scan, never the entropy-coded data after it, and copies no more than the segments it reads:
/// colour profile and metadata, within the upload's size.
fn decoder_info(bytes: &[u8]) -> Option<ImageInfo> {
    let options =
        DecoderOptions::default().set_strict_mode(false).set_max_width(usize::MAX).set_max_height(usize::MAX);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    decoder.info()
}

/// The largest horizontal and vertical sampling factors, at least 1 (as zune-jpeg starts them).
fn largest_sampling(sampling: &[(u8, u8)]) -> (u8, u8) {
    let largest = |factor: fn(&(u8, u8)) -> u8| sampling.iter().map(factor).max().unwrap_or(1).max(1);
    (largest(|&(h, _)| h), largest(|&(_, v)| v))
}

/// Every coefficient of a picture of `size` with these sampling factors, 2 bytes each: each
/// component's blocks across whole MCUs (a block of 8×8 samples per sampling factor), as zune-jpeg
/// sizes them.
fn all_coefficients(sampling: &[(u8, u8)], (width, height): (u32, u32)) -> u64 {
    let (h_max, v_max) = largest_sampling(sampling);
    let mcus_across = u64::from(width).div_ceil(8 * u64::from(h_max));
    let mcus_down = u64::from(height).div_ceil(8 * u64::from(v_max));
    let blocks = |&(h, v): &(u8, u8)| (mcus_across * u64::from(h)).saturating_mul(mcus_down * u64::from(v));
    sampling.iter().map(blocks).fold(0, u64::saturating_add).saturating_mul(2 * 64)
}

/// The most coefficients a picture of this size can keep: 4 components, none subsampled, padded
/// to the largest MCU (zune-jpeg refuses sampling factors above 4: 4 blocks, 32 pixels); 8 bytes a
/// pixel and the padding.
fn costliest(size: (u32, u32)) -> u64 {
    all_coefficients(&[(4, 4); 4], size)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A JPEG header: a comment, a frame of this kind and size with these sampling factors (one
    /// byte, horizontal and vertical, per component), the first scan's header with this many
    /// components, and no pixels.
    pub(in super::super) fn header(
        code: u8,
        (width, height): (u16, u16),
        sampling: &[u8],
        first_scan: u8,
    ) -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xfe, 0, 6, b't', b'e', b's', b't'];
        bytes.extend_from_slice(&frame_and_scan(code, (width, height), sampling, first_scan));
        bytes
    }

    /// A frame header (SOFn) and a first scan's header, as [`header`] describes them.
    pub(in super::super) fn frame_and_scan(
        code: u8,
        (width, height): (u16, u16),
        sampling: &[u8],
        first_scan: u8,
    ) -> Vec<u8> {
        let count = u8::try_from(sampling.len()).unwrap();
        let mut bytes = vec![0xff, code];
        bytes.extend_from_slice(&(8 + 3 * u16::from(count)).to_be_bytes());
        bytes.push(8);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.push(count);
        for (id, factors) in (1..).zip(sampling) {
            bytes.extend_from_slice(&[id, *factors, u8::from(id > 1)]);
        }
        bytes.extend_from_slice(&[0xff, 0xda]);
        bytes.extend_from_slice(&(6 + 2 * u16::from(first_scan)).to_be_bytes());
        bytes.push(first_scan);
        for id in 1..=first_scan {
            bytes.extend_from_slice(&[id, 0]);
        }
        bytes.extend_from_slice(&[0, 63, 0]);
        bytes
    }

    const HALVED_CHROMA: [u8; 3] = [0x22, 0x11, 0x11];

    /// Where the decoy's first scan header ends in [`decoy_behind_app0`].
    const DECOY_SCAN_END: usize = 10 + 19 + 14;

    /// A file this reader and zune-jpeg 0.5.15 read differently (review round 3). After an APP0
    /// segment of 4 bytes, of which zune-jpeg reads 5, this reader finds a decoy baseline frame
    /// with its every component in the first scan. zune-jpeg, having read the decoy's first byte,
    /// skips the next few as stray and takes the decoy's height (0xfffe) for a comment marker
    /// whose length (the decoy's width, 4096) runs past the decoy's scan; behind it comes the
    /// real frame, progressive CMYK of 8160×6120 (50 Mpx), which keeps 400 MB of coefficients.
    pub(in super::super) fn decoy_behind_app0() -> Vec<u8> {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F'];
        bytes.extend_from_slice(&frame_and_scan(0xc0, (0x1000, 0xfffe), &HALVED_CHROMA, 3));
        assert_eq!(bytes.len(), DECOY_SCAN_END);
        // The comment starts at the decoy's height, after its marker, length and precision.
        let comment_end = 10 + 5 + 2 + 0x1000;
        bytes.resize(comment_end, 0);
        bytes.extend_from_slice(&frame_and_scan(0xc2, (8160, 6120), &[0x11; 4], 1));
        bytes
    }

    #[test]
    fn a_baseline_jpeg_with_every_component_in_its_first_scan_keeps_no_coefficients() {
        let size = (8160, 6120);
        assert_eq!(coefficient_bytes(&header(0xc0, (8160, 6120), &HALVED_CHROMA, 3), size), 0);
        assert_eq!(coefficient_bytes(&header(0xc1, (8160, 6120), &[0x11; 3], 3), size), 0);
        assert_eq!(coefficient_bytes(&header(0xc0, (8160, 6120), &[0x11], 1), size), 0, "grey");
    }

    /// 2 bytes a sample: halved chroma has 1.5 samples a pixel, full chroma 3, CMYK 4.
    #[test]
    fn any_other_jpeg_keeps_every_coefficient() {
        // Whole MCUs of 16×16 pixels, so no padding.
        let size = (8192, 6144);
        let pixels = 8192 * 6144;
        let bytes = |code, sampling: &[u8], first_scan| {
            coefficient_bytes(&header(code, (8192, 6144), sampling, first_scan), size)
        };
        assert_eq!(bytes(0xc2, &HALVED_CHROMA, 3), 3 * pixels);
        assert_eq!(bytes(0xc2, &[0x11; 3], 1), 6 * pixels);
        assert_eq!(bytes(0xc2, &[0x11; 4], 1), 8 * pixels);
        assert_eq!(bytes(0xc0, &HALVED_CHROMA, 1), 3 * pixels, "baseline, a scan per component");
        // Padded to whole MCUs: 1×1 is a block of 8×8, or of 16×16 with halved chroma.
        assert_eq!(coefficient_bytes(&header(0xc2, (1, 1), &[0x11], 1), (1, 1)), 2 * 64);
        assert_eq!(coefficient_bytes(&header(0xc2, (1, 1), &HALVED_CHROMA, 3), (1, 1)), 2 * 64 * 6);
    }

    #[test]
    fn a_header_the_decoder_might_read_otherwise_counts_as_the_costliest() {
        let size = (8160, 6120);
        let worst = costliest(size);
        assert!(worst >= 8 * 8160 * 6120, "{worst}");
        let baseline = header(0xc0, (8160, 6120), &HALVED_CHROMA, 3);
        let cost = |bytes: &[u8]| coefficient_bytes(bytes, size);
        // Fill bytes before a marker are read alike.
        let mut filled = baseline.clone();
        filled.splice(10..10, [0xff, 0xff]);
        assert_eq!(cost(&filled), 0);
        // A stray byte, a restart marker, a second frame, a frame cut short, no frame at all.
        let mut stray = baseline.clone();
        stray.insert(10, 0x00);
        let mut restart = baseline.clone();
        restart.splice(10..10, [0xff, 0xd0]);
        let mut second = baseline.clone();
        let frame = header(0xc2, (8160, 6120), &HALVED_CHROMA, 3)[10..29].to_vec();
        second.splice(10..10, frame);
        let mut frameless = baseline[..10].to_vec();
        frameless.extend_from_slice(&baseline[29..]);
        let cut = baseline[..20].to_vec();
        let none = b"not a jpeg".to_vec();
        // An APP0 segment of 4 bytes, of which zune-jpeg reads 5.
        let mut app0 = baseline.clone();
        app0.splice(10..10, [0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F']);
        // A frame without components, or of 12 bits.
        let empty = header(0xc0, (8160, 6120), &[], 1);
        let mut twelve_bits = baseline.clone();
        twelve_bits[14] = 12;
        let cases = [stray, restart, second, cut, frameless, none, app0, empty, twelve_bits];
        let names =
            ["stray", "restart", "second", "cut", "frameless", "none", "app0", "empty", "twelve bits"];
        for (case, bytes) in names.into_iter().zip(cases) {
            assert_eq!(cost(&bytes), worst, "{case}");
        }
    }

    /// This reader's frame counts only if the decoder reads the same: any field the decoder reads
    /// otherwise, or a header it cannot read, makes it the costliest picture of its size.
    #[test]
    fn a_frame_the_decoder_reads_otherwise_counts_as_the_costliest() {
        let size = (8160, 6120);
        let bytes = header(0xc0, (8160, 6120), &HALVED_CHROMA, 3);
        let frame = Frame::read(&bytes).unwrap();
        let decoder = decoder_summary(&bytes, frame.scan_end).unwrap();
        assert_eq!(decoder, frame.summary());
        assert_eq!(verdict(&frame, Some(&decoder), size), 0);
        let otherwise = [
            Summary { progressive: true, ..frame.summary() },
            Summary { size: (8160, 6121), ..frame.summary() },
            Summary { size: (8161, 6120), ..frame.summary() },
            Summary { components: 4, ..frame.summary() },
            Summary { largest_sampling: (1, 1), ..frame.summary() },
        ];
        for summary in otherwise {
            assert_eq!(verdict(&frame, Some(&summary), size), costliest(size), "{summary:?}");
        }
        assert_eq!(verdict(&frame, None, size), costliest(size), "unreadable");
    }

    /// Either check alone keeps the decoy from lowering the estimate: this reader refuses the
    /// APP0 segment of 4 bytes, and zune-jpeg's header parse does not end at the decoy's scan.
    #[test]
    fn a_decoy_frame_behind_a_short_app0_segment_counts_as_the_costliest() {
        let bytes = decoy_behind_app0();
        assert_eq!(Frame::read(&bytes), None);
        assert_eq!(decoder_summary(&bytes, DECOY_SCAN_END), None);
        let real = Summary::of(&decoder_info(&bytes).unwrap());
        let expected =
            Summary { progressive: true, size: (8160, 6120), components: 4, largest_sampling: (1, 1) };
        assert_eq!(real, expected);
        assert_eq!(coefficient_bytes(&bytes, (8160, 6120)), costliest((8160, 6120)));
    }

    /// The decoder's header parse must end where this reader's first scan header does, not before
    /// (a scan header it read earlier) nor after.
    #[test]
    fn the_decoder_must_stop_where_this_reader_does() {
        let mut bytes = header(0xc2, (4000, 3000), &HALVED_CHROMA, 3);
        let end = bytes.len();
        bytes.push(0);
        let summary = decoder_summary(&bytes, end).unwrap();
        assert_eq!(summary.largest_sampling, (2, 2));
        assert!(summary.progressive);
        assert_eq!(decoder_summary(&bytes, end + 1), None, "the decoder stopped a byte before");
        assert_eq!(decoder_summary(&bytes, end - 1), None, "the decoder reads a byte more");
    }
}
