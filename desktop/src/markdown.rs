//! Split passive Markdown metadata from the literal body without evaluating YAML.
pub(crate) fn split(text: &str) -> Option<(&str, &str)> {
    if !text.starts_with("---") {
        return Some(("", text));
    }
    let (first, tail) = text.split_once('\n')?;
    if first.trim_end() != "---" {
        return None;
    }
    let mut offset = 0;
    let mut fields = 0;
    for row in tail.split_inclusive('\n') {
        if row.trim_end() == "---" {
            return if fields > 0 {
                Some((&tail[..offset], &tail[offset + row.len()..]))
            } else {
                Some(("", text))
            };
        }
        if !row.trim().is_empty() && !row.starts_with('#') && !row.starts_with(char::is_whitespace)
        {
            let key = row.split_once(':').map(|(key, _)| key);
            if !key.is_some_and(|key| {
                !key.is_empty()
                    && key
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            }) {
                // Horizontal rules in ordinary Markdown are content. Ambiguous
                // malformed metadata remains hidden once a field has begun.
                return (fields == 0).then_some(("", text));
            }
            fields += 1;
        }
        offset += row.len();
    }
    (fields == 0).then_some(("", text))
}
