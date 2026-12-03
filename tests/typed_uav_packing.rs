#[path = "../src/webgpu/compute/typed/atomic/packing.rs"]
mod packing;

use packing::{Item, exact};

#[test]
fn spill_fills_two_pages_that_declaration_order_first_fit_cannot() {
    let mib = 1 << 20;
    let limit = 128 * mib;
    let items = [48, 48, 80, 80].map(|size| Item {
        bytes: size * mib,
        alignment: 4,
    });
    let mut greedy = Vec::new();
    for item in &items {
        if let Some(used) = greedy.iter_mut().find(|used| **used + item.bytes <= limit) {
            *used += item.bytes;
        } else {
            greedy.push(item.bytes);
        }
    }
    assert_eq!(greedy.len(), 3);
    let placements = exact(&items, &[], limit).unwrap();
    let mut pages = [0; 2];
    let mut entries: Vec<_> = placements.into_iter().zip(items).collect();
    entries.sort_unstable_by_key(|(placement, _)| *placement);
    for ((page, offset), item) in entries {
        assert_eq!(offset, pages[page]);
        pages[page] += item.bytes;
    }
    assert_eq!(pages, [limit; 2]);
}

#[test]
fn multi_page_tail_is_reused_and_alignment_padding_is_minimized() {
    let items = [
        Item {
            bytes: 4,
            alignment: 4,
        },
        Item {
            bytes: 16,
            alignment: 16,
        },
    ];
    assert_eq!(exact(&items, &[32, 4], 32), Some(vec![(1, 4), (1, 16)]));
    let mib = 1 << 20;
    let limit = 128 * mib;
    let items = [48, 80, 80].map(|size| Item {
        bytes: size * mib,
        alignment: 4,
    });
    let placements = exact(&items, &[limit, 48 * mib], limit).unwrap();
    assert!(
        placements
            .iter()
            .any(|&(page, offset)| page == 1 && offset == 48 * mib)
    );
    assert!(placements.iter().all(|&(page, _)| page < 3));
}
