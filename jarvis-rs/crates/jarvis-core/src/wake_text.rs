//! Wake-word handling: strip a leading wake phrase, verbatim remainder.
//!
//! The wake word may only appear at the START of the utterance (optionally
//! after a greeting such as "hey"/"okay"). Words after it — including other
//! occurrences of "jarvis", "service", URLs, decimals and quoted text — are
//! never deleted or re-serialized. This is the fix for transcripts like
//! "search for jarvis alternatives" being reduced to "alternatives" and
//! "open the service page" losing "service".

/// Unambiguous wake variants: safe to match on text alone.
pub const STRONG_WAKE: &[&str] = &["jarvis", "javis", "jarviz", "jervis", "javes", "jilis"];

/// ASR mishearings of the wake word: only count as a wake when the KWS
/// spotter recently fired (see wake.rs), or in ASR-only mode.
pub const AMBIGUOUS_WAKE: &[&str] =
    &["service", "travis", "hijab", "jarvid", "charis", "caviz"];

const GREETINGS: &[&str] = &["hey", "okay", "ok", "hi", "hello", "yo", "a"];

/// Split a transcript on a wake phrase that appears at its prefix.
///
/// Returns `(command, is_strong)`. `command` is the original substring after
/// the wake word (one leading separator after the wake is trimmed), with its
/// original casing and punctuation intact. Returns `None` when the wake word
/// is not a prefix — e.g. "search for jarvis alternatives" is not a wake.
pub fn split_wake(text: &str) -> Option<(String, bool)> {
    let mut rest = text.trim_start();
    // Peel leading greetings ("hey", "okay jarvis", "hi there jarvis" is
    // NOT a wake: "there" is not a greeting, so it stays part of the match
    // attempt and fails the boundary check).
    loop {
        let lower = rest.to_lowercase();
        let mut next: Option<&str> = None;
        for g in GREETINGS {
            if let Some(r) = strip_word(&lower, rest, g) {
                next = Some(r.trim_start());
                break;
            }
        }
        match next {
            Some(r) => rest = r,
            None => break,
        }
    }

    for (variants, strong) in [(STRONG_WAKE, true), (AMBIGUOUS_WAKE, false)] {
        for w in variants {
            let lower = rest.to_lowercase();
            if let Some(after) = strip_word(&lower, rest, w) {
                let cmd = clean_separators(after);
                if cmd.is_empty() {
                    return Some((String::new(), strong));
                }
                return Some((cmd, strong));
            }
        }
    }
    None
}

/// Strip separators that belong to the wake phrase itself (", " after
/// "hey jarvis,") and nothing else. Content punctuation is untouched.
fn clean_separators(after: &str) -> String {
    let s = after.trim_start_matches(|c: char| matches!(c, ',' | ';' | ':' | '!' | '?'));
    // A sentence period directly after the wake phrase is a delimiter, not
    // content ("hey jarvis. open youtube" -> "open youtube"). Only one is
    // consumed and only when it leads, so "type a.b" is untouched.
    let s = s.strip_prefix('.').unwrap_or(s).trim_start();
    if s.is_empty() {
        String::new()
    } else {
        s.to_string()
    }
}

/// If `lower` starts with `word` as a whole word, return the raw remainder.
/// Works on char indices so non-ASCII prefixes cannot desync byte offsets.
fn strip_word<'a>(lower: &str, raw: &'a str, word: &str) -> Option<&'a str> {
    let wc: Vec<char> = word.chars().collect();
    let lc: Vec<char> = lower.chars().collect();
    if lc.len() < wc.len() || lc[..wc.len()] != wc[..] {
        return None;
    }
    // Whole-word boundary on the lowercase side.
    if let Some(c) = lc.get(wc.len()) {
        if c.is_alphabetic() {
            return None;
        }
    }
    let n = wc.len();
    let mut idx = 0;
    for (i, _) in raw.char_indices() {
        if idx == n {
            return Some(&raw[i..]);
        }
        idx += 1;
    }
    // The word ended exactly at the end of the utterance: empty remainder.
    if idx == n {
        return Some("");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::split_wake;

    #[test]
    fn strips_leaving_rest_verbatim() {
        assert_eq!(
            split_wake("hey jarvis open youtube"),
            Some(("open youtube".into(), true))
        );
        assert_eq!(
            split_wake("Hey Jarvis, open youtube"),
            Some(("open youtube".into(), true))
        );
        assert_eq!(split_wake("jarvis stop"), Some(("stop".into(), true)));
        assert_eq!(split_wake("okay jarvis, yes"), Some(("yes".into(), true)));
    }

    #[test]
    fn wake_word_only_as_prefix() {
        // The old code deleted mid-utterance wake words.
        assert_eq!(split_wake("search for jarvis alternatives"), None);
        assert_eq!(split_wake("open the service page"), None);
        assert_eq!(
            split_wake("hey jarvis say jarvis is here"),
            Some(("say jarvis is here".into(), true))
        );
    }

    #[test]
    fn preserves_urls_decimals_and_quotes() {
        assert_eq!(
            split_wake("hey jarvis visit https://example.com/a?b=1.5 and c"),
            Some(("visit https://example.com/a?b=1.5 and c".into(), true))
        );
        assert_eq!(
            split_wake("hey jarvis type \"hi, there\" 1.5"),
            Some(("type \"hi, there\" 1.5".into(), true))
        );
        assert_eq!(
            split_wake("hey jarvis open the service page"),
            Some(("open the service page".into(), true))
        );
    }

    #[test]
    fn dictated_and_is_kept() {
        assert_eq!(
            split_wake("hey jarvis type hi and bye"),
            Some(("type hi and bye".into(), true))
        );
    }

    #[test]
    fn bare_wake_is_empty_command() {
        assert_eq!(split_wake("hey jarvis"), Some((String::new(), true)));
        assert_eq!(split_wake("hey jarvis."), Some((String::new(), true)));
        assert_eq!(split_wake("okay jarvis"), Some((String::new(), true)));
    }

    #[test]
    fn ambiguous_needs_no_greeting_only_when_prefix() {
        assert_eq!(
            split_wake("service, open the page"),
            Some(("open the page".into(), false))
        );
        assert_eq!(split_wake("tell service to wait"), None);
    }
}
