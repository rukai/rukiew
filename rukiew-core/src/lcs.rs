//! Longest common subsequence.

/// Which element to drop first when two choices give an equally long subsequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tie {
    /// Drop the old element first, so removals come before additions.
    SkipOld,
    /// Drop the new element first.
    SkipNew,
}

/// Returns the matched index pairs, in order.
pub fn lcs<T, U>(a: &[T], b: &[U], eq: impl Fn(&T, &U) -> bool, tie: Tie) -> Vec<(usize, usize)> {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && eq(&a[prefix], &b[prefix]) {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && eq(&a[a.len() - 1 - suffix], &b[b.len() - 1 - suffix])
    {
        suffix += 1;
    }
    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];

    let mut out: Vec<(usize, usize)> = (0..prefix).map(|i| (i, i)).collect();
    let n = a_mid.len();
    let m = b_mid.len();
    if n > 0 && m > 0 && n.saturating_mul(m) <= 40_000_000 {
        // suffix table: table[i][j] = lcs length of a_mid[i..], b_mid[j..]
        let w = m + 1;
        let mut table = vec![0u32; (n + 1) * w];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                table[i * w + j] = if eq(&a_mid[i], &b_mid[j]) {
                    table[(i + 1) * w + j + 1] + 1
                } else {
                    table[(i + 1) * w + j].max(table[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if eq(&a_mid[i], &b_mid[j]) {
                out.push((prefix + i, prefix + j));
                i += 1;
                j += 1;
                continue;
            }
            let skip_old = table[(i + 1) * w + j];
            let skip_new = table[i * w + j + 1];
            if skip_old > skip_new || (skip_old == skip_new && tie == Tie::SkipOld) {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    for k in 0..suffix {
        out.push((a.len() - suffix + k, b.len() - suffix + k));
    }
    out
}

/// The gaps between matched pairs: (old range, new range), including leading and trailing gaps.
pub fn gaps(
    pairs: &[(usize, usize)],
    n: usize,
    m: usize,
) -> Vec<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let mut out = Vec::new();
    let (mut pi, mut pj) = (0, 0);
    for &(i, j) in pairs.iter().chain(std::iter::once(&(n, m))) {
        if i > pi || j > pj {
            out.push((pi..i, pj..j));
        }
        pi = i + 1;
        pj = j + 1;
    }
    out
}

/// Pair up the elements of two gaps by similarity, keeping their order.
/// `sim` returns a score, pairs scoring below `threshold` are never made.
pub fn align(
    n: usize,
    m: usize,
    sim: impl Fn(usize, usize) -> f64,
    threshold: f64,
) -> Vec<(usize, usize)> {
    if n == 0 || m == 0 {
        return Vec::new();
    }
    if n.saturating_mul(m) > 250_000 {
        return Vec::new();
    }
    let w = m + 1;
    let mut scores = vec![0.0f64; n * m];
    for i in 0..n {
        for j in 0..m {
            scores[i * m + j] = sim(i, j);
        }
    }
    let mut table = vec![0.0f64; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let mut best = table[(i + 1) * w + j].max(table[i * w + j + 1]);
            let s = scores[i * m + j];
            if s >= threshold {
                best = best.max(s + table[(i + 1) * w + j + 1]);
            }
            table[i * w + j] = best;
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        let s = scores[i * m + j];
        if s >= threshold && (table[i * w + j] - (s + table[(i + 1) * w + j + 1])).abs() < 1e-9 {
            out.push((i, j));
            i += 1;
            j += 1;
        } else if table[(i + 1) * w + j] >= table[i * w + j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}
