//! TF-IDF links between documented concepts and code symbols.
//!
//! Documentation says what a system is for; symbol names and paths say where
//! it lives. This module overlaps the two vocabularies with TF-IDF and keeps
//! only pairs that share rare terms, with a citation on both sides. No model
//! is called and no claim is made beyond the matched words.

use super::analyze::Graph;
use super::source::all_files;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

pub(crate) struct Match {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) score: f64,
    pub(crate) via: Option<String>,
}

pub(crate) struct Concept {
    pub(crate) sentence: String,
    pub(crate) source: String,
    pub(crate) matches: Vec<Match>,
}

const MAX_DOCS: usize = 12;
const MAX_SENTENCES: usize = 12;
const MAX_CONCEPTS: usize = 5;
const MIN_TERMS: usize = 3;

const STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "into", "your", "you", "are", "was",
    "were", "will", "have", "has", "had", "not", "but", "all", "any", "can", "use", "using",
    "used", "when", "where", "how", "what", "why", "which", "about", "more", "most", "some",
    "than", "then", "they", "their", "them", "its", "it", "as", "at", "by", "of", "on", "or", "to",
    "in", "is", "be", "an", "a", "we", "our", "one", "two", "also", "each", "please", "see",
    "http", "https", "www", "com", "md", "tsx", "json",
];

fn tokens(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    for raw in text.split(|character: char| !character.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let mut word = String::new();
        for (at, character) in raw.chars().enumerate() {
            if at > 0
                && character.is_uppercase()
                && raw.chars().nth(at - 1).is_some_and(char::is_lowercase)
            {
                words.push(word.to_lowercase());
                word.clear();
            }
            word.extend(character.to_lowercase());
        }
        words.push(word);
    }
    words
        .into_iter()
        .filter(|word| word.len() > 2 && !STOP.contains(&word.as_str()))
        .collect()
}

fn document_rank(path: &str) -> usize {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with("readme.md") && !lower.contains('/') {
        0
    } else if (!lower.contains('/') || lower.starts_with("docs/"))
        && (lower.contains("overview")
            || lower.contains("architecture")
            || lower.contains("glossary")
            || lower.contains("catalog")
            || lower.contains("guide"))
    {
        1
    } else if lower.starts_with("docs/") {
        2
    } else if lower.contains("/generated/") {
        4
    } else {
        3
    }
}

fn sentences(root: &std::path::Path) -> Vec<(String, String, Vec<String>)> {
    let mut files: Vec<String> = all_files(root)
        .unwrap_or_default()
        .into_iter()
        .filter(|path| {
            (path.ends_with(".md") || path.ends_with(".mdx"))
                && !path.contains("/node_modules/")
                && !path.contains("/target/")
                && !["plan", "research", "changelog", "history", "migration"]
                    .iter()
                    .any(|skip| path.to_ascii_lowercase().contains(skip))
        })
        .collect();
    files.sort_by(|a, b| {
        document_rank(a)
            .cmp(&document_rank(b))
            .then_with(|| a.cmp(b))
    });
    files.truncate(MAX_DOCS);

    let mut out = Vec::new();
    for path in files {
        let Ok(content) = fs::read_to_string(root.join(&path)) else {
            continue;
        };
        let mut in_code = false;
        let mut taken = 0;
        for (number, line) in content.lines().enumerate() {
            if taken >= MAX_SENTENCES {
                break;
            }
            let trimmed = line.trim();
            if trimmed.starts_with("```") {
                in_code = !in_code;
                continue;
            }
            if in_code
                || trimmed.starts_with('#')
                || trimmed.starts_with('|')
                || trimmed.starts_with("![")
                || trimmed.starts_with("---")
                || trimmed.starts_with("<!--")
            {
                continue;
            }
            let cleaned = trimmed
                .trim_start_matches(['-', '*', '>', ' '])
                .replace("**", "")
                .replace('`', "");
            for part in cleaned.split(['.', '!', '?']) {
                let terms = tokens(part);
                let dates = part.chars().filter(char::is_ascii_digit).count();
                if terms.len() >= MIN_TERMS && dates <= 2 {
                    out.push((
                        part.trim().to_owned(),
                        format!("{path}:{}", number + 1),
                        terms,
                    ));
                    taken += 1;
                    if out.len() >= MAX_DOCS * MAX_SENTENCES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

fn tf(terms: Vec<String>) -> BTreeMap<String, f64> {
    let mut counts: BTreeMap<String, f64> = BTreeMap::new();
    for term in terms {
        *counts.entry(term).or_default() += 1.0;
    }
    counts
}

fn cosine(a: &BTreeMap<String, f64>, b: &BTreeMap<String, f64>) -> f64 {
    let mut dot = 0.0;
    let mut left = 0.0;
    let mut right = 0.0;
    for (term, weight) in a {
        left += weight * weight;
        if let Some(other) = b.get(term) {
            dot += weight * other;
        }
    }
    for weight in b.values() {
        right += weight * weight;
    }
    if left == 0.0 || right == 0.0 {
        0.0
    } else {
        dot / (left.sqrt() * right.sqrt())
    }
}

/// Callers and callees of a symbol, as file paths of interest to the reader.
fn neighbours(graph: &crate::orient::analyze::CallGraph, key: &str) -> Vec<String> {
    let mut out: BTreeSet<String> = graph.get(key).into_iter().flatten().cloned().collect();
    for (from, targets) in graph {
        if targets.contains(key) {
            out.insert(from.clone());
        }
    }
    out.into_iter()
        .filter(|neighbour| {
            !super::rank::is_noise_path(
                neighbour
                    .rsplit_once(':')
                    .map_or(neighbour.as_str(), |(path, _)| path),
            )
        })
        .collect()
}

/// Concepts that share rare words with named code, cited on both sides.
pub(crate) fn view(built: &Graph) -> Vec<Concept> {
    let docs = sentences(&built.root);
    if docs.is_empty() || built.symbols.is_empty() {
        return Vec::new();
    }
    let symbol_terms: Vec<(String, String, Vec<String>)> = built
        .symbols
        .iter()
        .filter(|symbol| !super::rank::is_noise_path(&symbol.path))
        .map(|symbol| {
            let mut terms = tokens(&symbol.name);
            terms.extend(terms.clone());
            for part in symbol.path.split(['/', '.', '-', '_']) {
                terms.extend(tokens(part));
            }
            (symbol.key(), symbol.name.clone(), terms)
        })
        .collect();

    let mut documents: Vec<Vec<String>> = docs.iter().map(|(_, _, terms)| terms.clone()).collect();
    documents.extend(symbol_terms.iter().map(|(_, _, terms)| terms.clone()));
    let total = documents.len() as f64;
    let mut frequency: BTreeMap<String, f64> = BTreeMap::new();
    for document in &documents {
        let unique: BTreeSet<&String> = document.iter().collect();
        for term in unique {
            *frequency.entry(term.clone()).or_default() += 1.0;
        }
    }
    let idf = |term: &str| {
        ((total + 1.0) / (frequency.get(term).copied().unwrap_or(1.0) + 1.0)).ln() + 1.0
    };
    let weighted = |terms: &[String]| -> BTreeMap<String, f64> {
        tf(terms.to_vec())
            .into_iter()
            .map(|(term, count)| (term.clone(), count * idf(&term)))
            .collect()
    };

    let symbol_vectors: Vec<(String, String, BTreeMap<String, f64>)> = symbol_terms
        .iter()
        .map(|(key, name, terms)| (key.clone(), name.clone(), weighted(terms)))
        .collect();
    let mut ranked_docs: Vec<(f64, usize)> = docs
        .iter()
        .enumerate()
        .map(|(at, (_, source, terms))| {
            let score = terms.iter().map(|term| idf(term)).sum::<f64>()
                / (terms.len() as f64).sqrt()
                - document_rank(source.split(':').next().unwrap_or("")) as f64 * 0.25;
            (score, at)
        })
        .filter(|(score, _)| *score > 2.0)
        .collect();
    ranked_docs.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked_docs.truncate(MAX_CONCEPTS * 2);

    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut concepts = Vec::new();
    for (_, at) in ranked_docs {
        let (sentence, source, terms) = &docs[at];
        let vector = weighted(terms);
        let mut matches: Vec<Match> = symbol_vectors
            .iter()
            .filter(|(key, _, _)| !used.contains(key))
            .map(|(key, name, other)| Match {
                key: key.clone(),
                name: name.clone(),
                score: cosine(&vector, other),
                via: None,
            })
            .filter(|matched| matched.score >= 0.10)
            .collect();
        matches.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.key.cmp(&b.key)));
        matches.truncate(3);
        used.extend(matches.iter().map(|matched| matched.key.clone()));

        // A lexical anchor is often a concept's entry point, not the whole
        // feature. Follow named call neighbours for up to two hops.
        let mut frontier: Vec<(String, String, f64)> = matches
            .iter()
            .take(2)
            .map(|matched| (matched.key.clone(), matched.name.clone(), matched.score))
            .collect();
        for depth in 1..=2 {
            let mut next = Vec::new();
            for (anchor, anchor_name, anchor_score) in &frontier {
                for neighbour in neighbours(&built.calls, anchor) {
                    if used.contains(&neighbour)
                        || matches.iter().any(|matched| matched.key == neighbour)
                    {
                        continue;
                    }
                    let name = built
                        .symbols
                        .iter()
                        .find(|symbol| symbol.key() == neighbour)
                        .map_or_else(|| neighbour.clone(), |symbol| symbol.name.clone());
                    matches.push(Match {
                        key: neighbour.clone(),
                        name: name.clone(),
                        score: anchor_score * 0.7_f64.powi(depth),
                        via: Some(anchor_name.clone()),
                    });
                    used.insert(neighbour.clone());
                    next.push((neighbour, name, anchor_score * 0.7_f64.powi(depth)));
                    if matches.len() >= 3 {
                        break;
                    }
                }
                if matches.len() >= 3 {
                    break;
                }
            }
            frontier = next;
            if matches.len() >= 3 {
                break;
            }
        }

        concepts.push(Concept {
            sentence: sentence.clone(),
            source: source.clone(),
            matches,
        });
        if concepts.len() == MAX_CONCEPTS {
            break;
        }
    }
    concepts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_case_and_snake_case_split_into_terms() {
        assert_eq!(
            tokens("runPatientOnboarding_api_v2"),
            vec!["run", "patient", "onboarding", "api"]
        );
    }

    #[test]
    fn benchmark_v2_concept_synonyms() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("README.md"),
            "# What\n\nPatient enrollment and visit booking are handled here.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/patient.rs"),
            "fn patient_intake() { onboarding_flow(); }\nfn onboarding_flow() { schedule_appointment(); }\nfn schedule_appointment() {}\n",
        )
        .unwrap();
        let built = super::super::analyze::build_graph(dir.path()).unwrap();
        let found: BTreeSet<String> = view(&built)
            .into_iter()
            .flat_map(|concept| concept.matches.into_iter().map(|matched| matched.name))
            .collect();
        let expected: BTreeSet<String> =
            ["patient_intake", "schedule_appointment", "onboarding_flow"]
                .iter()
                .map(|name| (*name).to_owned())
                .collect();
        let scores = crate::orient::benchmark::set_scores(&expected, &found);
        eprintln!(
            "benchmark concepts: P={:.3} R={:.3} F1={:.3} found={found:?}",
            scores.precision, scores.recall, scores.f1
        );
        // With an edge between the lexical anchor and the rest of the feature,
        // graph propagation bridges the vocabulary gap without a model.
        assert!(scores.f1 >= 0.9);
    }

    #[test]
    fn a_documented_term_links_to_a_symbol() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("README.md"),
            "# What\n\nPatient onboarding and appointment booking happen here.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/patient.rs"),
            "fn patient_onboarding() {}\nfn book_appointment() {}\n",
        )
        .unwrap();
        let built = super::super::analyze::build_graph(dir.path()).unwrap();
        let found = view(&built);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].source, "README.md:3");
        assert!(found[0]
            .matches
            .iter()
            .any(|m| m.name == "patient_onboarding"));
    }
}
