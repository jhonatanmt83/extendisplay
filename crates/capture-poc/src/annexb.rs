//! Converts H.264 from the length-prefixed layout VideoToolbox produces to
//! Annex B, the start-code layout that decoders read from a plain stream.

const START_CODE: [u8; 4] = [0, 0, 0, 1];

#[derive(Debug, PartialEq)]
pub struct Truncated;

pub fn push_nal(out: &mut Vec<u8>, nal: &[u8]) {
    out.extend_from_slice(&START_CODE);
    out.extend_from_slice(nal);
}

/// Appends every NAL unit in `data`, where each one is preceded by its length
/// as a 4-byte big-endian integer.
pub fn push_length_prefixed(out: &mut Vec<u8>, data: &[u8]) -> Result<(), Truncated> {
    for nal in split(data)? {
        push_nal(out, nal);
    }
    Ok(())
}

/// Whether the frame can be decoded without any earlier frame.
pub fn is_keyframe(data: &[u8]) -> Result<bool, Truncated> {
    const IDR: u8 = 5;
    Ok(split(data)?
        .iter()
        .any(|nal| nal.first().is_some_and(|header| header & 0x1f == IDR)))
}

fn split(mut data: &[u8]) -> Result<Vec<&[u8]>, Truncated> {
    let mut nals = Vec::new();
    while !data.is_empty() {
        let (length, rest) = data.split_first_chunk::<4>().ok_or(Truncated)?;
        let (nal, rest) = rest
            .split_at_checked(u32::from_be_bytes(*length) as usize)
            .ok_or(Truncated)?;
        nals.push(nal);
        data = rest;
    }
    Ok(nals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_each_length_with_a_start_code() {
        let mut out = vec![9];
        let data = [0, 0, 0, 2, 0x65, 1, 0, 0, 0, 1, 0x41];
        assert_eq!(push_length_prefixed(&mut out, &data), Ok(()));
        assert_eq!(out, [9, 0, 0, 0, 1, 0x65, 1, 0, 0, 0, 1, 0x41]);
    }

    #[test]
    fn finds_keyframes() {
        assert_eq!(is_keyframe(&[0, 0, 0, 1, 0x06, 0, 0, 0, 1, 0x65]), Ok(true));
        assert_eq!(is_keyframe(&[0, 0, 0, 1, 0x41]), Ok(false));
    }

    #[test]
    fn rejects_truncated_data() {
        for data in [&[0, 0, 0][..], &[0, 0, 0, 5, 0x65]] {
            assert_eq!(push_length_prefixed(&mut Vec::new(), data), Err(Truncated));
        }
    }
}
