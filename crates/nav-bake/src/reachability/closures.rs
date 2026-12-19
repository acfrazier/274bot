//! Component closures: the n² bitset reachability table when it fits, else
//! one bounded walk per component. Both forms produce the same run tables.

use std::collections::BTreeSet;

use nav_planner::pack::PackError;
use nav_planner::reachability::ClosureRun;

type ClosureTables = (Box<[u32]>, Box<[ClosureRun]>);

const MAX_BITSET_BYTES: usize = 512 * 1024 * 1024;

pub(super) fn closures_from_adj(adj: &[BTreeSet<u32>]) -> Result<ClosureTables, PackError> {
    closures_from_adj_within(adj, MAX_BITSET_BYTES)
}

/// Closures by bitset when the n² table fits `max_bitset_bytes`, else by one
/// bounded walk per component. Both forms produce the same tables.
fn closures_from_adj_within(
    adj: &[BTreeSet<u32>],
    max_bitset_bytes: usize,
) -> Result<ClosureTables, PackError> {
    let n = adj.len();
    if n == 0 {
        return Ok((Box::from([0u32]), Box::from([])));
    }
    let words = n.div_ceil(64);
    let cells = n
        .checked_mul(words)
        .ok_or_else(|| PackError::BadLength("atlas closure bitset overflows".into()))?;
    if cells
        .checked_mul(8)
        .is_none_or(|bytes| bytes > max_bitset_bytes)
    {
        return closures_from_adj_sparse(adj);
    }
    let mut reach = vec![0u64; cells];
    fill_closure_bitsets(adj, &mut reach, words, n, dag_reverse_topo(adj));
    bitsets_to_closure_runs(&reach, n, words)
}

/// Fill the closure bitset: in reverse topological order when the DAG has
/// one (each component's bitset is the union of its successors'), else one
/// bounded walk per component.
fn fill_closure_bitsets(
    adj: &[BTreeSet<u32>],
    reach: &mut [u64],
    words: usize,
    n: usize,
    order: Option<Vec<usize>>,
) {
    if let Some(order) = order {
        for u in order {
            let base = u * words;
            reach[base + u / 64] |= 1u64 << (u % 64);
            for &v in &adj[u] {
                let vb = v as usize * words;
                for w in 0..words {
                    reach[base + w] |= reach[vb + w];
                }
            }
        }
        return;
    }
    for seed in 0..n {
        let base = seed * words;
        let mut stack = vec![seed];
        reach[base + seed / 64] |= 1u64 << (seed % 64);
        while let Some(node) = stack.pop() {
            for &next in &adj[node] {
                let next = next as usize;
                let word = &mut reach[base + next / 64];
                let bit = 1u64 << (next % 64);
                if *word & bit == 0 {
                    *word |= bit;
                    stack.push(next);
                }
            }
        }
    }
}

fn collect_sparse_reachable(
    adj: &[BTreeSet<u32>],
    seed: usize,
    seen: &mut [u32],
    stamp: u32,
    stack: &mut Vec<u32>,
    visited: &mut Vec<u32>,
) {
    visited.clear();
    stack.clear();
    seen[seed] = stamp;
    let seed_u32 = seed as u32;
    visited.push(seed_u32);
    stack.push(seed_u32);
    while let Some(node) = stack.pop() {
        for &next in &adj[node as usize] {
            let next_idx = next as usize;
            if seen[next_idx] != stamp {
                seen[next_idx] = stamp;
                visited.push(next);
                stack.push(next);
            }
        }
    }
    visited.sort_unstable();
}

fn push_sorted_runs(visited: &[u32], runs: &mut Vec<ClosureRun>) {
    let mut first = None;
    let mut count = 0u32;
    for &id in visited {
        match first {
            Some(start) if start + count == id => count += 1,
            Some(start) => {
                runs.push(ClosureRun {
                    first: start,
                    count,
                });
                first = Some(id);
                count = 1;
            }
            None => {
                first = Some(id);
                count = 1;
            }
        }
    }
    if let Some(start) = first {
        runs.push(ClosureRun {
            first: start,
            count,
        });
    }
}

fn closures_from_adj_sparse(adj: &[BTreeSet<u32>]) -> Result<ClosureTables, PackError> {
    let n = adj.len();
    let mut offsets = Vec::with_capacity(n + 1);
    offsets.push(0u32);
    let mut runs = Vec::new();
    let mut seen = vec![0u32; n];
    let mut stamp = 0u32;
    let mut stack = Vec::new();
    let mut visited = Vec::new();
    for seed in 0..n {
        stamp = stamp.wrapping_add(1);
        if stamp == 0 {
            seen.fill(0);
            stamp = 1;
        }
        collect_sparse_reachable(adj, seed, &mut seen, stamp, &mut stack, &mut visited);
        push_sorted_runs(&visited, &mut runs);
        offsets.push(
            u32::try_from(runs.len())
                .map_err(|_| PackError::BadLength("atlas closure run count exceeds u32".into()))?,
        );
    }
    Ok((offsets.into_boxed_slice(), runs.into_boxed_slice()))
}

fn dag_reverse_topo(adj: &[BTreeSet<u32>]) -> Option<Vec<usize>> {
    let n = adj.len();
    let mut indeg = vec![0usize; n];
    for dests in adj {
        for &dst in dests {
            indeg[dst as usize] += 1;
        }
    }
    let mut ready: Vec<usize> = indeg
        .iter()
        .enumerate()
        .filter_map(|(i, &d)| (d == 0).then_some(i))
        .collect();
    let mut topo = Vec::with_capacity(n);
    while let Some(u) = ready.pop() {
        topo.push(u);
        for &v in &adj[u] {
            let v = v as usize;
            indeg[v] -= 1;
            if indeg[v] == 0 {
                ready.push(v);
            }
        }
    }
    if topo.len() != n {
        return None;
    }
    topo.reverse();
    Some(topo)
}

fn bitsets_to_closure_runs(
    reach: &[u64],
    n: usize,
    words: usize,
) -> Result<ClosureTables, PackError> {
    let mut offsets = vec![0u32];
    let mut runs = Vec::new();
    for u in 0..n {
        let base = u * words;
        let mut first = None;
        let mut count = 0u32;
        for w in 0..words {
            let mut word = reach[base + w];
            while word != 0 {
                let bit = word.trailing_zeros();
                word &= word - 1;
                let id = (w * 64 + bit as usize) as u32;
                if id as usize >= n {
                    continue;
                }
                match first {
                    Some(start) if start + count == id => count += 1,
                    Some(start) => {
                        runs.push(ClosureRun {
                            first: start,
                            count,
                        });
                        first = Some(id);
                        count = 1;
                    }
                    None => {
                        first = Some(id);
                        count = 1;
                    }
                }
            }
        }
        if let Some(start) = first {
            runs.push(ClosureRun {
                first: start,
                count,
            });
        }
        offsets.push(
            u32::try_from(runs.len())
                .map_err(|_| PackError::BadLength("atlas closure run count exceeds u32".into()))?,
        );
    }
    Ok((offsets.into_boxed_slice(), runs.into_boxed_slice()))
}
