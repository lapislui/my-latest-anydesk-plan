//! Reads ffmpeg's FLV output and turns each video tag into one Annex-B frame (H.264, or H.265
//! in "enhanced FLV" form: ExHeader bit + FourCC 'hvc1', which ffmpeg 6.1+ writes for HEVC).
//!
//! Why FLV: every tag carries its exact size, so we know a frame is complete the moment its
//! tag is read. Raw `.h264` output has no frame boundaries, so we would have to wait for the
//! next frame to start, adding a whole frame (16.7 ms at 60 fps) of latency.

use std::io::{self, Read};

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const TAG_VIDEO: u8 = 9;
const CODEC_AVC: u8 = 7;
const AVC_SEQUENCE_HEADER: u8 = 0;
const AVC_NALU: u8 = 1;
/// Pre-2023 ffmpeg builds tagged HEVC with this non-standard codec id and AVC-style packets.
const CODEC_HEVC_LEGACY: u8 = 12;
// Enhanced FLV packet types.
const EX_SEQUENCE_START: u8 = 0;
const EX_CODED_FRAMES: u8 = 1;
const EX_CODED_FRAMES_X: u8 = 3;

/// One complete encoded frame, ready to hand to a decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Annex-B bytes (start-code separated NAL units). Keyframes start with SPS + PPS.
    pub data: Vec<u8>,
    pub keyframe: bool,
}

pub struct FlvReader<R: Read> {
    inner: R,
    /// Parameter sets in Annex-B form (SPS + PPS, or VPS + SPS + PPS for HEVC).
    params: Vec<u8>,
    nal_len_size: usize,
}

impl<R: Read> FlvReader<R> {
    /// Reads and checks the 9-byte FLV header plus the first PreviousTagSize field.
    pub fn new(mut inner: R) -> io::Result<Self> {
        let mut header = [0u8; 9];
        inner.read_exact(&mut header)?;
        if &header[0..3] != b"FLV" {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "ffmpeg output is not FLV"));
        }
        let data_offset = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) as usize;
        if data_offset > 9 {
            skip(&mut inner, data_offset - 9)?;
        }
        skip(&mut inner, 4)?; // PreviousTagSize0
        Ok(FlvReader { inner, params: Vec::new(), nal_len_size: 4 })
    }

    /// Returns the next video frame, or `Ok(None)` at a clean end of stream.
    pub fn next_frame(&mut self) -> io::Result<Option<EncodedFrame>> {
        loop {
            let mut tag = [0u8; 11];
            if !read_exact_or_eof(&mut self.inner, &mut tag)? {
                return Ok(None);
            }
            let tag_type = tag[0] & 0x1f;
            let size = u32::from_be_bytes([0, tag[1], tag[2], tag[3]]) as usize;
            let mut body = vec![0u8; size];
            self.inner.read_exact(&mut body)?;
            skip(&mut self.inner, 4)?; // PreviousTagSize

            if tag_type != TAG_VIDEO || body.len() < 5 {
                continue; // script/metadata or audio tags
            }
            if body[0] & 0x80 != 0 {
                // Enhanced FLV: [ExHeader|frameType(3)|packetType(4)] [FourCC] [...]
                let keyframe = (body[0] >> 4) & 0x07 == 1;
                let packet = body[0] & 0x0f;
                if &body[1..5] != b"hvc1" {
                    let cc = String::from_utf8_lossy(&body[1..5]).into_owned();
                    return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected FLV video codec '{cc}'")));
                }
                match packet {
                    EX_SEQUENCE_START => self.read_hevc_record(&body[5..])?,
                    EX_CODED_FRAMES | EX_CODED_FRAMES_X => {
                        let skip_cts = if packet == EX_CODED_FRAMES { 3 } else { 0 };
                        let data = body.get(5 + skip_cts..).unwrap_or(&[]);
                        let frame = self.to_annex_b(data, keyframe)?;
                        if !frame.data.is_empty() {
                            return Ok(Some(frame));
                        }
                    }
                    _ => {} // sequence end, metadata
                }
                continue;
            }
            let codec = body[0] & 0x0f;
            if codec != CODEC_AVC && codec != CODEC_HEVC_LEGACY {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected FLV video codec id {codec}, expected H.264 (7) or H.265")));
            }
            let keyframe = (body[0] >> 4) == 1;
            let payload = &body[5..];
            match body[1] {
                AVC_SEQUENCE_HEADER if codec == CODEC_AVC => self.read_sequence_header(payload)?,
                AVC_SEQUENCE_HEADER => self.read_hevc_record(payload)?,
                AVC_NALU => {
                    let frame = self.to_annex_b(payload, keyframe)?;
                    if !frame.data.is_empty() {
                        return Ok(Some(frame));
                    }
                }
                _ => {} // end of sequence
            }
        }
    }

    /// Parses an HEVCDecoderConfigurationRecord into Annex-B VPS + SPS + PPS (+ SEI).
    fn read_hevc_record(&mut self, rec: &[u8]) -> io::Result<()> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "truncated HEVC sequence header");
        if rec.len() < 23 {
            return Err(bad());
        }
        self.nal_len_size = ((rec[21] & 0x03) + 1) as usize;
        let arrays = rec[22];
        let mut pos = 23;
        let mut params = Vec::new();
        for _ in 0..arrays {
            pos += 1; // array_completeness + NAL unit type
            let n = rec.get(pos..pos + 2).ok_or_else(bad)?;
            let count = u16::from_be_bytes([n[0], n[1]]);
            pos += 2;
            for _ in 0..count {
                let l = rec.get(pos..pos + 2).ok_or_else(bad)?;
                let len = u16::from_be_bytes([l[0], l[1]]) as usize;
                pos += 2;
                let nal = rec.get(pos..pos + len).ok_or_else(bad)?;
                params.extend_from_slice(&START_CODE);
                params.extend_from_slice(nal);
                pos += len;
            }
        }
        self.params = params;
        Ok(())
    }

    /// Parses an AVCDecoderConfigurationRecord into Annex-B SPS + PPS.
    fn read_sequence_header(&mut self, rec: &[u8]) -> io::Result<()> {
        let bad = || io::Error::new(io::ErrorKind::InvalidData, "truncated AVC sequence header");
        if rec.len() < 7 {
            return Err(bad());
        }
        self.nal_len_size = ((rec[4] & 0x03) + 1) as usize;
        let mut params = Vec::new();
        let mut pos = 5;
        for set in 0..2 {
            // set 0 = SPS list (count in low 5 bits), set 1 = PPS list (full byte count)
            let count_byte = *rec.get(pos).ok_or_else(bad)?;
            let count = if set == 0 { count_byte & 0x1f } else { count_byte };
            pos += 1;
            for _ in 0..count {
                let len_bytes = rec.get(pos..pos + 2).ok_or_else(bad)?;
                let len = u16::from_be_bytes([len_bytes[0], len_bytes[1]]) as usize;
                pos += 2;
                let nal = rec.get(pos..pos + len).ok_or_else(bad)?;
                params.extend_from_slice(&START_CODE);
                params.extend_from_slice(nal);
                pos += len;
            }
        }
        self.params = params;
        Ok(())
    }

    /// Converts length-prefixed NAL units to Annex-B, adding SPS + PPS in front of keyframes
    /// so a phone that joins mid-stream can start decoding at any keyframe.
    fn to_annex_b(&self, mut data: &[u8], keyframe: bool) -> io::Result<EncodedFrame> {
        let mut out = Vec::with_capacity(data.len() + self.params.len() + 16);
        if keyframe {
            out.extend_from_slice(&self.params);
        }
        let n = self.nal_len_size;
        while !data.is_empty() {
            if data.len() < n {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated NAL length"));
            }
            let mut len = 0usize;
            for b in &data[..n] {
                len = (len << 8) | *b as usize;
            }
            data = &data[n..];
            if data.len() < len {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "truncated NAL unit"));
            }
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(&data[..len]);
            data = &data[len..];
        }
        Ok(EncodedFrame { data: out, keyframe })
    }
}

fn skip<R: Read>(r: &mut R, n: usize) -> io::Result<()> {
    let copied = io::copy(&mut r.take(n as u64), &mut io::sink())?;
    if copied as usize != n {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stream ended mid-tag"));
    }
    Ok(())
}

/// Like `read_exact`, but a clean EOF before the first byte returns `Ok(false)`.
fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stream ended mid-tag")),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(tag_type: u8, body: &[u8]) -> Vec<u8> {
        let mut t = vec![tag_type];
        let len = body.len() as u32;
        t.extend_from_slice(&len.to_be_bytes()[1..]);
        t.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0]); // timestamp + ext + stream id
        t.extend_from_slice(body);
        t.extend_from_slice(&(11 + len).to_be_bytes());
        t
    }

    fn sample_stream() -> Vec<u8> {
        let mut s = b"FLV\x01\x01\x00\x00\x00\x09".to_vec();
        s.extend_from_slice(&[0, 0, 0, 0]);
        s.extend(tag(18, b"metadata"));
        // sequence header: version 1, profile, compat, level, 0xFF (4-byte lengths), 1 SPS, 1 PPS
        let seq = vec![0x17, 0, 0, 0, 0, 1, 0x64, 0, 0x28, 0xff, 0xe1, 0, 3, 0x67, 0xaa, 0xbb, 1, 0, 2, 0x68, 0xcc];
        s.extend(tag(9, &seq));
        // keyframe with one IDR NAL of 3 bytes
        s.extend(tag(9, &[0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 1, 2]));
        // inter frame with two NALs
        s.extend(tag(9, &[0x27, 1, 0, 0, 0, 0, 0, 0, 2, 0x41, 9, 0, 0, 0, 1, 0x06]));
        s
    }

    #[test]
    fn parses_keyframe_with_params_and_inter_frame() {
        let stream = sample_stream();
        let mut r = FlvReader::new(&stream[..]).unwrap();
        let key = r.next_frame().unwrap().unwrap();
        assert!(key.keyframe);
        assert_eq!(key.data, vec![0, 0, 0, 1, 0x67, 0xaa, 0xbb, 0, 0, 0, 1, 0x68, 0xcc, 0, 0, 0, 1, 0x65, 1, 2]);
        let p = r.next_frame().unwrap().unwrap();
        assert!(!p.keyframe);
        assert_eq!(p.data, vec![0, 0, 0, 1, 0x41, 9, 0, 0, 0, 1, 0x06]);
        assert!(r.next_frame().unwrap().is_none());
    }

    #[test]
    fn parses_enhanced_flv_hevc() {
        let mut s = b"FLV\x01\x01\x00\x00\x00\x09".to_vec();
        s.extend_from_slice(&[0, 0, 0, 0]);
        // HEVCDecoderConfigurationRecord: 21 bytes of profile data, lengthSizeMinusOne = 3,
        // then 2 arrays: VPS (type 32) with one 2-byte NAL, SPS (33) with one 1-byte NAL.
        let mut rec = vec![1u8; 21];
        rec.push(0xf3);
        rec.push(2);
        rec.extend([0x20, 0, 1, 0, 2, 0x40, 0x01]);
        rec.extend([0x21, 0, 1, 0, 1, 0x42]);
        let mut seq = vec![0x90];
        seq.extend(b"hvc1");
        seq.extend(&rec);
        s.extend(tag(9, &seq));
        let mut key = vec![0x93];
        key.extend(b"hvc1");
        key.extend([0, 0, 0, 2, 0x26, 0x01]);
        s.extend(tag(9, &key));
        let mut inter = vec![0xa1];
        inter.extend(b"hvc1");
        inter.extend([0, 0, 0]); // composition time
        inter.extend([0, 0, 0, 1, 0x02]);
        s.extend(tag(9, &inter));
        let mut r = FlvReader::new(&s[..]).unwrap();
        let k = r.next_frame().unwrap().unwrap();
        assert!(k.keyframe);
        assert_eq!(k.data, vec![0, 0, 0, 1, 0x40, 0x01, 0, 0, 0, 1, 0x42, 0, 0, 0, 1, 0x26, 0x01]);
        let p = r.next_frame().unwrap().unwrap();
        assert!(!p.keyframe);
        assert_eq!(p.data, vec![0, 0, 0, 1, 0x02]);
    }

    #[test]
    fn rejects_non_flv() {
        assert!(FlvReader::new(&b"NOTFLV123\0\0\0\0"[..]).is_err());
    }

    #[test]
    fn truncated_tag_is_error() {
        let mut s = sample_stream();
        s.truncate(s.len() - 6);
        let mut r = FlvReader::new(&s[..]).unwrap();
        r.next_frame().unwrap();
        assert!(r.next_frame().is_err());
    }
}
