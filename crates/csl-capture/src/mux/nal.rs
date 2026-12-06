//! Annex-B parsing and H.264/HEVC parameter-set parsing (just enough for `avcC`/`hvcC` and
//! picture dimensions).

use super::MuxError;
use csl_contracts::clip::VideoCodec;

/// Iterator over the NAL units of an Annex-B byte stream (start codes and trailing zero
/// bytes removed).
pub struct AnnexBNals<'a> {
    data: &'a [u8],
    pos: usize,
}

/// Iterate the NAL units of `data`. Bytes before the first start code are ignored.
pub fn annex_b_nals(data: &[u8]) -> AnnexBNals<'_> {
    let pos = find_start_code(data, 0).map_or(data.len(), |(_, after)| after);
    AnnexBNals { data, pos }
}

/// Returns `(start_code_offset, payload_offset)` of the next `00 00 01` at or after `from`.
#[inline]
fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= data.len() {
        // Fast skip: a start code needs data[i + 2] == 1 and data[i + 1] == 0.
        let b2 = data[i + 2];
        if b2 > 1 {
            i += 3;
            continue;
        }
        if b2 == 1 && data[i] == 0 && data[i + 1] == 0 {
            return Some((i, i + 3));
        }
        i += 1;
    }
    None
}

impl<'a> Iterator for AnnexBNals<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        while self.pos < self.data.len() {
            let start = self.pos;
            let (end, next) = match find_start_code(self.data, start) {
                Some((sc, after)) => (sc, after),
                None => (self.data.len(), self.data.len()),
            };
            self.pos = next;
            let mut nal = &self.data[start..end];
            // Strip the leading zero of a 4-byte start code / trailing_zero_8bits.
            while let [rest @ .., 0] = nal {
                nal = rest;
            }
            if !nal.is_empty() {
                return Some(nal);
            }
        }
        None
    }
}

/// Whether `data` begins with an Annex-B start code.
pub fn is_annex_b(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1])
}

#[inline]
pub fn h264_nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1f)
}

#[inline]
pub fn hevc_nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| (b >> 1) & 0x3f)
}

pub const H264_NAL_IDR: u8 = 5;
pub const H264_NAL_SPS: u8 = 7;
pub const H264_NAL_PPS: u8 = 8;
pub const H264_NAL_AUD: u8 = 9;
pub const HEVC_NAL_VPS: u8 = 32;
pub const HEVC_NAL_SPS: u8 = 33;
pub const HEVC_NAL_PPS: u8 = 34;
pub const HEVC_NAL_AUD: u8 = 35;

/// NAL units that are carried out of band (in the sample entry) or are useless in MP4, and
/// are therefore removed from samples.
pub fn is_stripped_nal(codec: VideoCodec, nal: &[u8]) -> bool {
    match codec {
        VideoCodec::H264 => matches!(
            h264_nal_type(nal),
            H264_NAL_SPS | H264_NAL_PPS | H264_NAL_AUD
        ),
        VideoCodec::Hevc => matches!(
            hevc_nal_type(nal),
            HEVC_NAL_VPS | HEVC_NAL_SPS | HEVC_NAL_PPS | HEVC_NAL_AUD
        ),
        VideoCodec::Av1 => false,
    }
}

/// Whether an access unit contains a random access point (IDR for H.264, IRAP for HEVC).
pub fn is_keyframe(codec: VideoCodec, annex_b: &[u8]) -> bool {
    annex_b_nals(annex_b).any(|n| match codec {
        VideoCodec::H264 => h264_nal_type(n) == H264_NAL_IDR,
        VideoCodec::Hevc => (16..=23).contains(&hevc_nal_type(n)),
        VideoCodec::Av1 => false,
    })
}

/// Remove emulation prevention bytes (`00 00 03` → `00 00`).
pub fn unescape_rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// MSB-first bit reader with Exp-Golomb support.
pub struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn eof() -> MuxError {
        MuxError::InvalidBitstream("parameter set truncated".into())
    }

    pub fn u1(&mut self) -> Result<bool, MuxError> {
        let byte = *self.data.get(self.bit / 8).ok_or_else(Self::eof)?;
        let v = (byte >> (7 - (self.bit % 8))) & 1;
        self.bit += 1;
        Ok(v == 1)
    }

    pub fn bits(&mut self, n: u32) -> Result<u64, MuxError> {
        debug_assert!(n <= 64);
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | u64::from(self.u1()?);
        }
        Ok(v)
    }

    pub fn skip(&mut self, n: usize) -> Result<(), MuxError> {
        if self.bit + n > self.data.len() * 8 {
            return Err(Self::eof());
        }
        self.bit += n;
        Ok(())
    }

    pub fn ue(&mut self) -> Result<u32, MuxError> {
        let mut zeros = 0u32;
        while !self.u1()? {
            zeros += 1;
            if zeros > 31 {
                return Err(MuxError::InvalidBitstream("exp-golomb overflow".into()));
            }
        }
        let rest = self.bits(zeros)?;
        Ok(((1u64 << zeros) - 1 + rest) as u32)
    }

    pub fn se(&mut self) -> Result<i32, MuxError> {
        let k = self.ue()?;
        Ok(if k % 2 == 1 {
            k.div_ceil(2) as i32
        } else {
            -((k / 2) as i32)
        })
    }
}

/// Fields of an H.264 SPS needed by the muxer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H264Sps {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u32,
    pub bit_depth_luma_minus8: u32,
    pub bit_depth_chroma_minus8: u32,
    pub width: u32,
    pub height: u32,
    pub separate_colour_plane: bool,
    pub log2_max_frame_num: u32,
    pub pic_order_cnt_type: u32,
    pub log2_max_poc_lsb: u32,
    pub frame_mbs_only: bool,
}

fn skip_scaling_list(r: &mut BitReader<'_>, size: usize) -> Result<(), MuxError> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..size {
        if next != 0 {
            let delta = r.se()?;
            next = (last + delta + 256) % 256;
        }
        last = if next == 0 { last } else { next };
    }
    Ok(())
}

/// Parse an H.264 SPS NAL unit (with its one-byte NAL header).
pub fn parse_h264_sps(nal: &[u8]) -> Result<H264Sps, MuxError> {
    if h264_nal_type(nal) != H264_NAL_SPS || nal.len() < 4 {
        return Err(MuxError::InvalidBitstream("not an H.264 SPS".into()));
    }
    let rbsp = unescape_rbsp(&nal[1..]);
    let mut r = BitReader::new(&rbsp);
    let profile_idc = r.bits(8)? as u8;
    let constraint_flags = r.bits(8)? as u8;
    let level_idc = r.bits(8)? as u8;
    let _sps_id = r.ue()?;
    let mut chroma_format_idc = 1;
    let mut bit_depth_luma_minus8 = 0;
    let mut bit_depth_chroma_minus8 = 0;
    let mut separate_colour_plane = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = r.ue()?;
        if chroma_format_idc == 3 {
            separate_colour_plane = r.u1()?;
        }
        bit_depth_luma_minus8 = r.ue()?;
        bit_depth_chroma_minus8 = r.ue()?;
        let _qpprime_y_zero_transform_bypass = r.u1()?;
        if r.u1()? {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if r.u1()? {
                    skip_scaling_list(&mut r, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let log2_max_frame_num = r.ue()? + 4;
    let pic_order_cnt_type = r.ue()?;
    let mut log2_max_poc_lsb = 0;
    match pic_order_cnt_type {
        0 => {
            log2_max_poc_lsb = r.ue()? + 4;
        }
        1 => {
            let _delta_pic_order_always_zero = r.u1()?;
            let _offset_for_non_ref_pic = r.se()?;
            let _offset_for_top_to_bottom_field = r.se()?;
            let n = r.ue()?;
            for _ in 0..n {
                let _ = r.se()?;
            }
        }
        _ => {}
    }
    let _max_num_ref_frames = r.ue()?;
    let _gaps_in_frame_num_allowed = r.u1()?;
    let width_mbs = r.ue()? + 1;
    let height_map_units = r.ue()? + 1;
    let frame_mbs_only = r.u1()?;
    if !frame_mbs_only {
        let _mb_adaptive_frame_field = r.u1()?;
    }
    let _direct_8x8_inference = r.u1()?;
    let (mut crop_l, mut crop_r, mut crop_t, mut crop_b) = (0, 0, 0, 0);
    if r.u1()? {
        crop_l = r.ue()?;
        crop_r = r.ue()?;
        crop_t = r.ue()?;
        crop_b = r.ue()?;
    }
    let frame_mbs_factor = if frame_mbs_only { 1 } else { 2 };
    let (crop_x, crop_y) = if chroma_format_idc == 0 || separate_colour_plane {
        (1, frame_mbs_factor)
    } else {
        let (sub_w, sub_h) = match chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            _ => (1, 1),
        };
        (sub_w, sub_h * frame_mbs_factor)
    };
    let full_w = width_mbs * 16;
    let full_h = height_map_units * 16 * frame_mbs_factor;
    let width = full_w
        .checked_sub(crop_x * (crop_l + crop_r))
        .ok_or_else(|| MuxError::InvalidBitstream("SPS cropping exceeds width".into()))?;
    let height = full_h
        .checked_sub(crop_y * (crop_t + crop_b))
        .ok_or_else(|| MuxError::InvalidBitstream("SPS cropping exceeds height".into()))?;
    Ok(H264Sps {
        profile_idc,
        constraint_flags,
        level_idc,
        chroma_format_idc,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        width,
        height,
        separate_colour_plane,
        log2_max_frame_num,
        pic_order_cnt_type,
        log2_max_poc_lsb,
        frame_mbs_only,
    })
}

/// `pic_order_cnt_lsb` of an H.264 slice NAL unit (only for `pic_order_cnt_type == 0`).
pub fn h264_slice_poc_lsb(nal: &[u8], sps: &H264Sps) -> Result<Option<u32>, MuxError> {
    let t = h264_nal_type(nal);
    if !(1..=5).contains(&t) || sps.pic_order_cnt_type != 0 || nal.len() < 2 {
        return Ok(None);
    }
    let rbsp = unescape_rbsp(&nal[1..nal.len().min(64)]);
    let mut r = BitReader::new(&rbsp);
    let _first_mb = r.ue()?;
    let _slice_type = r.ue()?;
    let _pps_id = r.ue()?;
    if sps.separate_colour_plane {
        r.skip(2)?;
    }
    r.skip(sps.log2_max_frame_num as usize)?;
    if !sps.frame_mbs_only && r.u1()? {
        let _bottom_field = r.u1()?;
    }
    if t == H264_NAL_IDR {
        let _idr_pic_id = r.ue()?;
    }
    Ok(Some(r.bits(sps.log2_max_poc_lsb)? as u32))
}

/// Whether a VCL NAL unit starts a new picture (first slice of the picture).
fn starts_picture(codec: VideoCodec, nal: &[u8]) -> Option<bool> {
    match codec {
        VideoCodec::H264 => {
            let t = h264_nal_type(nal);
            if (1..=5).contains(&t) {
                // first_mb_in_slice == 0 <=> ue(v) is the single bit '1'.
                Some(nal.get(1).is_some_and(|b| b & 0x80 != 0))
            } else {
                None
            }
        }
        VideoCodec::Hevc => {
            let t = hevc_nal_type(nal);
            if t < 32 {
                Some(nal.get(2).is_some_and(|b| b & 0x80 != 0))
            } else {
                None
            }
        }
        VideoCodec::Av1 => None,
    }
}

/// Whether a non-VCL NAL unit, appearing after a picture, begins the next access unit.
fn starts_access_unit(codec: VideoCodec, nal: &[u8]) -> bool {
    match codec {
        VideoCodec::H264 => matches!(h264_nal_type(nal), 6..=9 | 14..=18),
        VideoCodec::Hevc => matches!(hevc_nal_type(nal), 32..=36 | 39 | 41..=44 | 48..=55),
        VideoCodec::Av1 => false,
    }
}

/// Split an Annex-B elementary stream into access units (each re-emitted with 4-byte start
/// codes). Used by the dev-only synthetic source and by tests.
pub fn split_access_units(codec: VideoCodec, data: &[u8]) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut cur_has_vcl = false;
    for n in annex_b_nals(data) {
        let new_au = match starts_picture(codec, n) {
            Some(first) => first && cur_has_vcl,
            None => cur_has_vcl && starts_access_unit(codec, n),
        };
        if new_au {
            out.push(std::mem::take(&mut cur));
            cur_has_vcl = false;
        }
        if starts_picture(codec, n).is_some() {
            cur_has_vcl = true;
        }
        cur.extend_from_slice(&[0, 0, 0, 1]);
        cur.extend_from_slice(n);
    }
    if cur_has_vcl {
        out.push(cur);
    }
    out
}

/// Fields of an HEVC SPS needed for `hvcC`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HevcSps {
    pub general_profile_space: u8,
    pub general_tier_flag: bool,
    pub general_profile_idc: u8,
    pub general_profile_compatibility_flags: u32,
    /// 48 bits.
    pub general_constraint_indicator_flags: u64,
    pub general_level_idc: u8,
    pub max_sub_layers: u8,
    pub temporal_id_nesting: bool,
    pub chroma_format_idc: u32,
    pub bit_depth_luma_minus8: u32,
    pub bit_depth_chroma_minus8: u32,
    pub width: u32,
    pub height: u32,
}

/// Parse an HEVC SPS NAL unit (with its two-byte NAL header).
pub fn parse_hevc_sps(nal: &[u8]) -> Result<HevcSps, MuxError> {
    if hevc_nal_type(nal) != HEVC_NAL_SPS || nal.len() < 4 {
        return Err(MuxError::InvalidBitstream("not an HEVC SPS".into()));
    }
    let rbsp = unescape_rbsp(&nal[2..]);
    let mut r = BitReader::new(&rbsp);
    let _vps_id = r.bits(4)?;
    let max_sub_layers_minus1 = r.bits(3)? as u8;
    let temporal_id_nesting = r.u1()?;
    // profile_tier_level(1, max_sub_layers_minus1)
    let general_profile_space = r.bits(2)? as u8;
    let general_tier_flag = r.u1()?;
    let general_profile_idc = r.bits(5)? as u8;
    let general_profile_compatibility_flags = r.bits(32)? as u32;
    let general_constraint_indicator_flags = r.bits(48)?;
    let general_level_idc = r.bits(8)? as u8;
    let mut sub_profile = [false; 8];
    let mut sub_level = [false; 8];
    for i in 0..usize::from(max_sub_layers_minus1) {
        sub_profile[i] = r.u1()?;
        sub_level[i] = r.u1()?;
    }
    if max_sub_layers_minus1 > 0 {
        for _ in max_sub_layers_minus1..8 {
            r.skip(2)?;
        }
    }
    for i in 0..usize::from(max_sub_layers_minus1) {
        if sub_profile[i] {
            r.skip(88)?;
        }
        if sub_level[i] {
            r.skip(8)?;
        }
    }
    let _sps_id = r.ue()?;
    let chroma_format_idc = r.ue()?;
    if chroma_format_idc == 3 {
        let _separate_colour_plane = r.u1()?;
    }
    let pic_w = r.ue()?;
    let pic_h = r.ue()?;
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if r.u1()? {
        cl = r.ue()?;
        cr = r.ue()?;
        ct = r.ue()?;
        cb = r.ue()?;
    }
    let (sub_w, sub_h) = match chroma_format_idc {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let bit_depth_luma_minus8 = r.ue()?;
    let bit_depth_chroma_minus8 = r.ue()?;
    let width = pic_w
        .checked_sub(sub_w * (cl + cr))
        .ok_or_else(|| MuxError::InvalidBitstream("SPS conformance window".into()))?;
    let height = pic_h
        .checked_sub(sub_h * (ct + cb))
        .ok_or_else(|| MuxError::InvalidBitstream("SPS conformance window".into()))?;
    Ok(HevcSps {
        general_profile_space,
        general_tier_flag,
        general_profile_idc,
        general_profile_compatibility_flags,
        general_constraint_indicator_flags,
        general_level_idc,
        max_sub_layers: max_sub_layers_minus1 + 1,
        temporal_id_nesting,
        chroma_format_idc,
        bit_depth_luma_minus8,
        bit_depth_chroma_minus8,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_nals_with_3_and_4_byte_start_codes() {
        let data = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 0, 1, 0x65, 4, 5, 6,
        ];
        let nals: Vec<&[u8]> = annex_b_nals(&data).collect();
        assert_eq!(nals, vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4, 5, 6]]);
        assert!(is_keyframe(VideoCodec::H264, &data));
        assert!(is_annex_b(&data));
        assert_eq!(annex_b_nals(&[1, 2, 3]).count(), 0);
        assert_eq!(annex_b_nals(&[]).count(), 0);
    }

    #[test]
    fn unescapes_emulation_prevention() {
        assert_eq!(unescape_rbsp(&[0, 0, 3, 1, 0, 0, 3]), vec![0, 0, 1, 0, 0]);
    }

    #[test]
    fn exp_golomb() {
        // 1 | 010 | 011 | 00100 => ue 0, 1, 2, 3
        let data = [0b1010_0110, 0b0100_0000];
        let mut r = BitReader::new(&data);
        assert_eq!(r.ue().unwrap(), 0);
        assert_eq!(r.ue().unwrap(), 1);
        assert_eq!(r.ue().unwrap(), 2);
        assert_eq!(r.ue().unwrap(), 3);
        let data = [0b0100_1100];
        let mut r = BitReader::new(&data);
        assert_eq!(r.se().unwrap(), 1);
        assert_eq!(r.se().unwrap(), -1);
    }

    #[test]
    fn parses_known_h264_sps() {
        // x264 High profile 1920x1080 SPS (crop bottom 8).
        let sps = [
            0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27, 0xe5, 0xc0, 0x44, 0x00,
            0x00, 0x03, 0x00, 0x04, 0x00, 0x00, 0x03, 0x00, 0xf0, 0x3c, 0x60, 0xc6, 0x58,
        ];
        let s = parse_h264_sps(&sps).unwrap();
        assert_eq!(s.profile_idc, 100);
        assert_eq!(s.level_idc, 40);
        assert_eq!((s.width, s.height), (1920, 1080));
        assert_eq!(s.chroma_format_idc, 1);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_h264_sps(&[0x67]).is_err());
        assert!(parse_h264_sps(&[0x68, 1, 2, 3]).is_err());
        assert!(parse_hevc_sps(&[0x42, 0x01, 0xff]).is_err());
        assert!(parse_h264_sps(&[0x67, 0x64, 0, 0x28]).is_err());
    }
}
