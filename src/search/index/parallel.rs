//! Run one piece of work over every core.
//!
//! Three phases of an index build are the same shape — split a list, hand each
//! slice to a worker, put the results back in the order they came — and they were
//! three copies of the same spawn-and-join scaffolding. This is the one copy.
//!
//! Two decisions, both measured:
//!
//! - **Every worker is spawned before any is joined.** Spawning and joining in
//!   the same iterator step runs the workers one after another, which measured
//!   three times slower than a single thread.
//! - **Contiguous slices, in order.** A caller that merges the results relies on
//!   it: the lexical build offsets each part's document ids by the parts before
//!   it, so its parts must arrive in document order.
//!
//! A worker that panics is an **error**, not a silent fall back to a serial
//! rebuild: a panic is a bug in the work, and hiding it behind a slower path is
//! how a corpus gets indexed by rules nobody meant to ship.

use anyhow::{anyhow, Result};

/// How many workers to use: one per core, but never more than there is work for.
pub(crate) fn worker_count(items: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    cores.min(items).max(1)
}

/// Run `work` over `items` on at most `workers` threads, one result per item in
/// the order given.
///
/// `state` builds what a worker needs once — a chunker keeps its parser, so the
/// language is set per run of extensions rather than per file — and `work` is
/// also given the item's index, so a caller's bookkeeping does not depend on
/// which worker got what.
///
/// The worker count is the caller's, because what saturates differs: chunking
/// has no inner pool and uses every core, while the encoder is already parallel
/// inside each call and two pools contend.
pub(crate) fn map_parallel<State, Item, Output>(
    items: &[Item],
    workers: usize,
    state: impl Fn() -> State + Sync,
    work: impl Fn(&mut State, usize, &Item) -> Result<Output> + Sync,
) -> Result<Vec<Output>>
where
    State: Send,
    Item: Sync,
    Output: Send,
{
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let workers = workers.max(1);
    let per = items.len().div_ceil(workers);
    let (state, work) = (&state, &work);
    let mut out: Vec<Output> = Vec::with_capacity(items.len());
    std::thread::scope(|scope| -> Result<()> {
        let mut handles = Vec::with_capacity(workers);
        for (slice_index, slice) in items.chunks(per).enumerate() {
            let base = slice_index * per;
            handles.push(scope.spawn(move || -> Result<Vec<Output>> {
                let mut state = state();
                let mut produced = Vec::with_capacity(slice.len());
                for (offset, item) in slice.iter().enumerate() {
                    produced.push(work(&mut state, base + offset, item)?);
                }
                Ok(produced)
            }));
        }
        // Join only after every handle exists: joining inside the spawn loop
        // runs the workers one at a time. Slices are contiguous, so appending in
        // join order restores the order of `items`.
        for handle in handles {
            let produced = handle.join().map_err(|_| anyhow!("a worker panicked"))??;
            out.extend(produced);
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn results_come_back_in_the_order_given() {
        let items: Vec<usize> = (0..100).collect();
        for workers in [1, 2, 7, 100, 1000] {
            let out = map_parallel(&items, workers, || (), |_, _, item| Ok(item * 2)).unwrap();
            assert_eq!(out, items.iter().map(|item| item * 2).collect::<Vec<_>>());
        }
    }

    #[test]
    fn work_sees_the_index_of_its_item() {
        let items = [10, 20, 30, 40, 50];
        let out = map_parallel(&items, 2, || (), |_, index, item| Ok((index, *item))).unwrap();
        assert_eq!(out, [(0, 10), (1, 20), (2, 30), (3, 40), (4, 50)]);
    }

    /// The state is built once per worker, not once per item: a chunker holds a
    /// parser, and rebuilding it per file is the cost the state exists to avoid.
    #[test]
    fn each_worker_builds_its_state_once() {
        let items: Vec<usize> = (0..40).collect();
        let built = AtomicUsize::new(0);
        let out = map_parallel(
            &items,
            4,
            || {
                built.fetch_add(1, Ordering::Relaxed);
            },
            |_, _, item| Ok(*item),
        )
        .unwrap();
        assert_eq!(out, items);
        assert!(built.load(Ordering::Relaxed) <= 4, "one per worker at most");
    }

    /// A panic in the work is reported, not swallowed: the caller's `?` turns it
    /// into a failed run, which is what a bug in a worker should be.
    #[test]
    fn a_panicking_worker_is_an_error() {
        let items = [0, 1, 2, 3];
        let error = map_parallel(
            &items,
            2,
            || (),
            |_, _, item| -> Result<usize> {
                assert!(*item != 2, "simulated bug");
                Ok(*item)
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("a worker panicked"), "{}", error);
    }

    #[test]
    fn a_failing_worker_passes_its_error_on() {
        let items = [0, 1, 2];
        let error = map_parallel(
            &items,
            1,
            || (),
            |_, _, item| -> Result<()> { anyhow::bail!("bad item {item}") },
        )
        .unwrap_err();
        assert!(error.to_string().starts_with("bad item"));
    }

    #[test]
    fn nothing_to_do_spawns_nothing() {
        let items: [usize; 0] = [];
        let out = map_parallel(&items, 0, || (), |_, _, item| Ok(*item)).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn the_worker_count_never_exceeds_the_work() {
        assert_eq!(worker_count(0), 1);
        assert_eq!(worker_count(1), 1);
        assert_eq!(worker_count(2), 2);
    }
}
