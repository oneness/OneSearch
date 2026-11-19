//! `docs/baseline.md` states the numbers, and the records hold them. This gate
//! is the only thing that keeps the two saying the same thing.
//!
//! The page is prose standing beside machine-checked data, and it drifted: an
//! improvement passes the golden gate, the records are regenerated, and nothing
//! told the reader.

use crate::golden::{read_golden, Golden, GoldenCase};
use crate::{Kind, CODE_CORPORA, SESSION_CORPORA};
use std::collections::BTreeMap;

/// Rank counts a golden record supports, in the shape `docs/baseline.md` states.
#[derive(Default)]
pub(crate) struct Numbers {
    pub(crate) cases: usize,
    pub(crate) primary_at_1: usize,
    pub(crate) primary_at_5: usize,
    pub(crate) acceptable_at_1: usize,
    pub(crate) acceptable_at_5: usize,
    pub(crate) reciprocal: f64,
}

impl Numbers {
    pub(crate) fn push(&mut self, case: &GoldenCase) {
        self.cases += 1;
        self.primary_at_1 += usize::from(case.primary_rank == Some(1));
        self.primary_at_5 += usize::from(case.primary_rank.is_some_and(|rank| rank <= 5));
        self.acceptable_at_1 += usize::from(case.acceptable_rank == Some(1));
        self.acceptable_at_5 += usize::from(case.acceptable_rank.is_some_and(|rank| rank <= 5));
        if let Some(rank) = case.acceptable_rank {
            self.reciprocal += 1.0 / rank as f64;
        }
    }

    pub(crate) fn of(golden: &Golden) -> Self {
        let mut numbers = Self::default();
        for case in &golden.cases {
            numbers.push(case);
        }
        numbers
    }

    pub(crate) fn add(&mut self, other: &Self) {
        self.cases += other.cases;
        self.primary_at_1 += other.primary_at_1;
        self.primary_at_5 += other.primary_at_5;
        self.acceptable_at_1 += other.acceptable_at_1;
        self.acceptable_at_5 += other.acceptable_at_5;
        self.reciprocal += other.reciprocal;
    }

    /// The five table cells, in column order.
    pub(crate) fn cells(&self) -> Vec<String> {
        vec![
            format!("{}/{}", self.primary_at_1, self.cases),
            format!("{}/{}", self.primary_at_5, self.cases),
            format!("{}/{}", self.acceptable_at_1, self.cases),
            format!("{}/{}", self.acceptable_at_5, self.cases),
            format!("{:.3}", self.reciprocal / self.cases as f64),
        ]
    }
}

/// The `## Current numbers` table, as row name -> the five cells after it.
pub(crate) fn documented_rows(section: &str) -> BTreeMap<String, Vec<String>> {
    section
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('|'))
        .filter_map(|line| {
            let cells: Vec<String> = line
                .trim_matches('|')
                .split('|')
                .map(|cell| cell.replace('*', "").trim().to_owned())
                .collect();
            let name = cells.first()?.clone();
            let keep = !name.is_empty() && name != "corpus" && !name.starts_with('-');
            keep.then(|| (name, cells[1..].to_vec()))
        })
        .collect()
}

/// The numbers `docs/baseline.md` states are the numbers the records hold.
///
/// The page is prose standing beside machine-checked data, and it drifted: an
/// improvement passes the golden gate, the records are regenerated, and nothing
/// tells the reader. Two cells here were stale before this existed. The
/// comparison is equality, not a superset — a documented number the records no
/// longer support is as wrong as a missing one.
#[test]
pub(crate) fn the_documented_numbers_are_the_recorded_ones() {
    const DOC: &str = include_str!("../../docs/baseline.md");
    let section = DOC
        .split("## Current numbers")
        .nth(1)
        .expect("docs/baseline.md has a `## Current numbers` section");
    let section = section.split("\n## ").next().unwrap_or(section);
    let rows = documented_rows(section);

    let mut code_total = Numbers::default();
    for corpus in CODE_CORPORA.iter().chain(SESSION_CORPORA) {
        let numbers = Numbers::of(&read_golden(corpus));
        let row = rows.get(corpus.name).unwrap_or_else(|| {
            panic!(
                "docs/baseline.md has no table row for {}; the rows are {:?}",
                corpus.name,
                rows.keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(
            *row,
            numbers.cells(),
            "docs/baseline.md's {} row does not match its golden record",
            corpus.name
        );
        if corpus.kind == Kind::Code {
            code_total.add(&numbers);
        }
    }

    let total_name = format!("code ({})", code_total.cases);
    let total = rows
        .get(&total_name)
        .unwrap_or_else(|| panic!("docs/baseline.md has no `{total_name}` total row"));
    assert_eq!(
        total[..4],
        code_total.cells()[..4],
        "docs/baseline.md's code total row"
    );
    assert!(total[4].is_empty(), "the total row has no MRR: {total:?}");
    assert_eq!(
        rows.len(),
        CODE_CORPORA.len() + SESSION_CORPORA.len() + 1,
        "the table describes exactly the corpora and their total: {:?}",
        rows.keys().collect::<Vec<_>>()
    );

    // The by-kind sentence is the part a reader quotes, so it is held to the
    // same numbers. Whitespace is collapsed, so the sentence may be rewrapped.
    let mut symbol = Numbers::default();
    let mut natural = Numbers::default();
    for corpus in CODE_CORPORA {
        let cases = corpus.cases();
        let kinds: BTreeMap<&str, &str> = cases
            .iter()
            .map(|case| (case.query.as_str(), case.kind.as_str()))
            .collect();
        for case in &read_golden(corpus).cases {
            match kinds.get(case.query.as_str()) {
                Some(&"symbol") => symbol.push(case),
                Some(&"natural-language") => natural.push(case),
                other => panic!("{}: unexpected kind {other:?}", corpus.name),
            }
        }
    }
    let stated = DOC.split_whitespace().collect::<Vec<_>>().join(" ");
    let symbol_claim = format!("**{}/{}** at 1", symbol.primary_at_1, symbol.cases);
    assert!(
        stated.contains(&symbol_claim),
        "docs/baseline.md must say symbols are {symbol_claim}"
    );
    let natural_claim = format!(
        "the {} natural-language cases are {}/{} primary at 1, {}/{} primary at 5, and {}/{} acceptable at 5",
        natural.cases,
        natural.primary_at_1,
        natural.cases,
        natural.primary_at_5,
        natural.cases,
        natural.acceptable_at_5,
        natural.cases
    );
    assert!(
        stated.contains(&natural_claim),
        "docs/baseline.md must say: {natural_claim}"
    );
}
