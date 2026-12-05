//! Monaco 6 LZW-compressed dense dose stream decoder.

const MONACO_V6_LZW_CLEAR_CODE: usize = 256;
const MONACO_V6_LZW_MAX_CODE: usize = 1 << 16;

pub fn decode_monaco_v6_lzw(stream: &[u8], expected_bytes: usize) -> Result<Vec<u8>, String> {
    let mut prefixes = vec![usize::MAX; MONACO_V6_LZW_MAX_CODE];
    let mut suffixes = vec![0u8; MONACO_V6_LZW_MAX_CODE];
    let mut code_width = 9usize;
    let mut next_code = MONACO_V6_LZW_CLEAR_CODE + 1;
    let mut previous = None::<usize>;
    let mut bit_position = 0usize;
    let mut output = Vec::<u8>::with_capacity(expected_bytes);
    let mut sequence = Vec::<u8>::new();

    while bit_position + code_width <= stream.len() * 8 {
        let code_start = bit_position;
        let code = read_lsb_bits(stream, bit_position, code_width)
            .ok_or_else(|| "Monaco 6 LZW code extends beyond the stream".to_string())?;
        bit_position += code_width;

        if code == MONACO_V6_LZW_CLEAR_CODE {
            if code_width != 16 {
                return Err(format!(
                    "Monaco 6 LZW clear code at bit {} used unexpected width {}",
                    code_start, code_width
                ));
            }
            let alignment_bits = code_width * 8;
            let aligned_bit_position = bit_position
                .checked_add(alignment_bits - 1)
                .map(|value| value / alignment_bits * alignment_bits)
                .ok_or_else(|| "Monaco 6 LZW clear alignment overflow".to_string())?;
            bit_position = aligned_bit_position;
            code_width = 9;
            next_code = MONACO_V6_LZW_CLEAR_CODE + 1;
            previous = None;
            continue;
        }

        sequence.clear();
        if code < 256 {
            sequence.push(code as u8);
        } else if code < next_code {
            expand_monaco_lzw_code(code, &prefixes, &suffixes, &mut sequence)?;
        } else if code == next_code {
            let previous_code = previous.ok_or_else(|| {
                format!(
                    "Monaco 6 LZW code {} references previous data before it exists",
                    code
                )
            })?;
            expand_monaco_lzw_code(previous_code, &prefixes, &suffixes, &mut sequence)?;
            let first = *sequence.first().ok_or_else(|| {
                "Monaco 6 LZW previous sequence unexpectedly decoded empty".to_string()
            })?;
            sequence.push(first);
        } else {
            return Err(format!(
                "invalid Monaco 6 LZW code {} at bit {} with next code {} and width {}",
                code, code_start, next_code, code_width
            ));
        }

        if output.len() + sequence.len() > expected_bytes {
            return Err(format!(
                "Monaco 6 LZW output exceeds expected dense length {}",
                expected_bytes
            ));
        }
        output.extend_from_slice(&sequence);

        if let Some(previous_code) = previous {
            if next_code < MONACO_V6_LZW_MAX_CODE {
                prefixes[next_code] = previous_code;
                suffixes[next_code] = sequence[0];
                next_code += 1;
                if next_code == (1usize << code_width) && code_width < 16 {
                    code_width += 1;
                }
            }
        }
        previous = Some(code);
    }

    if output.len() != expected_bytes {
        return Err(format!(
            "Monaco 6 LZW output length mismatch: expected {} but decoded {}",
            expected_bytes,
            output.len()
        ));
    }
    if (bit_position..stream.len() * 8)
        .any(|position| read_lsb_bits(stream, position, 1) != Some(0))
    {
        return Err("Monaco 6 LZW stream has non-zero trailing bits".to_string());
    }
    Ok(output)
}

fn expand_monaco_lzw_code(
    code: usize,
    prefixes: &[usize],
    suffixes: &[u8],
    sequence: &mut Vec<u8>,
) -> Result<(), String> {
    let mut cursor = code;
    let mut depth = 0usize;
    while cursor >= 256 {
        if cursor >= prefixes.len() || prefixes[cursor] == usize::MAX {
            return Err(format!(
                "Monaco 6 LZW dictionary entry {} is undefined",
                cursor
            ));
        }
        sequence.push(suffixes[cursor]);
        cursor = prefixes[cursor];
        depth += 1;
        if depth >= MONACO_V6_LZW_MAX_CODE {
            return Err("Monaco 6 LZW dictionary contains a cycle".to_string());
        }
    }
    sequence.push(cursor as u8);
    sequence.reverse();
    Ok(())
}

fn read_lsb_bits(bytes: &[u8], position: usize, width: usize) -> Option<usize> {
    if width > usize::BITS as usize || position.checked_add(width)? > bytes.len() * 8 {
        return None;
    }
    let mut value = 0usize;
    for bit in 0..width {
        value |= (((bytes[(position + bit) / 8] >> ((position + bit) % 8)) & 1) as usize) << bit;
    }
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monaco_test_lzw_stream_with_clear() -> (Vec<u8>, Vec<u8>) {
        let mut stream = Vec::<u8>::new();
        let mut bit_position = 0usize;
        let mut code_width = 9usize;
        let mut next_code = MONACO_V6_LZW_CLEAR_CODE + 1;
        let literal_count = (1usize << 15) - 256;

        for index in 0..literal_count {
            monaco_test_write_lsb_code(&mut stream, &mut bit_position, 0, code_width);
            if index > 0 {
                next_code += 1;
                if next_code == (1usize << code_width) {
                    code_width += 1;
                }
            }
        }
        assert_eq!(code_width, 16);
        monaco_test_write_lsb_code(
            &mut stream,
            &mut bit_position,
            MONACO_V6_LZW_CLEAR_CODE,
            code_width,
        );
        let aligned_bit_position = bit_position.div_ceil(128) * 128;
        bit_position = aligned_bit_position;
        for code in [0, 0, 0, 2] {
            monaco_test_write_lsb_code(&mut stream, &mut bit_position, code, 9);
        }

        let mut expected = vec![0; literal_count + 4];
        *expected.last_mut().expect("expected output") = 2;
        (stream, expected)
    }

    fn monaco_test_write_lsb_code(
        bytes: &mut Vec<u8>,
        bit_position: &mut usize,
        code: usize,
        width: usize,
    ) {
        bytes.resize((*bit_position + width).div_ceil(8), 0);
        for bit in 0..width {
            if ((code >> bit) & 1) != 0 {
                let absolute_bit = *bit_position + bit;
                bytes[absolute_bit / 8] |= 1 << (absolute_bit % 8);
            }
        }
        *bit_position += width;
    }

    #[test]
    fn decode_monaco_v6_lzw_resets_at_aligned_clear_code() {
        let (stream, expected) = monaco_test_lzw_stream_with_clear();
        assert_eq!(
            decode_monaco_v6_lzw(&stream, expected.len()).expect("decoded stream"),
            expected
        );
    }
}
