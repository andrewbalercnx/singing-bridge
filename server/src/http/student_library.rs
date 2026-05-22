// File: server/src/http/student_library.rs
// Purpose: Student personal library endpoints — upload, list, delete, media token.
// Role: POST /api/student/library/upload, GET/DELETE /api/student/library/own/:id,
//       GET /api/student/library/own/:id/token, GET /api/student/library/shared,
//       GET /api/student/library/shared/:accompaniment_id/token
// Exports: routes, detect_audio_magic, parse_wav_duration, parse_mp3_duration, STUDENT_UPLOAD_MAX_BYTES
// Depends: axum, sqlx, AppState, MediaTokenStore, student auth
// Last updated: Sprint 34 (2026-05-22) -- TDD red phase: stubs only, no routes yet

pub(crate) const STUDENT_UPLOAD_MAX_BYTES: usize = 100 * 1024 * 1024;

/// Detect audio magic bytes. Returns `Some("audio/wav")` or `Some("audio/mpeg")`.
/// Returns `None` for any other content (PDF, MIDI, MP4, etc.).
/// Content-Type header is ignored — magic bytes are the sole arbiter.
pub(crate) fn detect_audio_magic(_buf: &[u8]) -> Option<&'static str> {
    todo!("not yet implemented")
}

/// Parse WAV PCM duration from a 44-byte header.
/// Reads byte_rate at [28..32], verifies b"data" at [36..40], reads data_size at [40..44].
/// Returns Some(data_size / byte_rate) if all checks pass, else None.
pub(crate) fn parse_wav_duration(_header_bytes: &[u8]) -> Option<i32> {
    todo!("not yet implemented")
}

/// Parse MP3 duration from the full upload body.
/// Scans for TLEN ID3v2 frame (ms → s); if absent, estimates from first audio frame bitrate.
/// Returns None on any parse failure.
pub(crate) fn parse_mp3_duration(_buf: &[u8]) -> Option<i32> {
    todo!("not yet implemented")
}

#[cfg(test)]
mod tests {
    use super::*;

    // -------------------------------------------------------------------------
    // detect_audio_magic unit tests
    // -------------------------------------------------------------------------

    #[test]
    fn test_detect_magic_wav_riff_wave() {
        let mut buf = vec![0u8; 16];
        buf[0..4].copy_from_slice(b"RIFF");
        buf[4..8].copy_from_slice(&100u32.to_le_bytes());
        buf[8..12].copy_from_slice(b"WAVE");
        assert_eq!(detect_audio_magic(&buf), Some("audio/wav"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_fb() {
        let buf = &[0xFF, 0xFB, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_f3() {
        let buf = &[0xFF, 0xF3, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_sync_ff_f2() {
        let buf = &[0xFF, 0xF2, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_audio_magic(buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_mp3_id3_tag() {
        let mut buf = vec![0u8; 16];
        buf[0..3].copy_from_slice(b"ID3");
        buf[3] = 0x03;
        assert_eq!(detect_audio_magic(&buf), Some("audio/mpeg"));
    }

    #[test]
    fn test_detect_magic_riff_non_wave_returns_none() {
        // RIFF container but not WAV (AVI)
        let mut buf = vec![0u8; 12];
        buf[0..4].copy_from_slice(b"RIFF");
        buf[8..12].copy_from_slice(b"AVI ");
        assert_eq!(detect_audio_magic(&buf), None);
    }

    #[test]
    fn test_detect_magic_pdf_returns_none() {
        let buf = b"%PDF-1.4 test content";
        assert_eq!(detect_audio_magic(buf), None);
    }

    #[test]
    fn test_detect_magic_empty_returns_none() {
        assert_eq!(detect_audio_magic(&[]), None);
    }

    #[test]
    fn test_detect_magic_riff_too_short_returns_none() {
        // Only "RIFF" without the WAVE identifier
        assert_eq!(detect_audio_magic(b"RIFF"), None);
    }

    // -------------------------------------------------------------------------
    // parse_wav_duration unit tests
    // -------------------------------------------------------------------------

    fn make_wav_header(byte_rate: u32, data_size: u32) -> Vec<u8> {
        let mut h = vec![0u8; 44];
        h[0..4].copy_from_slice(b"RIFF");
        let file_size = 36u32 + data_size;
        h[4..8].copy_from_slice(&file_size.to_le_bytes());
        h[8..12].copy_from_slice(b"WAVE");
        h[12..16].copy_from_slice(b"fmt ");
        h[16..20].copy_from_slice(&16u32.to_le_bytes());
        h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
        h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
        h[24..28].copy_from_slice(&44100u32.to_le_bytes());
        h[28..32].copy_from_slice(&byte_rate.to_le_bytes());
        h[32..34].copy_from_slice(&2u16.to_le_bytes());
        h[34..36].copy_from_slice(&16u16.to_le_bytes());
        h[36..40].copy_from_slice(b"data");
        h[40..44].copy_from_slice(&data_size.to_le_bytes());
        h
    }

    #[test]
    fn test_parse_wav_duration_standard_pcm() {
        // 10 seconds at 44100 bytes/sec = 441000 bytes of data
        let byte_rate = 44100u32;
        let data_size = 441000u32;
        let header = make_wav_header(byte_rate, data_size);
        assert_eq!(parse_wav_duration(&header), Some(10));
    }

    #[test]
    fn test_parse_wav_duration_byte_rate_zero_returns_none() {
        let header = make_wav_header(0, 44100);
        assert_eq!(parse_wav_duration(&header), None);
    }

    #[test]
    fn test_parse_wav_duration_header_too_short_returns_none() {
        let short = vec![0u8; 20]; // less than 44 bytes
        assert_eq!(parse_wav_duration(&short), None);
    }

    #[test]
    fn test_parse_wav_duration_extra_chunk_before_data_returns_none() {
        // bytes [36..40] = b"LIST" instead of b"data"
        let mut header = make_wav_header(44100, 441000);
        header[36..40].copy_from_slice(b"LIST");
        assert_eq!(parse_wav_duration(&header), None);
    }

    // -------------------------------------------------------------------------
    // parse_mp3_duration unit tests
    // -------------------------------------------------------------------------

    fn make_id3v2_with_tlen(duration_ms: u32) -> Vec<u8> {
        // Build minimal ID3v2.3 tag with a single TLEN frame
        let tlen_str = duration_ms.to_string();
        // Frame: 4-byte ID + 4-byte size (BE u32) + 2-byte flags + 1-byte encoding + data
        let frame_data: Vec<u8> = std::iter::once(0u8) // encoding: Latin-1
            .chain(tlen_str.bytes())
            .collect();
        let frame_size = frame_data.len() as u32;
        let frame_total = 4 + 4 + 2 + frame_data.len(); // ID + size + flags + data

        // ID3v2 tag size is syncsafe: 4 bytes, 7 bits each
        let tag_content_size = frame_total;
        let syncsafe = |n: usize| -> [u8; 4] {
            [
                ((n >> 21) & 0x7F) as u8,
                ((n >> 14) & 0x7F) as u8,
                ((n >> 7) & 0x7F) as u8,
                (n & 0x7F) as u8,
            ]
        };

        let mut buf = Vec::new();
        buf.extend_from_slice(b"ID3");
        buf.push(0x03); // version 2.3
        buf.push(0x00); // revision
        buf.push(0x00); // flags
        buf.extend_from_slice(&syncsafe(tag_content_size));
        // TLEN frame
        buf.extend_from_slice(b"TLEN");
        buf.extend_from_slice(&frame_size.to_be_bytes());
        buf.push(0x00); // flags high
        buf.push(0x00); // flags low
        buf.extend_from_slice(&frame_data);
        buf
    }

    #[test]
    fn test_parse_mp3_duration_tlen_frame_success() {
        // 30 seconds = 30000 ms
        let buf = make_id3v2_with_tlen(30_000);
        assert_eq!(parse_mp3_duration(&buf), Some(30));
    }

    #[test]
    fn test_parse_mp3_duration_fallback_from_bitrate() {
        // No ID3 tag; plain MP3 frame header: FF FB 90 00
        // 0xFB = MPEG1 Layer3; 0x90 => bitrate index 9 = 128kbps
        // buf.len() * 8 / 128000 should give approximate seconds
        let frame_bytes: u32 = 128_000; // 1 second at 128kbps
        let mut buf = vec![0u8; frame_bytes as usize];
        buf[0] = 0xFF;
        buf[1] = 0xFB;
        buf[2] = 0x90; // bitrate index 9 = 128kbps, 44100Hz
        buf[3] = 0x00;
        let result = parse_mp3_duration(&buf);
        assert!(result.is_some(), "should return Some duration from bitrate fallback");
    }

    #[test]
    fn test_parse_mp3_duration_parse_failure_returns_none() {
        let buf = b"\x00\x00\x00\x00garbage bytes"; // not a valid MP3
        assert_eq!(parse_mp3_duration(buf), None);
    }
}
