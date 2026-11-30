//! `Chunk`, `SearchResult`, `ScoreBreakdown`, `SourceType`, and `MatchType`.

use serde::{Deserialize, Serialize};

/// A name a chunk declares, with the visibility the grammar gives it.
///
/// Read at index time from the parse tree where a grammar exists, and from the
/// declaration keywords where one does not. A chunk may declare more than one
/// name (a Go `const` block), so this is a list.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub exported: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Chunk {
    pub content: String,
    pub file_path: String,
    pub source_type: SourceType,
    pub start_line: u32,
    pub end_line: u32,
    pub language: Option<String>,
    /// Whether this chunk came from a `#[cfg(test)]` block.
    ///
    /// Rust keeps its tests inline, and an inline test body is written in the
    /// same vocabulary as the code it tests, so it competes for the same
    /// queries with no path for the ranking to recognise it by. The chunker
    /// knows, because it is the thing that walked the module, so it says so
    /// here. Omitted from `--json` when false, so existing consumers of that
    /// output see no change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_test: bool,
    /// Declarations in this chunk, sorted by name. Omitted from `--json` when
    /// empty, so files with no declarations keep their old output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum MatchType {
    Semantic,
    Lexical,
    Hybrid,
    Definition,
    /// A chunk returned by `find_related`: a semantic neighbour of a seed chunk.
    Related,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub chunk: Chunk,
    pub score: f32,
    pub match_type: MatchType,
}

/// One range a reader should open, with the declaration it starts at.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRange {
    pub start_line: u32,
    pub end_line: u32,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<String>,
    /// The range that actually matched the query, not a neighbour.
    pub top_hit: bool,
    /// The matched block's source, carried so an agent need not read it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// One file in a read plan: the ranked file and the ranges worth opening.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanFile {
    pub file_path: String,
    pub score: f32,
    pub ranges: Vec<PlanRange>,
}

/// The RRF contributions and multipliers behind a search result's score.
/// Ranks are 1-based; a missing rank contributes zero to RRF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoreBreakdown {
    pub semantic_rank: Option<usize>,
    pub lexical_rank: Option<usize>,
    pub semantic_rrf: f32,
    pub lexical_rrf: f32,
    /// Synthetic exact-definition candidate contribution, not a lexical rank.
    pub exact_definition_rrf: f32,
    pub definition_boost: f32,
    /// Boost for a question whose topic terms appear in the declaration's own
    /// name. 1.0 unless it fires.
    pub name_boost: f32,
    pub noise_penalty: f32,
    /// Candidate entered via exact declaration lookup rather than top-N retrieval.
    pub exact_definition: bool,
}

impl Default for ScoreBreakdown {
    /// A chunk that entered neither ranking half and took no boost. The
    /// multipliers are 1.0, not 0.0: they multiply the score, so the identity is
    /// "unchanged", and a zero here would silently zero every score built on it.
    fn default() -> Self {
        Self {
            semantic_rank: None,
            lexical_rank: None,
            semantic_rrf: 0.0,
            lexical_rrf: 0.0,
            exact_definition_rrf: 0.0,
            definition_boost: 1.0,
            name_boost: 1.0,
            noise_penalty: 1.0,
            exact_definition: false,
        }
    }
}

impl ScoreBreakdown {
    pub fn score(&self) -> f32 {
        (self.semantic_rrf + self.lexical_rrf + self.exact_definition_rrf)
            * self.definition_boost
            * self.name_boost
            * self.noise_penalty
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExplainedResult {
    pub result: SearchResult,
    pub breakdown: ScoreBreakdown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum SourceType {
    Code,
    Session,
}
