//! The path penalty and the metadata penalty.

use crate::search::types::{Chunk, SourceType};

/// Multiplier for a path outside the code being searched: tests, fixtures,
/// generated output and the like.
const PERIPHERAL_PATH_MULTIPLIER: f32 = 0.3;
/// Multiplier for a `#[cfg(test)]` block, intentionally equal to the path one.
const TEST_BLOCK_MULTIPLIER: f32 = 0.3;
/// Extra damping for documentation and build metadata on natural-language queries.
const METADATA_MULTIPLIER: f32 = 0.5;

pub fn multiplier(path: &str) -> f32 {
    let normalised = path.replace('\\', "/").to_lowercase();
    let mut segments: Vec<&str> = normalised.split('/').filter(|s| !s.is_empty()).collect();
    let file = segments.pop().unwrap_or("");
    let in_dir = |names: &[&str]| segments.iter().any(|segment| names.contains(segment));

    // Directories whose contents are not the code being searched: shims, build
    // output, examples and tests. Matched as whole path components, so a
    // root-level `tests/` counts — a substring test misses it, because the
    // relative path has no leading slash.
    let peripheral = in_dir(&[
        "legacy",
        "_compat",
        "compat",
        "generated",
        "vendor",
        "target",
        "example",
        "examples",
    ]) || in_dir(&["test", "tests", "testing", "__tests__", "spec", "specs"])
        // Storybook stories and fixtures are read by tests and by nothing else,
        // and they quote the domain's vocabulary closely enough to outrank the
        // code a question is actually about.
        || in_dir(&["stories", "storybook", "fixtures", "__fixtures__", "test-mocks"])
        // The name test needs the original case: the class-based convention is
        // `FooTest`, and a lowercased compare damped `Latest.swift` and
        // `Contest.kt` as tests.
        || is_test_file(path.replace('\\', "/").rsplit('/').next().unwrap_or(""));

    if peripheral || file.ends_with(".d.ts") {
        PERIPHERAL_PATH_MULTIPLIER
    } else {
        1.0
    }
}

/// Test files by name, across the languages this tool indexes. Anchored on the
/// file name, so `contest.py` is not a test and `tests/` is handled by the
/// directory check.
fn is_test_file(file: &str) -> bool {
    let lower = file.to_ascii_lowercase();
    if lower.starts_with("test_") || lower.starts_with("tests_") {
        return true;
    }
    if lower.contains(".test.") || lower.contains(".spec.") || lower.contains(".stories.") {
        return true;
    }
    for suffix in [
        "_test.py",
        "_test.go",
        "_test.rb",
        "_test.c",
        "_test.cpp",
        "_test.lua",
        "_test.dart",
        "_spec.rb",
        "_spec.lua",
        "_spec.rs",
    ] {
        if lower.ends_with(suffix) {
            return true;
        }
    }
    // Class-based test naming: FooTest.java, FooTests.kt/swift/cs/scala.
    //
    // Case sensitive, and anchored on a capital: every word that merely ends in
    // "test" — `Latest`, `Contest`, `Attest` — was a test file under a
    // lowercased compare, which damped ordinary source to 0.3.
    let Some((stem, extension)) = file.rsplit_once('.') else {
        return false;
    };
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "java" | "kt" | "swift" | "cs" | "scala" | "dart" | "php"
    ) {
        return false;
    }
    ["Test", "Tests", "Spec", "Specs", "Suite", "Suites"]
        .iter()
        .any(|suffix| stem.ends_with(suffix))
}

/// Penalty for text that describes code rather than being it — launchers, build
/// metadata, and documentation — applied only to natural-language questions.
///
/// Documentation wins such queries on vocabulary alone: a README or a design
/// note repeats the words a question uses. What the reader wants is the code
/// being described. Symbol lookups and session messages are exempt.
pub fn noise_multiplier(chunk: &Chunk, natural_language: bool, metadata_penalty: bool) -> f32 {
    // A `#[cfg(test)]` block is a test whatever its file is called, and it is
    // damped at the same weight as a test path so the two rules cannot disagree
    // about what counts as a test. Applied before the question-only gate: a
    // symbol lookup should not return a test body either.
    let base = if chunk.is_test {
        TEST_BLOCK_MULTIPLIER
    } else {
        multiplier(&chunk.file_path)
    };
    if !natural_language || !metadata_penalty || chunk.source_type == SourceType::Session {
        return base;
    }
    // Lowercased, as `content::kind` is: `README.MD` must not be documentation
    // for one of them and source for the other.
    let ext = std::path::Path::new(&chunk.file_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        ext.as_str(),
        "desktop"
            | "lock"
            | "toml"
            | "json"
            | "yaml"
            | "yml"
            | "ini"
            | "cfg"
            | "md"
            | "mdx"
            | "rst"
            | "adoc"
            | "txt"
            | "org"
            // Stylesheets and images describe how code is shown, not what it
            // does, and a landing page's class names repeat the domain's words.
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "svg"
    ) {
        base * METADATA_MULTIPLIER
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chunk(path: &str, source_type: SourceType) -> Chunk {
        Chunk {
            file_path: path.into(),
            source_type,
            content: "example".into(),
            start_line: 1,
            end_line: 1,
            language: None,
            is_test: false,
        }
    }
    #[test]
    fn documentation_is_damped_for_questions_only() {
        let readme = chunk("README.md", SourceType::Code);
        assert_eq!(noise_multiplier(&readme, true, true), 0.5);
        assert_eq!(
            noise_multiplier(&readme, false, true),
            1.0,
            "symbol lookups"
        );
        assert_eq!(noise_multiplier(&readme, true, false), 1.0, "ablated");
    }

    /// An inline test module is damped like a test file, and — unlike the
    /// question-only metadata penalty — for symbol lookups too, because a test
    /// body is not the declaration a symbol lookup is after.
    #[test]
    fn a_cfg_test_chunk_is_damped_like_a_test_file() {
        let mut test = chunk("src/search/index/bm25.rs", SourceType::Code);
        test.is_test = true;
        assert_eq!(noise_multiplier(&test, false, true), 0.3);
        assert_eq!(noise_multiplier(&test, true, true), 0.3);
    }

    #[test]
    fn metadata_is_nl_only_and_ablatable() {
        let desktop = chunk("project.desktop", SourceType::Code);
        assert_eq!(noise_multiplier(&desktop, true, true), 0.5);
        assert_eq!(noise_multiplier(&desktop, true, false), 1.0);
        assert_eq!(noise_multiplier(&desktop, false, true), 1.0);
        assert_eq!(
            noise_multiplier(&chunk("src/main.rs", SourceType::Code), true, true),
            1.0
        );
        assert_eq!(
            noise_multiplier(&chunk("day.jsonl", SourceType::Session), true, true),
            1.0
        );
    }
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn test_paths_are_found_at_the_root_and_in_any_language() {
        for path in [
            "tests/index/test_index.py",
            "test/foo.rs",
            "src/tests/mod.rs",
            "pkg/__tests__/a.ts",
            "test_helpers.go",
            "foo_test.go",
            "foo.test.tsx",
            "FooTests.java",
            "src/FooSpec.kt",
            "a/b/spec/c.rb",
            "vendor/lib.rs",
            "generated/api.rs",
            "src/stories/scheduling.ts",
            "src/AppointmentFinder/Foo.stories.tsx",
            "src/test-mocks/handlers.ts",
            "tests/fixtures/practitioner.json.rs",
        ] {
            assert_eq!(multiplier(path), 0.3, "{path} should be damped");
        }
    }

    #[test]
    fn story_and_fixture_naming_does_not_damp_ordinary_source() {
        for path in [
            "src/Storyboard.tsx",
            "src/fixture_loader.rs",
            "src/stories_view.rs",
        ] {
            assert_eq!(multiplier(path), 1.0, "{path} should be untouched");
        }
    }

    #[test]
    fn ordinary_source_is_not_mistaken_for_a_test() {
        for path in [
            "src/index/index.py",
            "contest.py",
            "src/utils/attest.py",
            "src/specification.rs",
            "src/testing_utils.rs",
        ] {
            assert_eq!(multiplier(path), 1.0, "{path} should be untouched");
        }
    }

    /// The class-based convention is `FooTest` with a capital. A lowercased
    /// compare made every word ending in "test" a test file.
    #[test]
    fn a_word_ending_in_test_is_not_a_test_file() {
        for path in [
            "src/Latest.swift",
            "src/Contest.kt",
            "src/Attest.java",
            "src/Manifest.cs",
            "src/Greatest.scala",
            "src/Request.php",
        ] {
            assert_eq!(multiplier(path), 1.0, "{path} should be untouched");
        }
        // The real convention still counts.
        for path in ["FooTest.java", "src/LoginTests.kt", "AppSpec.swift"] {
            assert_eq!(multiplier(path), 0.3, "{path} should be damped");
        }
    }
}
