// SPDX-License-Identifier: GPL-3.0-or-later
//! What a JPEG's header says about the work and memory its decoder (zune-jpeg 0.5, through
//! `image`) takes besides the pixels it returns (ADR 0034).
//!
//! A baseline JPEG whose first scan holds every component (what phones and cameras write) is
//! decoded a row of blocks at a time: its coefficients never take more than a few megabytes. A
//! progressive JPEG, or a baseline one with a scan per component, is decoded scan by scan, so every
//! coefficient of the picture is kept until the last one: 2 bytes each, as many as the picture has
//! samples once padded to whole blocks. Which of the two a file is, the header says: the frame's
//! marker (SOF0 and SOF1 baseline, SOF2 progressive) and how many components the first scan (SOS)
//! holds.
//!
//! zune-jpeg tells the frame's marker, size, component count and largest sampling factors, but not
//! each component's sampling factors nor the first scan's component count, so the header is read
//! here too, marker by marker. A reader of our own may still read a file otherwise than the decoder
//! does (zune-jpeg 0.5.15 reads a byte past an APP0 segment of 4 bytes, say), and a crafted file
//! could then show this reader a cheap frame and the decoder a costly one. So this reader is
//! trusted only where the decoder agrees with it: zune-jpeg's own header parse must end exactly
//! where this reader's first scan header ends and report the same kind of frame, size, component
//! count and largest sampling factors. Anything else counts as the costliest picture of its size.
//! And where every coefficient is kept, their bytes are counted from what zune-jpeg reports alone,
//! as if every component were sampled at the largest factors (6 bytes a pixel for usual colour,
//! halved chroma or not, 8 for CMYK): this reader's own sampling factors are never trusted.
//!
//! zune-jpeg's header parse also takes time by the square of the segments before the first scan
//! (it reassembles extended XMP after every segment once one is seen), so those are counted first,
//! the way zune-jpeg walks them ([`segments_before_first_scan`]), and a file with more than
//! [`MAX_SEGMENTS`] is refused before any header parse.

use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::options::DecoderOptions;
use zune_jpeg::{ImageInfo, SampleRatios};

/// Most marker segments a JPEG may have up to and including its first scan header. Files from
/// phones, cameras and editors have a few dozen (each colour profile and metadata block of up to
/// 64 KB is one), so this refuses nothing real; with it, zune-jpeg's reassembling of extended XMP
/// after every segment (at most as many pieces as segments) is bounded to about a million steps.
pub(super) const MAX_SEGMENTS: usize = 1024;

/// How many marker segments zune-jpeg 0.5.15 reads of this file before it stops at its first scan
/// header (that one included), found by walking the file as its header loop does
/// (`JpegDecoder::decode_headers_internal`), in one pass: bytes are read one at a time; a marker is
/// a byte other than 0x00 and 0xFF read right after an 0xFF (a run of 0xFF and 0x00 after an 0xFF
/// is skipped, and counts as a marker's prefix only if it ends with an 0xFF); anything else is a
/// stray byte, skipped. Every marker but the scan header is followed by its length, and zune-jpeg
/// reads exactly that many bytes of it (or fails, and stops sooner), except an APP0 segment of
/// length 6, of which it reads 7. Every segment zune-jpeg reads is counted (and, where it fails on
/// one, some it never reaches: more, never fewer).
pub(super) fn segments_before_first_scan(bytes: &[u8]) -> usize {
    zune_walk(bytes).segments
}

/// What [`segments_before_first_scan`] finds.
#[derive(Debug, PartialEq, Eq)]
struct Walk {
    segments: usize,
    /// Where the first scan header ends by its length, if the walk reached one: where zune-jpeg's
    /// header parse ends if that header is valid.
    scan_end: Option<usize>,
}

/// zune-jpeg's header loop, as [`segments_before_first_scan`] describes it. Every step reads at
/// least one byte further, so it takes one pass over the file at most.
fn zune_walk(bytes: &[u8]) -> Walk {
    let mut walk = Walk { segments: 0, scan_end: None };
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return walk;
    }
    let mut position = 2;
    let mut last = 0;
    while let Some(&byte) = bytes.get(position) {
        position += 1;
        let mut code = byte;
        if (code == 0xff || code == 0) && last == 0xff {
            while code == 0xff || code == 0 {
                last = code;
                let Some(&byte) = bytes.get(position) else { return walk };
                position += 1;
                code = byte;
            }
        }
        if last == 0xff {
            walk.segments += 1;
            let Some(&[high, low]) = bytes.get(position..position + 2) else { return walk };
            let length = usize::from(u16::from_be_bytes([high, low]));
            if code == 0xda {
                walk.scan_end = Some(position + length);
                return walk;
            }
            if length < 2 {
                return walk;
            }
            position += if code == 0xe0 && length == 6 { 7 } else { length };
        }
        last = code;
    }
    walk
}

/// A JPEG's frame and first scan, as far as the decoder's memory depends on them.
#[derive(Debug, PartialEq, Eq)]
struct Frame {
    progressive: bool,
    width: u16,
    height: u16,
    /// Each component's id.
    ids: Vec<u8>,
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
/// (`decoder`); else as many as the costliest picture of this size could take. Every coefficient
/// is counted from what the decoder reports, its components each sampled at its largest factors:
/// at least what it keeps, whatever each component's own factors are.
fn verdict(frame: &Frame, decoder: Option<&Summary>, size: (u32, u32)) -> u64 {
    let Some(decoder) = decoder.filter(|&decoder| *decoder == frame.summary()) else {
        return costliest(size);
    };
    if !frame.progressive && usize::from(frame.first_scan) == frame.sampling.len() {
        0
    } else {
        all_coefficients(decoder.components, decoder.largest_sampling, size)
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
                    frame.first_scan = frame.scan_components(segment)?;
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
            ids: components.iter().map(|&[id, ..]| id).collect(),
            sampling: sampling.collect(),
            first_scan: 0,
            scan_end: 0,
        })
    }

    /// How many components a scan header (SOS) after its length holds, if it is one zune-jpeg
    /// would decode and T.81 (table B.3) allows: 1 to 4 components (2 bytes each, and 3 more
    /// bytes, as zune-jpeg checks), each a component of the frame named once, with DC and AC
    /// Huffman tables 0 to 3 (zune-jpeg keeps four of each and fails to decode a scan naming
    /// another), spectral selection within 0 to 63 and successive approximation within 0 to 13.
    ///
    /// Checking every byte matters for what the truncation check in [`decoder_summary`] proves.
    /// Should zune-jpeg read some other scan header ending at the same byte as this one, a shorter
    /// one (fewer components) inside it would make this reader see every component in the first
    /// scan, and zune-jpeg fewer: a costly picture taken for a cheap one. (A longer one could not
    /// hold this one with all the frame's components while naming more itself.) A scan header is 8
    /// to 14 bytes long, always even, so a shorter one ending here starts 2, 4 or 6 bytes after
    /// this one's 0xFF: at this one's length's high byte (0 here), its component count (1 to 4) or
    /// its first component's table byte (at most 0x33). None is the 0xFF a marker starts
    /// with, so no such header exists.
    fn scan_components(&self, segment: &[u8]) -> Option<u8> {
        let (&count, rest) = segment.split_first()?;
        if !(1..=4).contains(&count) {
            return None;
        }
        let (components, [start, end, approximation]) = rest.split_at_checked(2 * usize::from(count))? else {
            return None;
        };
        let (components, []) = components.as_chunks::<2>() else { return None };
        for (index, &[id, tables]) in components.iter().enumerate() {
            let named_before = components[..index].iter().any(|&[other, _]| other == id);
            if named_before || !self.ids.contains(&id) || tables >> 4 > 3 || tables & 0x0f > 3 {
                return None;
            }
        }
        let within = *start <= 63 && *end <= 63 && approximation >> 4 <= 13 && approximation & 0x0f <= 13;
        within.then_some(count)
    }

    fn summary(&self) -> Summary {
        Summary {
            progressive: self.progressive,
            size: (self.width, self.height),
            components: self.sampling.len(),
            largest_sampling: {
                let largest = |factor: fn(&(u8, u8)) -> u8| {
                    usize::from(self.sampling.iter().map(factor).max().unwrap_or(1).max(1))
                };
                (largest(|&(h, _)| h), largest(|&(_, v)| v))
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

/// Every coefficient of a picture of `size` with this many components, each sampled at these
/// (the largest) factors, 2 bytes each: each component's blocks across whole MCUs (a block of 8×8
/// samples per sampling factor), as zune-jpeg sizes them. A component sampled at smaller factors
/// has fewer blocks, so this is at least what zune-jpeg keeps.
fn all_coefficients(components: usize, (h_max, v_max): (usize, usize), (width, height): (u32, u32)) -> u64 {
    let wide = |value: usize| u64::try_from(value).unwrap_or(u64::MAX);
    let (h_max, v_max) = (wide(h_max).max(1), wide(v_max).max(1));
    let mcus_across = u64::from(width).div_ceil(8 * h_max);
    let mcus_down = u64::from(height).div_ceil(8 * v_max);
    let blocks = (mcus_across * h_max).saturating_mul(mcus_down * v_max);
    blocks.saturating_mul(wide(components)).saturating_mul(2 * 64)
}

/// The most coefficients a picture of this size can keep: 4 components, none subsampled, padded
/// to the largest MCU (zune-jpeg refuses sampling factors above 4: 4 blocks, 32 pixels); 8 bytes a
/// pixel and the padding.
fn costliest(size: (u32, u32)) -> u64 {
    all_coefficients(4, (4, 4), size)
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

    /// 2 bytes a sample, every component counted at the largest sampling factors: 3 samples a
    /// pixel for usual colour (halved chroma or not), 4 for CMYK.
    #[test]
    fn any_other_jpeg_keeps_every_coefficient() {
        // Whole MCUs of 16×16 pixels, so no padding.
        let size = (8192, 6144);
        let pixels = 8192 * 6144;
        let bytes = |code, sampling: &[u8], first_scan| {
            coefficient_bytes(&header(code, (8192, 6144), sampling, first_scan), size)
        };
        assert_eq!(bytes(0xc2, &HALVED_CHROMA, 3), 6 * pixels);
        assert_eq!(bytes(0xc2, &[0x11; 3], 1), 6 * pixels);
        assert_eq!(bytes(0xc2, &[0x11; 4], 1), 8 * pixels);
        assert_eq!(bytes(0xc0, &HALVED_CHROMA, 1), 6 * pixels, "baseline, a scan per component");
        // Padded to whole MCUs: 1×1 is a block of 8×8, or 4 blocks a component (16×16) with halved
        // chroma.
        assert_eq!(coefficient_bytes(&header(0xc2, (1, 1), &[0x11], 1), (1, 1)), 2 * 64);
        assert_eq!(coefficient_bytes(&header(0xc2, (1, 1), &HALVED_CHROMA, 3), (1, 1)), 2 * 64 * 12);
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

    /// The frame header (SOFn) of [`frame_and_scan`], without the scan.
    fn frame_header(code: u8, size: (u16, u16), sampling: &[u8]) -> Vec<u8> {
        let mut bytes = frame_and_scan(code, size, sampling, 1);
        bytes.truncate(bytes.len() - 10);
        bytes
    }

    /// Where the scan headers end in [`nested_scans_behind_app0`].
    const NESTED_SCAN_END: usize = 78;

    /// A file this reader would have read otherwise than zune-jpeg 0.5.15 before it checked every
    /// byte of the scan header (review round 4). Behind an APP0 segment of 4 bytes, of which
    /// zune-jpeg reads 5, both find the same baseline CMYK frame, each at a place of its own: this
    /// reader skips a comment that holds zune-jpeg's copy, zune-jpeg skips a comment of its own
    /// over this reader's copy and into the scan header that follows. That header names all four
    /// components; 6 bytes into it, at its first table byte (0xFF) and second id (0xDA), starts
    /// the header of one component zune-jpeg reads, ending at the same byte.
    fn nested_scans_behind_app0() -> Vec<u8> {
        let frame = frame_header(0xc0, (8160, 6120), &[0x11; 4]);
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F'];
        // This reader's comment: zune-jpeg reads its 0xFF as the APP0 segment's fifth byte, and the
        // rest as stray bytes until its frame.
        bytes.extend_from_slice(&[0xff, 0xfe, 0, 2 + 22 + 4]);
        bytes.extend_from_slice(&frame);
        // zune-jpeg's comment, over this reader's frame and the scan header's first 6 bytes.
        bytes.extend_from_slice(&[0xff, 0xfe, 0, 2 + 22 + 6]);
        bytes.extend_from_slice(&frame);
        bytes.extend_from_slice(&[0xff, 0xda, 0, 14, 4, 1, 0xff, 0xda, 0, 8, 1, 2, 0, 0, 63, 0]);
        assert_eq!(bytes.len(), NESTED_SCAN_END);
        bytes
    }

    /// Only the scan header's own checks keep the nested one from passing: zune-jpeg's header
    /// parse does end where the outer header does, with the same frame.
    #[test]
    fn a_shorter_scan_header_nested_in_the_first_counts_as_the_costliest() {
        let bytes = nested_scans_behind_app0();
        let size = (8160, 6120);
        let walk = zune_walk(&bytes);
        assert_eq!(walk, Walk { segments: 4, scan_end: Some(NESTED_SCAN_END) }, "zune-jpeg's own way");
        let decoder = decoder_summary(&bytes, NESTED_SCAN_END).unwrap();
        // The frame this reader read before checking the scan header's bytes, but for the APP0
        // segment: every component in the first scan, so none of its coefficients counted.
        let unchecked = Frame {
            progressive: false,
            width: 8160,
            height: 6120,
            ids: vec![1, 2, 3, 4],
            sampling: vec![(1, 1); 4],
            first_scan: 4,
            scan_end: NESTED_SCAN_END,
        };
        assert_eq!(decoder, unchecked.summary());
        assert_eq!(verdict(&unchecked, Some(&decoder), size), 0, "the hole");
        // This reader's view of the file (its frame and the outer scan header) is refused now.
        let mut ours = vec![0xff, 0xd8];
        ours.extend_from_slice(&bytes[40..]);
        assert_eq!(Frame::read(&ours), None);
        assert_eq!(coefficient_bytes(&bytes, size), costliest(size));
    }

    #[test]
    fn a_scan_header_is_read_only_if_every_byte_is_valid() {
        let frame = Frame::read(&header(0xc0, (64, 64), &HALVED_CHROMA, 3)).unwrap();
        let scan = |bytes: &[u8]| frame.scan_components(bytes);
        assert_eq!(scan(&[3, 1, 0x00, 2, 0x11, 3, 0x33, 0, 63, 0]), Some(3));
        assert_eq!(scan(&[1, 2, 0x01, 1, 2, 0xdd]), Some(1), "progressive, within the ranges");
        let refused: [(&str, &[u8]); 11] = [
            ("no component", &[0, 0, 63, 0]),
            ("five components", &[5, 1, 0, 2, 0, 3, 0, 1, 0, 2, 0, 0, 63, 0]),
            ("cut short", &[2, 1, 0, 2, 0, 0, 63]),
            ("DC table 4", &[1, 1, 0x40, 0, 63, 0]),
            ("AC table 4", &[1, 1, 0x04, 0, 63, 0]),
            ("named twice", &[2, 1, 0, 1, 0, 0, 63, 0]),
            ("not in the frame", &[1, 4, 0, 0, 63, 0]),
            ("spectral start 64", &[1, 1, 0, 64, 63, 0]),
            ("spectral end 64", &[1, 1, 0, 0, 64, 0]),
            ("approximation high 14", &[1, 1, 0, 0, 63, 0xe0]),
            ("approximation low 14", &[1, 1, 0, 0, 63, 0x0e]),
        ];
        for (case, bytes) in refused {
            assert_eq!(scan(bytes), None, "{case}");
        }
    }

    /// The walk counts every segment up to the first scan header, as zune-jpeg reads them.
    #[test]
    fn segments_are_counted_up_to_the_first_scan() {
        let mut bytes = vec![0xff, 0xd8];
        for _ in 0..10 {
            bytes.extend_from_slice(&[0xff, 0xfe, 0, 2]);
        }
        bytes.extend_from_slice(&frame_and_scan(0xc2, (64, 64), &HALVED_CHROMA, 1));
        let scan_end = bytes.len();
        // A second scan, which zune-jpeg does not read before decoding.
        bytes.extend_from_slice(&[0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0xff, 0xfe, 0, 2]);
        assert_eq!(zune_walk(&bytes), Walk { segments: 12, scan_end: Some(scan_end) });
        assert_eq!(segments_before_first_scan(&bytes), 12);
        assert_eq!(segments_before_first_scan(b"not a jpeg"), 0);
    }

    /// The walk ends where zune-jpeg's header parse does, for files it reads like this reader and
    /// for files it reads its own way: stray bytes, fill bytes, a stuffed zero among them, markers
    /// that have no length elsewhere, an APP0 segment of 4 bytes, and a mix of them all.
    #[test]
    fn the_walk_ends_where_zune_jpeg_does() {
        let plain = header(0xc0, (64, 48), &HALVED_CHROMA, 3);
        let with = |at: usize, inserted: &[u8]| {
            let mut bytes = plain.clone();
            bytes.splice(at..at, inserted.iter().copied());
            bytes
        };
        let mut files = vec![
            plain.clone(),
            with(10, &[1, 2, 3]),
            with(10, &[0xff, 0xff, 0xff]),
            with(10, &[0xff, 0x00, 0xff]),
            with(10, &[0x00, 0x00]),
            with(10, &[0xff, 0xd0, 0, 2, 0xff, 0xd8, 0, 3, 0]),
            with(10, &[0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F', 0]),
            decoy_behind_app0(),
            nested_scans_behind_app0(),
        ];
        files.extend((0..200).map(mixed_header));
        let mut read = 0;
        for (index, bytes) in files.iter().enumerate() {
            if decoder_info(bytes).is_none() {
                continue;
            }
            read += 1;
            let end = zune_walk(bytes).scan_end.unwrap_or_else(|| panic!("file {index}: no scan"));
            assert!(decoder_info(&bytes[..end]).is_some(), "file {index}: zune-jpeg reads further");
            assert!(decoder_info(&bytes[..end - 1]).is_none(), "file {index}: zune-jpeg stops sooner");
        }
        assert!(read > 100, "{read} files read");
    }

    /// A header of segments chosen by `seed`: comments and APPn segments of random bytes, stray
    /// bytes, fill bytes, APP0 segments of 4 bytes (some followed by a byte to make up for the one
    /// zune-jpeg reads past them), then a frame and its first scan.
    fn mixed_header(seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut random = move |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            u8::try_from(state % below).unwrap()
        };
        let mut bytes = vec![0xff, 0xd8];
        for _ in 0..random(12) {
            match random(6) {
                0 | 1 => {
                    let length = random(20);
                    bytes.extend_from_slice(&[0xff, 0xe0 + random(16), 0, 2 + length]);
                    bytes.extend((0..length).map(|_| random(256)));
                }
                2 => bytes.extend((0..=random(3)).map(|_| 1 + random(254))),
                3 => bytes.extend((0..=random(3)).map(|_| [0xff, 0][usize::from(random(4) == 0)])),
                4 => {
                    bytes.extend_from_slice(&[0xff, 0xe0, 0, 6, b'J', b'F', b'I', b'F']);
                    if random(2) == 0 {
                        bytes.push(random(255));
                    }
                }
                _ => bytes.extend_from_slice(&[0xff, 0xfe, 0, 2]),
            }
        }
        bytes.extend_from_slice(&frame_and_scan(0xc0 + random(3), (64, 48), &HALVED_CHROMA, 3));
        bytes
    }
}
