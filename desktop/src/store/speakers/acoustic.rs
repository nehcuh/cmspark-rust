//! Explicit experimental acoustic grouping, not identity recognition.
//! Use the actual audio aligned to each transcript interval. Never create
//! alternating labels from text, retain a voiceprint or infer real names.
use super::*;
mod embedding;
use crate::transcription::acoustic::{Features, RATE, Vector, cluster};
use ring::digest::{Context, SHA256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use zeroize::Zeroizing;

type Span = (usize, usize, usize);
type Digest = Zeroizing<[u8; 32]>;

// Limit additional IO. Larger recordings still support grouping by decoding
// afresh. The feature buffer itself is bounded by MAX_ROWS in the parser.
const CACHE_LIMIT: u64 = 512 * 1024 * 1024;

pub(super) struct Measurements {
    indices: Vec<usize>,
    vectors: Zeroizing<Vec<Vector>>,
}

struct Cache {
    spans: Vec<Span>,
    hash: Digest,
    data: Measurements,
}

#[derive(Clone, Default)]
pub(super) struct Session {
    cache: Option<Arc<Cache>>,
    manual: BTreeSet<usize>,
    proposed: BTreeMap<usize, usize>,
    reused: bool,
}

impl Session {
    pub(super) fn protect(&mut self, index: usize) {
        self.proposed.remove(&index);
        self.manual.insert(index);
    }

    fn matches(&self, index: usize, row: &Row) -> bool {
        !row.verified
            && self
                .proposed
                .get(&index)
                .is_some_and(|id| row.speaker == format!("发言人 {id}"))
    }
}

impl Document {
    pub(crate) fn has_suggestions(&self) -> bool {
        !self.grouping.proposed.is_empty()
    }

    pub(crate) fn reused_analysis(&self) -> bool {
        self.grouping.reused
    }

    pub(crate) fn cached_analysis(&self) -> bool {
        self.grouping.cache.is_some()
    }

    pub(crate) fn forget_analysis(&mut self) {
        self.grouping.cache = None;
        self.grouping.reused = false;
    }

    // Keep every explicit edit, even if it cleared a name for multiple rows.
    // Return whether there are still unsaved manual changes.
    pub(crate) fn discard_suggestions(&mut self) -> bool {
        for (i, row) in self.rows.iter_mut().enumerate() {
            if self.grouping.matches(i, row) {
                row.speaker.clear();
            }
        }
        self.grouping.proposed.clear();
        self.forget_analysis();
        !self.grouping.manual.is_empty()
    }
}

fn signature_of(source: &Source, stop: &AtomicBool) -> Result<Digest> {
    use std::io::Seek;
    let mut reader = &source.file;
    reader.rewind().map_err(|_| CHANGED)?;
    let mut hash = Context::new(&SHA256);
    let mut block = Zeroizing::new(vec![0; 256 * 1024]);
    let mut remaining = source.before.length;
    while remaining > 0 {
        check(stop)?;
        let n = remaining.min(block.len() as u64) as usize;
        reader.read_exact(&mut block[..n]).map_err(|_| CHANGED)?;
        hash.update(&block[..n]);
        remaining -= n as u64;
    }
    source.check()?;
    let mut digest = Zeroizing::new([0; 32]);
    digest.copy_from_slice(hash.finish().as_ref());
    Ok(digest)
}

pub(super) fn interval(row: &Row) -> Option<(usize, usize)> {
    crate::transcription::track::interval(&row.stamp)
}

fn range(row: &Row) -> Option<(usize, usize)> {
    interval(row).filter(|&(from, to)| to - from >= RATE / 3)
}

pub(super) fn spans(rows: &[Row], k: usize) -> Result<Vec<Span>> {
    let mut spans = vec![];
    for (i, row) in rows.iter().enumerate() {
        if let Some((a, b)) = range(row) {
            if spans.last().is_some_and(|&(_, _, end)| a < end) {
                return Err("时间范围重叠，请先手动复核".into());
            }
            spans.push((i, a, b));
        }
    }
    if !matches!(k, 0 | 2..=6) || spans.len() < k.max(2) * 2 {
        return Err("每组至少需要两段带起止时间的语音".into());
    }
    Ok(spans)
}

pub(super) fn measure(path: &Path, spans: &[Span], stop: &AtomicBool) -> Result<Measurements> {
    check(stop)?;
    let mut features: Vec<_> = spans.iter().map(|_| Features::default()).collect();
    let mut first = 0;
    let mut decoded_end = 0;
    crate::transcription::decode(path, stop, |at, pcm| {
        let end = at + pcm.len();
        decoded_end = end;
        for (index, &(_, a, b)) in spans.iter().enumerate().skip(first) {
            check(stop)?;
            if a >= end {
                break;
            }
            if b > at {
                features[index].observe(&pcm[a.max(at) - at..b.min(end) - at]);
            }
            if b <= end {
                first = index + 1;
            }
        }
        Ok(())
    })?;
    let mut indices = Vec::new();
    let mut vectors = zeroize::Zeroizing::new(Vec::new());
    for ((i, a, b), feature) in spans.iter().copied().zip(features) {
        // Timestamps are in milliseconds. A 48 kHz AAC ending at exactly
        // 4.000 s can decode to 63,994 samples at 16 kHz. Clip only a
        // sub-millisecond overhang at EOF. Never fill gaps or infer samples.
        let b = if b > decoded_end && b - decoded_end < RATE / 1000 {
            decoded_end
        } else {
            b
        };
        if let Some(vector) = feature.finish(b - a) {
            indices.push(i);
            vectors.push(vector);
        }
    }
    Ok(Measurements { indices, vectors })
}

impl Measurements {
    pub(super) fn labels(&self, k: usize, stop: &AtomicBool) -> Result<Vec<usize>> {
        // cluster normalizes in place. Never normalize a previous run's output.
        let mut working = self.vectors.clone();
        cluster(&mut working, k, stop)
    }
}

pub(super) struct Suggestions {
    cache: Option<Arc<Cache>>,
    proposals: BTreeMap<usize, usize>,
    reused: bool,
}

pub(super) fn suggest(
    source: &Source,
    doc: &Document,
    k: usize,
    stop: &AtomicBool,
) -> Result<Suggestions> {
    check(stop)?;
    let spans = spans(&doc.rows, k)?;
    let session = &doc.grouping;
    let reused = session.cache.is_some();
    let cache = if let Some(previous) = &session.cache {
        if previous.spans != spans {
            return Err(CHANGED.into());
        }
        Some(previous.clone())
    } else if source.before.length <= CACHE_LIMIT {
        let hash = signature_of(source, stop)?;
        let data = measure(&source.path, &spans, stop)?;
        Some(Arc::new(Cache {
            spans: spans.clone(),
            hash,
            data,
        }))
    } else {
        None
    };
    let uncached;
    let data = if let Some(cached) = &cache {
        &cached.data
    } else {
        uncached = measure(&source.path, &spans, stop)?;
        &uncached
    };
    let labels = data.labels(k, stop)?;
    if let Some(analysis) = &cache
        && analysis.hash != signature_of(source, stop)?
    {
        return Err(CHANGED.into());
    }
    let proposals = assign(doc, &data.indices, labels, stop)?;
    Ok(Suggestions {
        cache,
        proposals,
        reused,
    })
}

fn assign(
    doc: &Document,
    indices: &[usize],
    labels: Vec<usize>,
    stop: &AtomicBool,
) -> Result<BTreeMap<usize, usize>> {
    if indices.len() != labels.len() || labels.iter().any(|v| !(1..=6).contains(v)) {
        return Err(INVALID.into());
    }
    let session = &doc.grouping;
    let ids = crate::transcription::acoustic::available_ids(
        doc.rows
            .iter()
            .enumerate()
            .filter(|(i, row)| !row.speaker.is_empty() && !session.matches(*i, row))
            .map(|(_, row)| row.speaker.as_str()),
    );
    let mut proposals = BTreeMap::new();
    for (&i, label) in indices.iter().zip(labels) {
        check(stop)?;
        let row = &doc.rows[i];
        if !row.verified
            && !session.manual.contains(&i)
            && (row.speaker.is_empty() || session.matches(i, row))
        {
            proposals.insert(i, ids[label - 1]);
        }
    }
    if proposals.is_empty() {
        return Err("没有可供建议的未署名片段".into());
    }
    Ok(proposals)
}

pub(super) fn suggest_with_model(
    source: &Source,
    doc: &Document,
    k: usize,
    model: &Path,
    stop: &AtomicBool,
) -> Result<Suggestions> {
    embedding::suggest(source, doc, k, model, stop)
}

impl Suggestions {
    pub(super) fn apply(self, doc: &mut Document) -> usize {
        doc.discard_suggestions();
        for (&i, id) in &self.proposals {
            doc.rows[i].speaker = format!("发言人 {id}");
        }
        doc.grouping.cache = self.cache;
        doc.grouping.reused = self.reused;
        doc.grouping.proposed = self.proposals;
        doc.grouping.proposed.len()
    }
}
