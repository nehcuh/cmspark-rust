//! Average linkage and first-appearance tie breaking match diarize-cluster.ts.
//! Maintain the distance table in memory for this job only. No speaker lookup.
use super::*;

fn cosine(a: &Vector, b: &Vector) -> f64 {
    let (mut product, mut x, mut y) = (0., 0., 0.);
    for (&a, &b) in a.iter().zip(b) {
        let (a, b) = (f64::from(a), f64::from(b));
        product += a * b;
        x += a * a;
        y += b * b;
    }
    if x <= 0. || y <= 0. {
        1.
    } else {
        (1. - product / (x * y).sqrt()).clamp(0., 2.)
    }
}
pub(crate) fn cluster(rows: &[Vector], k: usize, stop: &AtomicBool) -> Result<Vec<usize>, String> {
    let n = rows.len();
    check(stop)?;
    if !(2..=2000).contains(&n)
        || !matches!(k, 0 | 2..=6)
        || k > n
        || rows.iter().flatten().any(|x| !x.is_finite())
    {
        return Err(INVALID.into());
    }
    let mut dist = Zeroizing::new(vec![0f64; n * n]);
    let mut groups = (0..n).map(|i| vec![i]).collect::<Vec<_>>();
    let mut nearest = vec![None; n];
    for a in 0..n {
        check(stop)?;
        for b in a + 1..n {
            let d = cosine(&rows[a], &rows[b]);
            dist[a * n + b] = d;
            dist[b * n + a] = d;
        }
    }
    let mut count = n;
    while count > k.max(2) {
        check(stop)?;
        let (mut a, mut b, mut best) = (0, 0, f64::INFINITY);
        for i in 0..n {
            if groups[i].is_empty() {
                continue;
            }
            let j = *nearest[i].get_or_insert_with(|| {
                let (mut to, mut value) = (i, f64::INFINITY);
                for j in i + 1..n {
                    let d = dist[i * n + j];
                    if !groups[j].is_empty() && d < value - 1e-12 {
                        to = j;
                        value = d;
                    }
                }
                to
            });
            if i != j && dist[i * n + j] < best - 1e-12 {
                a = i;
                b = j;
                best = dist[i * n + j];
            }
        }
        if a == b {
            return Err(INVALID.into());
        }
        if k == 0 && count <= 6 && best >= 0.06 {
            break;
        }
        let (l, r) = (groups[a].len() as f64, groups[b].len() as f64);
        // Retain the cluster whose earliest utterance occurs first.
        for i in 0..n {
            if i == a || i == b || groups[i].is_empty() {
                continue;
            }
            let d = (l * dist[i * n + a] + r * dist[i * n + b]) / (l + r);
            dist[i * n + a] = d;
            dist[a * n + i] = d;
            if nearest[i].is_some_and(|j| j == a || j == b) {
                nearest[i] = None;
            }
        }
        nearest[a] = None;
        let rest = std::mem::take(&mut groups[b]);
        groups[a].extend(rest);
        count -= 1;
    }
    let mut labels = vec![0; n];
    for (group, members) in groups.iter().filter(|g| !g.is_empty()).enumerate() {
        for &row in members {
            labels[row] = group + 1;
        }
    }
    Ok(labels)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deterministic_threshold_and_explicit_count_match_original_first_appearance() {
        let basis = |i| {
            let mut v = [0.; 192];
            v[i] = 1.;
            v
        };
        let rows = [basis(2), basis(1), basis(2), basis(0), basis(1), basis(0)];
        let stop = AtomicBool::new(false);
        assert_eq!(cluster(&rows, 0, &stop).unwrap(), [1, 2, 1, 3, 2, 3]);
        assert_eq!(cluster(&rows, 2, &stop).unwrap(), [1, 1, 1, 2, 1, 2]);
        assert!(cluster(&rows, 1, &stop).is_err());
        stop.store(true, Ordering::Release);
        assert!(cluster(&rows, 3, &stop).is_err());
    }
}
