//! Changes the parameters of the stream so GStreamer returns each frame at once.
//!
//! Its decoder keeps the newest frame until the next one arrives when the memory for
//! references is full (`gst_h264_dpb_needs_bump` in 1.24), which is always the case with
//! the encoder of the Mac. Asking for one more place than the references need avoids it.

const START: [u8; 3] = [0, 0, 1];
const SEQUENCE_PARAMETERS: u8 = 7;
/// Profiles with the fields of High. The others are not used by the host.
const HIGH: u32 = 100;
/// The standard allows no more.
const MAX_FRAMES: u32 = 16;

/// Leaves the frame as it is if it has no parameters or if they are not the expected ones.
pub fn add_room(frame: Vec<u8>) -> Vec<u8> {
    let Some(start) = find(&frame, 0, |unit| {
        unit.first()
            .is_some_and(|b| b & 0x1f == SEQUENCE_PARAMETERS)
    }) else {
        return frame;
    };
    let end = find(&frame, start, |_| true).map_or(frame.len(), |next| {
        // A start code can have one zero more.
        let end = next - START.len();
        if frame[end - 1] == 0 { end - 1 } else { end }
    });
    match rewrite(&unescape(&frame[start..end])) {
        Some(unit) => [&frame[..start], &escape(&unit), &frame[end..]].concat(),
        None => frame,
    }
}

/// Where the first unit that `wanted` accepts begins, after its start code.
fn find(data: &[u8], from: usize, wanted: impl Fn(&[u8]) -> bool) -> Option<usize> {
    (from..data.len().saturating_sub(START.len()))
        .filter(|&at| data[at..].starts_with(&START))
        .map(|at| at + START.len())
        .find(|&at| wanted(&data[at..]))
}

fn rewrite(unit: &[u8]) -> Option<Vec<u8>> {
    let bits: Vec<bool> = unit
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
        .collect();
    let (at, references, frames) = frames_field(&bits)?;
    if frames > references || references >= MAX_FRAMES {
        return None;
    }
    let mut bits = bits[..at].to_vec();
    push_number(&mut bits, references + 1);
    // Marks the end.
    bits.push(true);
    let bytes = bits.chunks(8).map(|chunk| {
        let byte = |byte, (at, bit): (usize, &bool)| byte | u8::from(*bit) << (7 - at);
        chunk.iter().enumerate().fold(0, byte)
    });
    Some(bytes.collect())
}

/// Position of `max_dec_frame_buffering`, the last field, with the number of references
/// and its own value. The names are the ones of the H.264 standard, sections 7.3.2.1 and E.1.1.
fn frames_field(bits: &[bool]) -> Option<(usize, u32, u32)> {
    let mut bits = Bits { bits, at: 8 };
    let profile = bits.fixed(8)?;
    bits.skip(16)?; // constraint flags and level_idc
    bits.numbers(1)?; // seq_parameter_set_id
    if profile != HIGH || bits.number()? != 1 {
        return None; // chroma_format_idc is not 4:2:0
    }
    bits.numbers(2)?; // bit depths
    bits.skip(1)?;
    if bits.flag()? {
        return None; // scaling lists
    }
    bits.numbers(1)?; // log2_max_frame_num
    match bits.number()? {
        0 => bits.numbers(1)?,
        2 => {}
        _ => return None,
    }
    let references = bits.number()?;
    bits.skip(1)?;
    bits.numbers(2)?; // size
    if !bits.flag()? {
        return None; // interlaced
    }
    bits.skip(1)?;
    if bits.flag()? {
        bits.numbers(4)?; // crop
    }
    if !bits.flag()? {
        return None; // no VUI
    }
    if bits.flag()? && bits.fixed(8)? == 255 {
        bits.skip(32)?; // aspect ratio
    }
    if bits.flag()? {
        bits.skip(1)?; // overscan
    }
    if bits.flag()? {
        bits.skip(4)?; // video format and range
        if bits.flag()? {
            bits.skip(24)?; // colors
        }
    }
    if bits.flag()? {
        bits.numbers(2)?; // chroma location
    }
    if bits.flag()? {
        bits.skip(65)?; // timing
    }
    if bits.flag()? || bits.flag()? {
        return None; // HRD
    }
    bits.skip(1)?;
    if !bits.flag()? {
        return None; // no bitstream_restriction
    }
    bits.skip(1)?;
    bits.numbers(5)?;
    let at = bits.at;
    Some((at, references, bits.number()?))
}

struct Bits<'a> {
    bits: &'a [bool],
    at: usize,
}

impl Bits<'_> {
    fn flag(&mut self) -> Option<bool> {
        let bit = *self.bits.get(self.at)?;
        self.at += 1;
        Some(bit)
    }

    fn fixed(&mut self, length: u32) -> Option<u32> {
        (0..length).try_fold(0, |value, _| Some(value << 1 | u32::from(self.flag()?)))
    }

    fn skip(&mut self, length: usize) -> Option<()> {
        self.at += length;
        (self.at <= self.bits.len()).then_some(())
    }

    /// An Exp-Golomb number.
    fn number(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
        }
        if zeros > 30 {
            return None;
        }
        Some((1 << zeros | self.fixed(zeros)?) - 1)
    }

    fn numbers(&mut self, count: usize) -> Option<()> {
        (0..count).try_for_each(|_| self.number().map(drop))
    }
}

fn push_number(bits: &mut Vec<bool>, value: u32) {
    let code = value + 1;
    let length = code.ilog2();
    bits.extend((0..length).map(|_| false));
    bits.extend((0..=length).rev().map(|bit| code >> bit & 1 == 1));
}

/// Removes the byte that keeps the data from looking like a start code.
fn unescape(data: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &byte in data {
        if zeros == 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        plain.push(byte);
    }
    plain
}

fn escape(data: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(data.len() + 4);
    let mut zeros = 0;
    for &byte in data {
        if zeros == 2 && byte <= 3 {
            escaped.push(3);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        escaped.push(byte);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From the encoder of a Mac at 1920x1080: 4 references and room for 4 frames.
    const MAC: [u8; 21] = [
        0x27, 0x64, 0x00, 0x2a, 0xac, 0x13, 0x14, 0x50, 0x1e, 0x00, 0x89, 0xf9, 0x66, 0xa0, 0x40,
        0x40, 0x40, 0xf0, 0x80, 0x42, 0x58,
    ];

    fn room(unit: &[u8]) -> Option<(u32, u32)> {
        let plain = unescape(unit);
        let bits: Vec<bool> = plain
            .iter()
            .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
            .collect();
        frames_field(&bits).map(|(_, references, frames)| (references, frames))
    }

    #[test]
    fn asks_for_one_more_frame_than_the_references() {
        assert_eq!(room(&MAC), Some((4, 4)));
        let (before, after) = ([0, 0, 0, 1, 9, 0xf0, 0, 0, 0, 1], [0, 0, 0, 1, 0x28, 0xee]);
        let frame = [&before[..], &MAC, &after].concat();
        let changed = add_room(frame.clone());
        // 4 and 5 take the same bits, so only the last byte changes.
        assert_eq!(changed.len(), frame.len());
        let unit = &changed[before.len()..before.len() + MAC.len()];
        assert_eq!(unit[..20], MAC[..20]);
        assert_eq!(room(unit), Some((4, 5)));
        assert_eq!(changed[..before.len()], before);
        assert_eq!(changed[before.len() + MAC.len()..], after);
        // There is nothing else to add.
        assert_eq!(add_room(changed.clone()), changed);
    }

    #[test]
    fn leaves_everything_else_alone() {
        let slice = vec![0, 0, 0, 1, 0x21, 1, 2, 3];
        assert_eq!(add_room(slice.clone()), slice);
        for length in 1..MAC.len() - 1 {
            let cut = [&[0, 0, 0, 1], &MAC[..length]].concat();
            assert_eq!(add_room(cut.clone()), cut, "{length} bytes");
        }
        let mut baseline = [&[0, 0, 0, 1], &MAC[..]].concat();
        baseline[5] = 66;
        assert_eq!(add_room(baseline.clone()), baseline);
    }

    #[test]
    fn escapes_what_looks_like_a_start_code() {
        for data in [&[1, 0, 0, 0, 0, 1][..], &[0, 0, 3], &[0, 0, 4, 0, 0, 2]] {
            let escaped = escape(data);
            assert!(
                !escaped
                    .windows(3)
                    .any(|part| part[..2] == [0, 0] && part[2] < 3)
            );
            assert_eq!(unescape(&escaped), data);
        }
    }
}
