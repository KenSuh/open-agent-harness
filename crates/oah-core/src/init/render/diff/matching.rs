use std::collections::HashMap;
use std::ops::Range;

use super::Opcode;

#[derive(Clone, Copy, Default)]
struct Block {
    old: usize,
    new: usize,
    len: usize,
}

pub(super) fn opcodes(old: &[&str], new: &[&str]) -> Vec<Opcode> {
    let mut positions: HashMap<&str, Vec<usize>> = HashMap::new();
    for (j, line) in new.iter().enumerate() {
        positions.entry(line).or_default().push(j);
    }
    // difflib autojunk excludes frequent lines as match seeds, but can extend through them.
    if new.len() >= 200 {
        positions.retain(|_, js| js.len() <= new.len() / 100 + 1);
    }
    let mut blocks = Vec::new();
    let mut queue = vec![(0..old.len(), 0..new.len())];
    while let Some((a, b)) = queue.pop() {
        let block = longest_match((old, new), &positions, (a.clone(), b.clone()));
        if block.len == 0 {
            continue;
        }
        if a.start < block.old && b.start < block.new {
            queue.push((a.start..block.old, b.start..block.new));
        }
        let (a_end, b_end) = (block.old + block.len, block.new + block.len);
        if a_end < a.end && b_end < b.end {
            queue.push((a_end..a.end, b_end..b.end));
        }
        blocks.push(block);
    }
    blocks.sort_unstable_by_key(|block| (block.old, block.new));
    let mut ops: Vec<Opcode> = Vec::new();
    let (mut i, mut j) = (0, 0);
    for block in blocks {
        if i < block.old || j < block.new {
            ops.push(Opcode {
                old: i..block.old,
                new: j..block.new,
                equal: false,
            });
        }
        i = block.old + block.len;
        j = block.new + block.len;
        match ops.last_mut() {
            Some(last) if last.equal => {
                last.old.end = i;
                last.new.end = j;
            }
            _ => ops.push(Opcode {
                old: block.old..i,
                new: block.new..j,
                equal: true,
            }),
        }
    }
    if i < old.len() || j < new.len() {
        ops.push(Opcode {
            old: i..old.len(),
            new: j..new.len(),
            equal: false,
        });
    }
    ops
}

fn longest_match(
    (old, new): (&[&str], &[&str]),
    positions: &HashMap<&str, Vec<usize>>,
    (a, b): (Range<usize>, Range<usize>),
) -> Block {
    let mut best = Block {
        old: a.start,
        new: b.start,
        len: 0,
    };
    let mut previous = HashMap::new();
    let mut current = HashMap::new();
    for (offset, line) in old[a.clone()].iter().enumerate() {
        current.clear();
        if let Some(js) = positions.get(line) {
            let i = a.start + offset;
            for &j in &js[js.partition_point(|&j| j < b.start)..] {
                if j >= b.end {
                    break;
                }
                let len = j
                    .checked_sub(1)
                    .and_then(|earlier| previous.get(&earlier))
                    .copied()
                    .unwrap_or(0)
                    + 1;
                current.insert(j, len);
                if len > best.len {
                    best = Block {
                        old: i + 1 - len,
                        new: j + 1 - len,
                        len,
                    };
                }
            }
        }
        std::mem::swap(&mut previous, &mut current);
    }
    while best.old > a.start && best.new > b.start && old[best.old - 1] == new[best.new - 1] {
        best.old -= 1;
        best.new -= 1;
        best.len += 1;
    }
    while best.old + best.len < a.end
        && best.new + best.len < b.end
        && old[best.old + best.len] == new[best.new + best.len]
    {
        best.len += 1;
    }
    best
}
