//! Exact cosine search over chunk embeddings.
//!
//! Vectors live in one flat row-major buffer: a large repository then needs one
//! allocation instead of one per chunk, the snapshot's own buffer can be adopted
//! without copying, and the scan is cache-friendly.
//!
//! This is a linear scan, so cost grows with the corpus: 105 ms per query on
//! 351k chunks (VS Code) against 18 ms on 1.1k (OneLoop). That was preferred to
//! an approximate index, which was implemented (`arroy`, Annoy-style trees) and
//! measured slower at the same quality, so it was deleted rather than kept
//! behind a flag.

/// The Euclidean norm of a row. Cosine only needs it per row, and a row never
/// changes once stored.
fn norm(vector: &[f32]) -> f32 {
    vector.iter().map(|x| x * x).sum::<f32>().sqrt()
}

#[derive(Default)]
pub struct VectorIndex {
    dim: usize,
    data: Vec<f32>,
    /// One norm per row, computed when the row is stored. A cosine scan needs
    /// every stored norm, and they never change, so computing them per query
    /// spent half the scan on arithmetic whose answer was already known.
    norms: Vec<f32>,
}

impl VectorIndex {
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            data: Vec::new(),
            norms: Vec::new(),
        }
    }

    /// Adopt an entire row-major buffer (the snapshot's own storage).
    pub fn extend_flat(&mut self, flat: Vec<f32>) {
        assert_eq!(
            flat.len() % self.dim.max(1),
            0,
            "flat vector buffer is not a whole number of rows"
        );
        self.norms
            .extend(flat.chunks_exact(self.dim.max(1)).map(norm));
        self.data.extend_from_slice(&flat);
    }

    fn len(&self) -> usize {
        self.data.len() / self.dim.max(1)
    }

    pub fn get(&self, index: usize) -> &[f32] {
        let start = index * self.dim;
        &self.data[start..start + self.dim]
    }

    /// The `k` highest-cosine rows, in order, among rows `allow` accepts.
    ///
    /// The predicate is applied *inside* the scan, before the selection, not to
    /// its result. A filter that rejects most of the corpus then costs one dot
    /// product per row plus a partial selection; filtering afterwards costs a
    /// full sort of every row, which is what a `k` of "everything" degenerates
    /// into — and the default `--filter code` is exactly such a filter.
    pub fn search(
        &self,
        query: &[f32],
        k: usize,
        allow: impl Fn(usize) -> bool,
    ) -> Vec<(usize, f32)> {
        if query.len() != self.dim || k == 0 {
            return Vec::new();
        }
        let query_norm = norm(query);
        if query_norm == 0.0 {
            return Vec::new();
        }
        let mut results: Vec<(usize, f32)> = (0..self.len())
            .filter(|id| allow(*id))
            .filter_map(|id| {
                let vector_norm = self.norms[id];
                (vector_norm > 0.0).then(|| {
                    let dot: f32 = self.get(id).iter().zip(query).map(|(a, b)| a * b).sum();
                    (id, dot / (query_norm * vector_norm))
                })
            })
            .collect();
        let order = |a: &(usize, f32), b: &(usize, f32)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
        // Only the top k has to be in order, so partition first and sort what
        // survives: a full sort of every candidate cost O(n log n) to throw
        // almost all of it away. Ties break the same way either way.
        if k < results.len() {
            results.select_nth_unstable_by(k, order);
            results.truncate(k);
        }
        results.sort_by(order);
        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(dim: usize, axis: usize) -> Vec<f32> {
        let mut vector = vec![0.0; dim];
        vector[axis] = 1.0;
        vector
    }

    /// An index holding `rows`, adopted as one buffer — the only way a row gets
    /// in, in a test as in a snapshot read.
    fn index_of(dim: usize, rows: &[Vec<f32>]) -> VectorIndex {
        let mut index = VectorIndex::new(dim);
        index.extend_flat(rows.concat());
        index
    }

    #[test]
    fn ranks_by_cosine_similarity() {
        let index = index_of(4, &[unit(4, 0), unit(4, 1), vec![0.5, 0.5, 0.0, 0.0]]);
        assert_eq!(index.len(), 3);
        let hits = index.search(&unit(4, 0), 2, |_| true);
        assert_eq!(hits[0].0, 0);
        assert_eq!(hits[1].0, 2, "the diagonal ranks above the orthogonal axis");
    }

    /// A rejected row must not consume one of the `k` slots: the filter selects
    /// from its own candidates, which is the point of applying it first.
    #[test]
    fn the_predicate_selects_from_the_allowed_rows() {
        let index = index_of(
            4,
            &[
                unit(4, 0),
                vec![0.5, 0.5, 0.0, 0.0],
                vec![0.9, 0.1, 0.0, 0.0],
            ],
        );
        // The two best rows are 0 and 2; excluding 0 still fills both slots.
        let hits = index.search(&unit(4, 0), 2, |id| id != 0);
        assert_eq!(hits.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [2, 1]);
        assert!(index.search(&unit(4, 0), 2, |_| false).is_empty());
    }

    #[test]
    fn flat_buffers_are_adopted_and_checked() {
        let mut index = VectorIndex::new(4);
        index.extend_flat(vec![1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        assert_eq!(index.len(), 2);
        assert_eq!(index.get(1), &[0.0, 1.0, 0.0, 0.0]);
    }

    #[test]
    fn degenerate_queries_return_nothing() {
        let index = index_of(4, &[unit(4, 0)]);
        assert!(index.search(&unit(4, 0), 0, |_| true).is_empty());
        assert!(index.search(&[0.0; 4], 5, |_| true).is_empty());
        assert!(
            index.search(&[1.0; 8], 5, |_| true).is_empty(),
            "wrong dimension"
        );
    }
}
