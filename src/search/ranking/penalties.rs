use crate::search::types::Chunk;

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
        || is_test_file(file);

    if peripheral || file.ends_with(".d.ts") {
        0.3
    } else {
        1.0
    }
}

/// Test files by name, across the languages this tool indexes. Anchored on the
/// file name, so `contest.py` is not a test and `tests/` is handled by the
/// directory check.
fn is_test_file(file: &str) -> bool {
    if file.starts_with("test_") || file.starts_with("tests_") {
        return true;
    }
    if file.contains(".test.") || file.contains(".spec.") || file.contains(".stories.") {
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
        if file.ends_with(suffix) {
            return true;
        }
    }
    // Class-based test naming: FooTest.java, FooTests.kt/swift/cs/scala.
    let Some((stem, extension)) = file.rsplit_once('.') else {
        return false;
    };
    if !matches!(
        extension,
        "java" | "kt" | "swift" | "cs" | "scala" | "dart" | "php"
    ) {
        return false;
    }
    stem.ends_with("test")
        || stem.ends_with("tests")
        || stem.ends_with("spec")
        || stem.ends_with("suite")
}

/// Penalty for text that describes code rather than being it — launchers, build
/// metadata, and documentation — applied only to natural-language questions.
///
/// Documentation wins such queries on vocabulary alone: a README or a design
/// note repeats the words a question uses. What the reader wants is the code
/// being described. Symbol lookups and session messages are exempt.
pub fn noise_multiplier(chunk: &Chunk, natural_language: bool, metadata_penalty: bool) -> f32 {
    let base = multiplier(&chunk.file_path);
    if !natural_language
        || !metadata_penalty
        || chunk.source_type == crate::search::types::SourceType::Session
    {
        return base;
    }
    let ext = std::path::Path::new(&chunk.file_path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if matches!(
        ext,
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
        base * 0.5
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chunk(path: &str, source_type: crate::search::types::SourceType) -> Chunk {
        Chunk {
            file_path: path.into(),
            source_type,
            content: "example".into(),
            start_line: 1,
            end_line: 1,
            language: None,
        }
    }
    #[test]
    fn documentation_is_damped_for_questions_only() {
        let readme = chunk("README.md", crate::search::types::SourceType::Code);
        assert_eq!(noise_multiplier(&readme, true, true), 0.5);
        assert_eq!(
            noise_multiplier(&readme, false, true),
            1.0,
            "symbol lookups"
        );
        assert_eq!(noise_multiplier(&readme, true, false), 1.0, "ablated");
    }

    #[test]
    fn metadata_is_nl_only_and_ablatable() {
        let desktop = chunk("project.desktop", crate::search::types::SourceType::Code);
        assert_eq!(noise_multiplier(&desktop, true, true), 0.5);
        assert_eq!(noise_multiplier(&desktop, true, false), 1.0);
        assert_eq!(noise_multiplier(&desktop, false, true), 1.0);
        assert_eq!(
            noise_multiplier(
                &chunk("src/main.rs", crate::search::types::SourceType::Code),
                true,
                true
            ),
            1.0
        );
        assert_eq!(
            noise_multiplier(
                &chunk("day.jsonl", crate::search::types::SourceType::Session),
                true,
                true
            ),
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
}
