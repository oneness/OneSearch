# SPDX-License-Identifier: Apache-2.0
"""The reading half of a small report tool.

Pytest collects ``test_`` functions from any module it is pointed at, so tests
live in the same file as the code: the shape this corpus exists for. A name
prefixed ``test_`` is a convention of the test runner, not a property of the
file, so the path rules cannot see it.
"""

HEADER_MARK = "#"


def parse_header(line):
    """Strips the leading comment marker and the surrounding space from a
    header line, returning an empty string when there is nothing but the mark.
    """
    stripped = line.strip()
    if not stripped.startswith(HEADER_MARK):
        return stripped
    return stripped[len(HEADER_MARK) :].strip()


def split_sections(text):
    """Splits a whole document into sections at every header line, returning a
    list of (title, body) pairs in the order they appear.
    """
    sections = []
    title = ""
    body = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith(HEADER_MARK):
            if title or body:
                sections.append((title, "\n".join(body).strip()))
            title = parse_header(stripped)
            body = []
        else:
            body.append(line)
    if title or body:
        sections.append((title, "\n".join(body).strip()))
    return sections


def test_parse_header_strips_the_comment_marker():
    assert parse_header("# Title") == "Title"


def test_parse_header_returns_empty_for_a_bare_marker():
    assert parse_header("#") == ""


def test_split_sections_keeps_titles_in_order():
    sections = split_sections("# A\none\n# B\ntwo\n")
    assert [title for title, _ in sections] == ["A", "B"]
