//! AAC AudioSpecificConfig helpers and ADTS parsing (ADTS is only used to prepare test
//! fixtures and by dev tooling; the recorder receives raw access units).

use super::MuxError;

const SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

/// Decoded fields of an AudioSpecificConfig.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioSpecificConfig {
    pub object_type: u8,
    pub sample_rate: u32,
    pub channel_config: u8,
}

/// Parse the leading fields of an AudioSpecificConfig (ISO/IEC 14496-3 §1.6.2.1).
pub fn parse_asc(asc: &[u8]) -> Result<AudioSpecificConfig, MuxError> {
    let mut r = super::nal::BitReader::new(asc);
    let err = |_| MuxError::InvalidAudioConfig("AudioSpecificConfig truncated".into());
    let mut object_type = r.bits(5).map_err(err)? as u8;
    if object_type == 31 {
        object_type = 32 + r.bits(6).map_err(err)? as u8;
    }
    let idx = r.bits(4).map_err(err)? as usize;
    let sample_rate = if idx == 0xf {
        r.bits(24).map_err(err)? as u32
    } else {
        *SAMPLE_RATES.get(idx).ok_or_else(|| {
            MuxError::InvalidAudioConfig(format!("reserved sampling frequency index {idx}"))
        })?
    };
    let channel_config = r.bits(4).map_err(err)? as u8;
    Ok(AudioSpecificConfig {
        object_type,
        sample_rate,
        channel_config,
    })
}

/// Build a 2-byte (or 5-byte for non-standard rates) AAC-LC AudioSpecificConfig.
pub fn aac_lc_asc(sample_rate: u32, channels: u16) -> Vec<u8> {
    let ch = u64::from(channels.min(7));
    let mut bits: Vec<(u64, u32)> = vec![(2, 5)];
    match SAMPLE_RATES.iter().position(|&r| r == sample_rate) {
        Some(i) => bits.push((i as u64, 4)),
        None => {
            bits.push((0xf, 4));
            bits.push((u64::from(sample_rate), 24));
        }
    }
    bits.push((ch, 4));
    bits.push((0, 3)); // frameLengthFlag, dependsOnCoreCoder, extensionFlag
    let mut out = Vec::new();
    let (mut acc, mut n) = (0u64, 0u32);
    for (v, w) in bits {
        acc = (acc << w) | v;
        n += w;
        while n >= 8 {
            out.push((acc >> (n - 8)) as u8);
            n -= 8;
        }
    }
    if n > 0 {
        out.push((acc << (8 - n)) as u8);
    }
    out
}

/// One frame of an ADTS stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdtsFrame<'a> {
    pub object_type: u8,
    pub sample_rate: u32,
    pub channel_config: u8,
    /// Raw access unit (header and CRC removed).
    pub payload: &'a [u8],
}

/// Split an ADTS stream into raw access units.
pub fn parse_adts(mut data: &[u8]) -> Result<Vec<AdtsFrame<'_>>, MuxError> {
    let mut out = Vec::new();
    while !data.is_empty() {
        if data.len() < 7 || data[0] != 0xff || data[1] & 0xf6 != 0xf0 {
            return Err(MuxError::InvalidAudioConfig("bad ADTS sync word".into()));
        }
        let protection_absent = data[1] & 1 == 1;
        let object_type = ((data[2] >> 6) & 0x3) + 1;
        let idx = ((data[2] >> 2) & 0xf) as usize;
        let sample_rate = *SAMPLE_RATES
            .get(idx)
            .ok_or_else(|| MuxError::InvalidAudioConfig("bad ADTS sample rate".into()))?;
        let channel_config = ((data[2] & 1) << 2) | (data[3] >> 6);
        let frame_len = (usize::from(data[3] & 0x3) << 11)
            | (usize::from(data[4]) << 3)
            | (usize::from(data[5]) >> 5);
        let header = if protection_absent { 7 } else { 9 };
        if frame_len < header || frame_len > data.len() {
            return Err(MuxError::InvalidAudioConfig("bad ADTS frame length".into()));
        }
        if data[6] & 0x3 != 0 {
            return Err(MuxError::InvalidAudioConfig(
                "multi-block ADTS frames are not supported".into(),
            ));
        }
        out.push(AdtsFrame {
            object_type,
            sample_rate,
            channel_config,
            payload: &data[header..frame_len],
        });
        data = &data[frame_len..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asc_round_trip() {
        let asc = aac_lc_asc(48_000, 2);
        assert_eq!(asc, vec![0x11, 0x90]);
        let p = parse_asc(&asc).unwrap();
        assert_eq!(
            (p.object_type, p.sample_rate, p.channel_config),
            (2, 48_000, 2)
        );
        let asc = aac_lc_asc(44_100, 1);
        assert_eq!(asc, vec![0x12, 0x08]);
        let odd = aac_lc_asc(50_000, 2);
        let p = parse_asc(&odd).unwrap();
        assert_eq!(p.sample_rate, 50_000);
        assert!(parse_asc(&[]).is_err());
    }

    #[test]
    fn adts_rejects_garbage() {
        assert!(parse_adts(&[0xff, 0xf1, 0, 0]).is_err());
        assert!(parse_adts(&[0, 1, 2, 3, 4, 5, 6, 7]).is_err());
        assert!(parse_adts(&[]).unwrap().is_empty());
    }
}
