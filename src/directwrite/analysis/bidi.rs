//! BidiInfo resolves implicit levels. DirectWrite also exposes the level just
//! before implicit resolution. Track the bounded explicit and isolate stack
//! over the same UTF-16 classes (including resolved first-strong isolates).
use super::*;
use unicode_bidi::BidiClass::*;

pub(crate) fn levels(text: &[u16], rtl: bool) -> Vec<(u8, u8)> {
    let base = u8::from(rtl);
    let info = BidiInfo::new(text, Some(if rtl { Level::rtl() } else { Level::ltr() }));
    let mut stack = vec![(base, false)];
    let (mut overflow_embedding, mut overflow_isolate, mut valid_isolates) = (0, 0, 0);
    info.original_classes
        .iter()
        .copied()
        .zip(info.levels)
        .map(|(class, level)| {
            let mut explicit = stack.last().unwrap().0;
            match class {
                LRE | RLE | LRO | RLO | LRI | RLI | FSI => {
                    let isolate = matches!(class, LRI | RLI | FSI);
                    let next = if matches!(class, RLE | RLO | RLI) {
                        (explicit + 1) | 1
                    } else {
                        (explicit + 2) & !1
                    };
                    if next <= 125 && overflow_embedding == 0 && overflow_isolate == 0 {
                        stack.push((next, isolate));
                        if isolate {
                            valid_isolates += 1;
                        }
                    } else if isolate {
                        overflow_isolate += 1;
                    } else if overflow_isolate == 0 {
                        overflow_embedding += 1;
                    }
                }
                PDF if overflow_isolate == 0 => {
                    if overflow_embedding > 0 {
                        overflow_embedding -= 1;
                    } else if stack.len() > 1 && !stack.last().unwrap().1 {
                        stack.pop();
                    }
                }
                PDI if overflow_isolate > 0 => overflow_isolate -= 1,
                PDI if valid_isolates > 0 => {
                    overflow_embedding = 0;
                    while !stack.pop().unwrap().1 {}
                    valid_isolates -= 1;
                    explicit = stack.last().unwrap().0;
                }
                B => {
                    stack.truncate(1);
                    (overflow_embedding, overflow_isolate, valid_isolates) = (0, 0, 0);
                    explicit = base;
                }
                _ => {}
            }
            (explicit, level.number())
        })
        .collect()
}

#[test]
fn explicit_imbalance_and_isolates_preserve_utf16_levels() {
    let text = "x\u{2067}אA\u{2069}🙂\u{202c}"
        .encode_utf16()
        .collect::<Vec<_>>();
    let result = levels(&text, false);
    assert_eq!(result.len(), text.len());
    assert_eq!(&result[2..4], &[(1, 1), (1, 2)]);
    assert_eq!(&result[4..7], &[(0, 0); 3]);
}
