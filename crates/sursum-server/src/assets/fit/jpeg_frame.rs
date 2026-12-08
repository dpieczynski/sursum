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

/// A JPEG's frame and first scan, as far as the decoder's memory depends on them.
#[derive(Debug, PartialEq, Eq)]
struct Frame {
    progressive: bool,
    /// Each component's horizontal and vertical sampling factors.
    sampling: Vec<(u8, u8)>,
    /// How many components the first scan holds.
    first_scan: u8,
}

/// Bytes of coefficients the decoder keeps for the whole picture of `size` while it decodes
/// `bytes`: none for a baseline picture decoded a row at a time (its few rows of blocks are within
/// the fitting's margin), every coefficient for any other, and for a header this cannot read as
/// the decoder would, as many as the costliest picture of this size could take.
pub(super) fn coefficient_bytes(bytes: &[u8], size: (u32, u32)) -> u64 {
    match Frame::read(bytes) {
        Some(frame) if !frame.progressive && usize::from(frame.first_scan) == frame.sampling.len() => 0,
        Some(frame) => frame.all_coefficients(size),
        None => costliest(size),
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
            let segment = after.get(2..length)?;
            rest = &after[length..];
            match code {
                0xc0..=0xc2 if frame.is_none() => frame = Some(Frame::start(code == 0xc2, segment)?),
                0xc0..=0xc2 => return None,
                0xda => {
                    let (progressive, sampling) = frame?;
                    return Some(Frame { progressive, sampling, first_scan: *segment.first()? });
                }
                _ => {}
            }
        }
    }

    /// A frame header (SOFn) after its length: precision, height, width, the number of
    /// components, then each component's id, sampling factors and quantisation table.
    fn start(progressive: bool, segment: &[u8]) -> Option<(bool, Vec<(u8, u8)>)> {
        let (&count, components) = segment.get(5..)?.split_first()?;
        let (components, []) = components.as_chunks::<3>() else { return None };
        if components.len() != usize::from(count) {
            return None;
        }
        let sampling = components.iter().map(|&[_, factors, _]| (factors >> 4, factors & 0x0f));
        Some((progressive, sampling.collect()))
    }

    /// Every coefficient of the picture, 2 bytes each: each component's blocks across whole MCUs
    /// (a block of 8×8 samples per sampling factor), as zune-jpeg sizes them.
    fn all_coefficients(&self, (width, height): (u32, u32)) -> u64 {
        let h_max = self.sampling.iter().map(|&(h, _)| h).max().unwrap_or(1).max(1);
        let v_max = self.sampling.iter().map(|&(_, v)| v).max().unwrap_or(1).max(1);
        let mcus_across = u64::from(width).div_ceil(8 * u64::from(h_max));
        let mcus_down = u64::from(height).div_ceil(8 * u64::from(v_max));
        let blocks =
            |&(h, v): &(u8, u8)| (mcus_across * u64::from(h)).saturating_mul(mcus_down * u64::from(v));
        self.sampling.iter().map(blocks).fold(0, u64::saturating_add).saturating_mul(2 * 64)
    }
}

/// The most coefficients a picture of this size can keep: 4 components, none subsampled, padded
/// to the largest MCU (zune-jpeg refuses sampling factors above 4: 4 blocks, 32 pixels); 8 bytes a
/// pixel and the padding.
fn costliest(size: (u32, u32)) -> u64 {
    let frame = Frame { progressive: true, sampling: vec![(4, 4); 4], first_scan: 1 };
    frame.all_coefficients(size)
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
        let count = u8::try_from(sampling.len()).unwrap();
        bytes.extend_from_slice(&[0xff, code]);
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
        let cases = [stray, restart, second, cut, frameless, none];
        let names = ["stray", "restart", "second", "cut", "frameless", "none"];
        for (case, bytes) in names.into_iter().zip(cases) {
            assert_eq!(cost(&bytes), worst, "{case}");
        }
    }
}
