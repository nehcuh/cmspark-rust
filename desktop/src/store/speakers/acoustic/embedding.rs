//! One explicitly confirmed archive review. Read eligible ranges in order,
//! keep at most one segment of PCM, and drop feature vectors before returning.
use super::*;
use crate::transcription::{
    audible,
    embedding::{Engine, Vector as Embedding, cluster},
};
use zeroize::Zeroize;

const INVALID_SPAN: &str = "3D-Speaker 需要 2–2000 段带时间范围的未署名语音，每段最长 60 秒。";
const PARTIAL: &str = "未读到完整的时间范围，请核对录音。";
const INSUFFICIENT: &str = "没有足够可区分的语音，请手动署名或尝试其他分组数。";

fn eligible(doc: &Document, k: usize) -> Result<Vec<Span>> {
    let mut spans = Vec::new();
    let mut last = 0;
    for (i, row) in doc.rows.iter().enumerate() {
        let Some((a, b)) = interval(row) else {
            continue;
        };
        if a < last || b <= a {
            return Err("转写时间重叠或顺序异常，请手动复核。".into());
        }
        last = b;
        if row.verified
            || doc.grouping.manual.contains(&i)
            || (!row.speaker.is_empty() && !doc.grouping.matches(i, row))
            || b - a < 560
        {
            continue;
        }
        if b - a > RATE * 60 || spans.len() == 2000 {
            return Err(INVALID_SPAN.into());
        }
        spans.push((i, a, b));
    }
    if !matches!(k, 0 | 2..=6) || spans.len() < k.max(2) {
        return Err(INVALID_SPAN.into());
    }
    Ok(spans)
}

#[derive(Default)]
struct Turns {
    next: usize,
    at: usize,
    pcm: Zeroizing<Vec<f32>>,
    indices: Vec<usize>,
    vectors: Zeroizing<Vec<Embedding>>,
}

impl Turns {
    fn finish(&mut self, engine: &Engine, index: usize, stop: &AtomicBool) -> Result<()> {
        check(stop)?;
        if self.pcm.len() >= 560 && audible(&self.pcm) {
            self.vectors.push(engine.vector(&self.pcm, stop)?);
            self.indices.push(index);
        }
        self.pcm.zeroize();
        self.next += 1;
        Ok(())
    }

    fn push(
        &mut self,
        engine: &Engine,
        spans: &[Span],
        at: usize,
        pcm: &[f32],
        stop: &AtomicBool,
    ) -> Result<()> {
        if self.at != at {
            return Err(PARTIAL.into());
        }
        self.at = at.checked_add(pcm.len()).ok_or(PARTIAL)?;
        while let Some(&(index, a, b)) = spans.get(self.next) {
            check(stop)?;
            if a >= self.at {
                break;
            }
            if b <= at || self.pcm.len() != at.saturating_sub(a) {
                return Err(PARTIAL.into());
            }
            self.pcm
                .extend_from_slice(&pcm[a.max(at) - at..b.min(self.at) - at]);
            if b > self.at {
                break;
            }
            self.finish(engine, index, stop)?;
        }
        Ok(())
    }
}

pub(super) fn suggest(
    source: &Source,
    doc: &Document,
    k: usize,
    model: &Path,
    stop: &AtomicBool,
) -> Result<Suggestions> {
    let spans = eligible(doc, k)?;
    check(stop)?;
    let hash = if source.before.length <= CACHE_LIMIT {
        Some(signature_of(source, stop)?)
    } else {
        None
    };
    let engine = Engine::open(model, stop)?;
    let mut turns = Turns::default();
    crate::transcription::decode(&source.path, stop, |at, pcm| {
        turns.push(&engine, &spans, at, pcm, stop)
    })?;
    // Respect the same sub-millisecond AAC rounding as the acoustic path.
    if let Some(&(index, _, end)) = spans.get(turns.next)
        && end > turns.at
        && end - turns.at < RATE / 1000
        && !turns.pcm.is_empty()
    {
        turns.finish(&engine, index, stop)?;
    }
    if turns.next != spans.len() {
        return Err(PARTIAL.into());
    }
    drop(engine);
    if turns.vectors.len() < k.max(2) || turns.vectors.windows(2).all(|pair| pair[0] == pair[1]) {
        return Err(INSUFFICIENT.into());
    }
    let labels = cluster(&turns.vectors, k, stop)?;
    if let Some(before) = hash
        && before != signature_of(source, stop)?
    {
        return Err(CHANGED.into());
    }
    let proposals = assign(doc, &turns.indices, labels, stop)?;
    Ok(Suggestions {
        cache: None,
        proposals,
        reused: false,
    })
}
