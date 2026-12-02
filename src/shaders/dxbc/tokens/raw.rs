pub(in crate::shaders::dxbc) fn extended_end(words: &[u32], start: usize) -> Option<usize> {
    let mut end = start;
    while words.get(end)? >> 31 != 0 {
        end += 1;
    }
    Some(end + 1)
}

pub(in crate::shaders::dxbc) fn operand_end(words: &[u32], start: usize) -> Option<usize> {
    decode_operand_end(words, start, 0, None)
}

pub(in crate::shaders::dxbc) fn operand_end_with_temp_limit(
    words: &[u32],
    start: usize,
    temp_limit: u32,
) -> Option<usize> {
    decode_operand_end(words, start, 0, Some(temp_limit))
}

fn decode_operand_end(
    words: &[u32],
    start: usize,
    depth: usize,
    temp_limit: Option<u32>,
) -> Option<usize> {
    if depth > 1 {
        return None;
    }
    let mut end = extended_end(words, start)?;
    let token = words[start];
    let dimensions = (token >> 20) & 3;
    let file = (token >> 12) & 255;
    if let Some(limit) = temp_limit
        && file == 0
        && (dimensions != 1 || (token >> 22) & 7 != 0 || *words.get(end)? >= limit)
    {
        return None;
    }
    for index in 0..dimensions {
        let representation = (token >> (22 + index * 3)) & 7;
        end += match representation {
            0 | 3 => 1,
            1 | 4 => 2,
            2 => 0,
            _ => return None,
        };
        if representation >= 2 {
            end = decode_operand_end(words, end, depth + 1, temp_limit)?;
        }
    }
    if matches!(file, 4 | 5) {
        let lanes = match token & 3 {
            1 => 1,
            2 => 4,
            _ => return None,
        };
        end += lanes * if file == 4 { 1 } else { 2 };
    }
    (end <= words.len()).then_some(end)
}
