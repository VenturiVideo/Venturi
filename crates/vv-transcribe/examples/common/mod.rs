/// The payload of the `data` chunk, walking the RIFF chunks.
pub fn wav_data(bytes: &[u8]) -> Result<&[u8], String> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".into());
    }
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = at + 8..(at + 8 + len).min(bytes.len());
        if &bytes[at..at + 4] == b"data" {
            return Ok(&bytes[body]);
        }
        at = body.end + (len & 1);
    }
    Err("the WAV file has no data chunk".into())
}
