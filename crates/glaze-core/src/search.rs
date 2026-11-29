//! Fast case-insensitive subsequence + word-boundary fuzzy scorer.

/// Scores how well `query` matches `text` as a case-insensitive subsequence.
///
/// Returns `None` if `query` is not a subsequence of `text`.
/// Higher scores indicate better matches (prefix, consecutive runs, word boundaries).
pub fn score_fuzzy(query: &str, text: &str) -> Option<u32> {
    let q_chars: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if q_chars.is_empty() {
        return Some(0);
    }
    let t_orig: Vec<char> = text.chars().collect();
    let t_lower: Vec<char> = t_orig
        .iter()
        .map(|&c| c.to_lowercase().next().unwrap_or(c))
        .collect();

    let mut qi = 0usize;
    let mut score: i32 = 0;
    let mut prev_match: Option<usize> = None;
    let mut consecutive: i32 = 0;

    for (ti, &tc) in t_lower.iter().enumerate() {
        if qi < q_chars.len() && tc == q_chars[qi] {
            score += 10;

            if ti == 0 {
                score += 15;
            } else if is_word_boundary(&t_orig, ti) {
                score += 12;
            }

            if let Some(prev) = prev_match {
                if ti == prev + 1 {
                    consecutive += 1;
                    score += 8 + consecutive * 2;
                } else {
                    consecutive = 0;
                    let gap = (ti - prev - 1).min(12) as i32;
                    score -= gap;
                }
            }

            prev_match = Some(ti);
            qi += 1;
            if qi == q_chars.len() {
                break;
            }
        }
    }

    if qi < q_chars.len() {
        return None;
    }

    // Small preference for tighter / shorter targets
    let extra = t_orig.len().saturating_sub(q_chars.len()).min(40) as i32;
    Some((score - extra / 4).max(1) as u32)
}

fn is_word_boundary(chars: &[char], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let prev = chars[idx - 1];
    let curr = chars[idx];
    matches!(prev, ' ' | '\t' | '\n' | '_' | '-' | '/' | '.' | ':')
        || (prev.is_lowercase() && curr.is_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_prefix_and_word_boundary_higher_than_scattered() {
        let exact = score_fuzzy("gc", "GlazeClip").unwrap();
        let scattered = score_fuzzy("gc", "a long generic clip").unwrap();
        assert!(exact > scattered);
    }

    #[test]
    fn returns_none_when_not_subsequence() {
        assert_eq!(score_fuzzy("xyz", "GlazeClip"), None);
    }
}
