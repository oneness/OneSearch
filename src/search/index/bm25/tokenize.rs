//! Identifier-aware tokenization.
//!
//! Tokens are produced without allocating for words that are already lowercase
//! ASCII (the common case in this corpus), and the index that consumes them
//! interns them to numeric ids, so indexing a repository does not create one
//! heap `String` per token.
//!
//! This is the half of the lexical index that is *measured*: the emphasis and the
//! splitting rules were swept against the benchmark, and `build.rs` hashes this
//! source because the stored postings are its output. Change it only with the
//! frozen suites at hand, and re-measure before accepting a rank change.

/// Emit each token of `input`, lowercased, in the same order and with the same
/// content as [`tokenize`]. `emit` must not retain the slice it is given.
///
/// An identifier is emitted whole and again split into its `snake_case` and
/// `camelCase` components. A word with no separator or case boundary therefore
/// contributes its identifier **twice** — deliberate emphasis on whole-word
/// matches, not an oversight: measured on the neutral benchmark, removing it
/// costs MRR (0.679 -> 0.651) and one top-1 answer. Re-tune BM25 together with
/// any change to this.
pub fn tokenize_into(input: &str, emit: &mut impl FnMut(&str)) {
    tokenize_with_emphasis(input, DEFAULT_PLAIN_EMPHASIS, emit)
}

/// How many times a plain identifier is counted, so a whole-word match weighs
/// more than a component match. Swept: 1 -> MRR 0.651, 2 -> 0.679,
/// **3 -> 0.699**, 4 -> 0.695, 5 -> 0.688 on the neutral benchmark.
pub const DEFAULT_PLAIN_EMPHASIS: usize = 3;

pub fn tokenize_with_emphasis(input: &str, emphasis: usize, emit: &mut impl FnMut(&str)) {
    let mut word = String::new();
    let mut lower = String::new();
    for character in input.chars().chain(std::iter::once(' ')) {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
            continue;
        }
        if word.is_empty() {
            continue;
        }
        split_word(&word, emphasis.max(1), &mut lower, emit);
        word.clear();
    }
}

/// The tokenized form of `input`. Kept for callers that need the tokens
/// themselves; indexing uses `tokenize_into` to avoid allocating.
pub fn tokenize(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    tokenize_into(input, &mut |token| tokens.push(token.to_owned()));
    tokens
}

fn emit_lowercase(token: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    if !token.bytes().any(|byte| byte.is_ascii_uppercase()) {
        emit(token);
        return;
    }
    lower.clear();
    lower.extend(token.chars().flat_map(char::to_lowercase));
    emit(lower);
}

/// Whether `word` contains a lower-to-upper (or acronym-end) transition, which
/// is what makes camel-case splitting meaningful.
fn has_case_boundary(word: &str) -> bool {
    if word.is_ascii() {
        let bytes = word.as_bytes();
        return (1..bytes.len()).any(|index| {
            let current = bytes[index];
            let previous = bytes[index - 1];
            (current.is_ascii_uppercase() && previous.is_ascii_lowercase())
                || (bytes.get(index + 1).is_some_and(u8::is_ascii_lowercase)
                    && current.is_ascii_uppercase()
                    && previous.is_ascii_uppercase())
        });
    }
    let characters: Vec<char> = word.chars().collect();
    (1..characters.len()).any(|index| {
        let current = characters[index];
        let previous = characters[index - 1];
        (current.is_uppercase() && previous.is_lowercase())
            || (characters
                .get(index + 1)
                .is_some_and(|next| next.is_lowercase())
                && current.is_uppercase()
                && previous.is_uppercase())
    })
}

/// A word with no separator and no case boundary has no components of its own,
/// so its identifier is counted `emphasis` times instead of once (see
/// `DEFAULT_PLAIN_EMPHASIS`).
fn split_word(word: &str, emphasis: usize, lower: &mut String, emit: &mut impl FnMut(&str)) {
    if !word.contains('_') && !has_case_boundary(word) {
        for _ in 0..emphasis {
            emit_lowercase(word, lower, emit);
        }
        return;
    }
    emit_lowercase(word, lower, emit);
    for part in word.split('_').filter(|part| !part.is_empty()) {
        if part.is_ascii() {
            split_camel_ascii(part, lower, emit);
        } else {
            split_camel_unicode(part, lower, emit);
        }
    }
}

fn split_camel_ascii(part: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    let bytes = part.as_bytes();
    let mut start = 0;
    for index in 1..bytes.len() {
        let current = bytes[index];
        let previous = bytes[index - 1];
        let next = bytes.get(index + 1).copied();
        // Split before a lower-to-upper transition ("getUser"), and before the
        // last capital of a run that ends a word ("HTTPResponse" -> HTTP |
        // Response).
        let boundary = (current.is_ascii_uppercase() && previous.is_ascii_lowercase())
            || (next.is_some_and(|next| next.is_ascii_lowercase())
                && current.is_ascii_uppercase()
                && previous.is_ascii_uppercase());
        if boundary {
            emit_lowercase(&part[start..index], lower, emit);
            start = index;
        }
    }
    emit_lowercase(&part[start..], lower, emit);
}

fn split_camel_unicode(part: &str, lower: &mut String, emit: &mut impl FnMut(&str)) {
    let characters: Vec<char> = part.chars().collect();
    let mut start = 0;
    for index in 1..characters.len() {
        let current = characters[index];
        let previous = characters[index - 1];
        let next = characters.get(index + 1).copied();
        let boundary = (current.is_uppercase() && previous.is_lowercase())
            || (next.is_some_and(char::is_lowercase)
                && current.is_uppercase()
                && previous.is_uppercase());
        if boundary {
            let token: String = characters[start..index].iter().collect();
            emit_lowercase(&token, lower, emit);
            start = index;
        }
    }
    let token: String = characters[start..].iter().collect();
    emit_lowercase(&token, lower, emit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers() {
        for (input, expected) in [
            ("camelCase", "camel"),
            ("HTTPResponse", "http"),
            ("CONSTANT_CASE", "constant"),
            ("snake_case", "snake"),
        ] {
            assert!(tokenize(input).contains(&expected.to_string()), "{input}");
        }
    }

    #[test]
    fn emphasis_changes_only_plain_identifiers() {
        let plain = |emphasis| {
            let mut tokens = Vec::new();
            tokenize_with_emphasis("alpha", emphasis, &mut |token| {
                tokens.push(token.to_owned())
            });
            tokens
        };
        assert_eq!(plain(1), vec!["alpha"]);
        assert_eq!(plain(3), vec!["alpha", "alpha", "alpha"]);
        // A compound identifier is unaffected: it has real components.
        let mut compound = Vec::new();
        tokenize_with_emphasis("get_user", 3, &mut |token| compound.push(token.to_owned()));
        assert_eq!(compound, vec!["get_user", "get", "user"]);
    }

    #[test]
    fn tokenize_into_matches_tokenize() {
        for input in [
            "fn getUserName_httpResponseCode() {}",
            "CONSTANT_CASE and PascalCase and camelCase and snake_case",
            "École MÜNCHEN naïve",
            "a_1 __ b2",
            "  ",
            "",
        ] {
            let mut collected = Vec::new();
            tokenize_into(input, &mut |token| collected.push(token.to_owned()));
            assert_eq!(collected, tokenize(input), "{input:?}");
        }
    }
}
