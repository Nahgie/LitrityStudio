//! Score small compiler labels without lowercasing or copying the buffer.
//! The painter uses the same matcher so "bO" actually emphasizes the B and O.
use lsp_types::CompletionItem;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Score(u8, usize);

fn edge(bytes: &[u8], i: usize) -> bool {
    i == 0
        || bytes[i - 1] == b'_'
        || (bytes[i].is_ascii_uppercase()
            && (!bytes[i - 1].is_ascii_uppercase()
                || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase)))
        || (bytes[i].is_ascii_digit() && !bytes[i - 1].is_ascii_digit())
}

fn parts(q: &[u8], l: &[u8], initials: bool, mut hit: impl FnMut(Range<usize>)) -> Option<usize> {
    let mut pos = 1;
    let mut skipped = 0;
    hit(0..1);
    for c in &q[1..] {
        // For initials require a new identifier part for every key. If
        // that fails the caller can retry with contiguous runs enabled.
        if initials || !l.get(pos)?.eq_ignore_ascii_case(c) {
            while let Some(b) = l.get(pos) {
                if edge(l, pos) {
                    if b.eq_ignore_ascii_case(c) {
                        break;
                    }
                    skipped += 1;
                }
                pos += 1;
            }
        }
        l.get(pos)?;
        hit(pos..pos + 1);
        pos += 1;
    }
    (pos != q.len()).then_some(skipped)
}

// The language's identifier alphabet is ASCII. Ignore non-ASCII label bytes
// when scoring; no painted range may split a UTF-8 scalar.
fn score(query: &str, label: &str, mut hit: impl FnMut(Range<usize>)) -> Option<Score> {
    let q = query.as_bytes();
    let l = label.as_bytes();
    if !query.is_ascii() || q.len() > l.len() {
        return None;
    }
    if q.is_empty() {
        return Some(Score(0, 0));
    }
    let prefix = l[..q.len()].eq_ignore_ascii_case(q);
    if prefix
        && (l.starts_with(q)
            || q.len() == l.len()
            || q.len() < 2
            || !q[1..].iter().any(u8::is_ascii_uppercase))
    {
        hit(0..q.len());
        return Some(Score(
            2 * u8::from(l.len() != q.len()) + u8::from(!l.starts_with(q)),
            0,
        ));
    }
    if q.len() < 2 {
        return None;
    }
    // A short abbreviation is meaningful when it follows word boundaries.
    // Match "gUC" against getActiveUserCount as well as getUserCount, and
    // allow "geUs" to take several characters from each part. Contiguous
    // hits win against looser ones. Never paint a partially failed match.
    if q[0].eq_ignore_ascii_case(&l[0]) {
        for initials in [true, false] {
            if let Some(skipped) = parts(q, l, initials, |_| {}) {
                let _ = parts(q, l, initials, hit);
                return Some(Score(if prefix { 3 } else { 4 }, skipped));
            }
        }
    }
    if prefix {
        hit(0..q.len());
        return Some(Score(3, 0));
    }
    if let Some(start) = l.windows(q.len()).position(|s| s.eq_ignore_ascii_case(q)) {
        hit(start..start + q.len());
        return Some(Score(if edge(l, start) { 5 } else { 6 }, start));
    }
    // Short fragments must have a precise hit. Only allow a loose ordered
    // match anchored at the start for longer queries.
    if q.len() < 3 || !q[0].eq_ignore_ascii_case(&l[0]) {
        return None;
    }
    let mut pos = 0;
    for c in q {
        pos += l[pos..].iter().position(|v| v.eq_ignore_ascii_case(c))?;
        hit(pos..pos + 1);
        pos += 1;
    }
    Some(Score(7, pos - q.len()))
}

pub(super) fn rank(query: &str, label: &str) -> Option<Score> {
    score(query, label, |_| {})
}

pub(super) fn highlight(query: &str, item: &CompletionItem) -> Vec<Range<usize>> {
    completion_match_ranges(query, &item.label)
}

pub(crate) fn completion_match_ranges(query: &str, label: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::<Range<usize>>::new();
    if score(query, label, |r| {
        if let Some(last) = ranges.last_mut()
            && last.end == r.start
        {
            last.end = r.end;
        } else {
            ranges.push(r);
        }
    })
    .is_none()
    {
        ranges.clear();
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prefer_identifiers_and_mark_only_matching_letters() {
        let hit = |q: &str, label: &str| {
            highlight(
                q,
                &CompletionItem {
                    label: label.into(),
                    ..Default::default()
                },
            )
        };
        assert!(rank("bm", "bmark").unwrap() < rank("bm", "borrowMany").unwrap());
        assert!(rank("bm", "borrowMany").unwrap() < rank("bm", "xbmx").unwrap());
        assert_eq!(hit("bO", "borrowOne"), [0..1, 6..7]);
        assert_eq!(hit("bM", "borrowMany"), [0..1, 6..7]);
        assert_eq!(hit("gUC", "getActiveUserCount"), [0..1, 9..10, 13..14]);
        assert_eq!(hit("gUsCo", "getUserCount"), [0..1, 3..5, 7..9]);
        assert_eq!(hit("hlC", "hl_count"), [0..2, 3..4]);
        assert!(rank("gcu", "getCurrentUser") < rank("gcu", "getCachedActiveUser"));
        assert_eq!(hit("gN", "get_name"), [0..1, 4..5]);
        assert_eq!(hit("name", "getName"), std::slice::from_ref(&(3..7)));
        assert_eq!(hit("prl", "println"), [0..2, 5..6]);
        assert!(hit("t", "print").is_empty());
        assert!(hit("paZ", "past").is_empty());
        assert_eq!(hit("pr", "⭐print"), std::slice::from_ref(&(3..5)));
    }
}
