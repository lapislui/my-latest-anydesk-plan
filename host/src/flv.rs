//! Reads ffmpeg's FLV output and turns each video tag into one Annex-B H.264 frame.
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

/// One complete encoded frame, ready to hand to a decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    /// Annex-B bytes (start-code separated NAL units). Keyframes start with SPS + PPS.
    pub data: Vec<u8>,
    pub keyframe: bool,
}

pub struct FlvReader<R: Read> {
    inner: R,
    /// SPS and PPS in Annex-B form, taken from the AVC sequence header.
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
            let codec = body[0] & 0x0f;
            if codec != CODEC_AVC {
                return Err(io::Error::new(io::ErrorKind::InvalidData, format!("unexpected FLV video codec id {codec}, expected H.264 (7)")));
            }
            let keyframe = (body[0] >> 4) == 1;
            let payload = &body[5..];
            match body[1] {
                AVC_SEQUENCE_HEADER => self.read_sequence_header(payload)?,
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
