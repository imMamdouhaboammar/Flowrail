use flowrail_core::grep::{CorridorGrep, GrepMode};
use std::fs;
use std::path::PathBuf;

fn write_sample(dir_name: &str, content: &str) -> (PathBuf, PathBuf) {
    let temp_dir = std::env::temp_dir().join(format!("{dir_name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();
    let sample_file = temp_dir.join("sample.ts");
    fs::write(&sample_file, content).unwrap();
    (temp_dir, sample_file)
}

#[test]
fn test_grep_definitions_only() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("service.ts");
    let content = r#"
import { Logger } from "./logger";

export interface ServiceContract {
  run(): void;
}

// Helper comment
export function executeService() {
  const result = runCalculation();
  return result;
}

function helperInternal() {
  console.log("running");
}
"#;
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "Service",
        true, // definitions_only
        None,
        1,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.files.len(), 1);
    let matched_lines: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();

    // Should match `export interface ServiceContract` and `export function executeService`
    assert_eq!(matched_lines.len(), 2);
    assert!(
        matched_lines[0]
            .content
            .contains("interface ServiceContract")
    );
    assert!(matched_lines[1].content.contains("function executeService"));

    let formatted = CorridorGrep::format_report_compact(&report);
    assert!(formatted.contains("[DEF]"));
    assert!(formatted.contains("service.ts"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_caps_single_dense_file() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_single");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("service.ts");
    let content = "const a = \"needle\";\nconst b = \"needle\";\nconst c = \"needle\";\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        false,
        Some(true),
        0,
        1,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    assert_eq!(report.files.len(), 1);
    let matched: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].line_number, 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_is_global_across_files() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_multi");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let file_a = temp_dir.join("a.ts");
    fs::write(&file_a, "needle one\nneedle two\n").unwrap();
    let file_b = temp_dir.join("b.ts");
    fs::write(&file_b, "needle three\nneedle four\n").unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        &[file_a, file_b],
        "needle",
        false,
        Some(true),
        0,
        3,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 3);
    assert_eq!(report.files.len(), 2);
    let count_matches = |idx: usize| {
        report.files[idx]
            .lines
            .iter()
            .filter(|l| l.is_match)
            .count()
    };
    assert_eq!(count_matches(0), 2);
    assert_eq!(count_matches(1), 1);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_with_definitions_only() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_defs");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("defs.ts");
    let content = "const needlePlain = 1;\nexport function needleFirst() {}\nexport function needleSecond() {}\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        true, // definitions_only
        Some(true),
        0,
        1,
        None,
    )
    .unwrap();

    // The non-definition hit must not consume the budget, and the second
    // definition must be cut off by the limit.
    assert_eq!(report.total_matches, 1);
    let matched: Vec<_> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .collect();
    assert_eq!(matched.len(), 1);
    assert!(matched[0].content.contains("needleFirst"));

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_max_matches_context_stays_with_retained_match() {
    let temp_dir = std::env::temp_dir().join("flowrail_grep_test_max_context");
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).unwrap();

    let sample_file = temp_dir.join("ctx.ts");
    let content = "line zero\nneedle here\nline two\nline three needle\nline four\n";
    fs::write(&sample_file, content).unwrap();

    let report = CorridorGrep::search(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "needle",
        false,
        Some(true),
        1, // context_lines
        1, // max_matches
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    let lines = &report.files[0].lines;
    // Only the retained match (line 2) and its context window (lines 1-3) appear;
    // the excluded match on line 4 contributes nothing.
    let numbers: Vec<usize> = lines.iter().map(|l| l.line_number).collect();
    assert_eq!(numbers, vec![1, 2, 3]);
    let matched: Vec<_> = lines.iter().filter(|l| l.is_match).collect();
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].line_number, 2);

    let _ = fs::remove_dir_all(&temp_dir);
}

fn write_dense_hit_files(temp_dir: &std::path::Path) -> Vec<PathBuf> {
    // Each file alone nearly reaches the small limit used below, so the scan
    // order decides which files make the returned subset.
    let body = "needle one\nneedle two\nneedle three\n";
    let mut paths = Vec::new();
    for name in ["a_first.ts", "b_second.ts", "c_third.ts"] {
        let path = temp_dir.join(name);
        fs::write(&path, body).unwrap();
        paths.push(path);
    }
    paths
}

struct GrepOrderingFixture(PathBuf);

impl GrepOrderingFixture {
    fn new(case: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("flowrail_grep_{case}_{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for GrepOrderingFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn test_grep_limited_results_stable_across_input_orders() {
    let fixture = GrepOrderingFixture::new("order");
    let temp_dir = &fixture.0;
    let files = write_dense_hit_files(temp_dir);

    let orders: Vec<Vec<PathBuf>> = vec![
        files.clone(),
        files.iter().rev().cloned().collect(),
        vec![files[1].clone(), files[2].clone(), files[0].clone()],
    ];

    let mut formatted_reports = Vec::new();
    for order in &orders {
        let report =
            CorridorGrep::search(temp_dir, order, "needle", false, None, 0, 4, None).unwrap();
        formatted_reports.push(CorridorGrep::format_report_compact(&report));
    }

    assert_eq!(formatted_reports[0], formatted_reports[1]);
    assert_eq!(formatted_reports[0], formatted_reports[2]);

    // Canonical subset: sorted path order fills the limit from a_first.ts on.
    let report = CorridorGrep::search(temp_dir, &files, "needle", false, None, 0, 4, None).unwrap();
    let names: Vec<&str> = report.files.iter().map(|f| f.file_path.as_str()).collect();
    assert_eq!(names, ["a_first.ts", "b_second.ts"]);
    assert_eq!(report.total_matches, 4);
}

#[test]
fn test_grep_duplicate_input_paths_scanned_once() {
    let fixture = GrepOrderingFixture::new("dedup");
    let temp_dir = &fixture.0;
    let files = write_dense_hit_files(temp_dir);

    let with_dup = vec![files[0].clone(), files[0].clone(), files[1].clone()];
    let report =
        CorridorGrep::search(temp_dir, &with_dup, "needle", false, None, 0, 30, None).unwrap();

    let names: Vec<&str> = report.files.iter().map(|f| f.file_path.as_str()).collect();
    assert_eq!(names, ["a_first.ts", "b_second.ts"]);
    assert_eq!(report.total_matches, 6);
}

// APFS on macOS enforces valid UTF-8 filenames and rejects raw 0xFF/0xFE bytes with EILSEQ.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn test_grep_distinct_paths_are_not_deduplicated_by_lossy_display() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let root = std::env::temp_dir().join(format!(
        "flowrail_grep_path_identity_{}",
        std::process::id()
    ));
    fs::create_dir_all(&root).unwrap();
    let a = PathBuf::from(OsString::from_vec(b"entry-\xff.ts".to_vec()));
    let b = PathBuf::from(OsString::from_vec(b"entry-\xfe.ts".to_vec()));
    fs::write(root.join(&a), "const shared = 1;\n").unwrap();
    fs::write(root.join(&b), "const shared = 2;\n").unwrap();
    let report = CorridorGrep::search(&root, &[a, b], "shared", false, None, 0, 10, None);
    fs::remove_dir_all(root).unwrap();
    assert_eq!(report.unwrap().total_matches, 2);
}

#[test]
fn test_grep_regex_alternation_finds_both_lines() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_regex_alt", "foo\nbar\nbaz\n");

    let report = CorridorGrep::search_with_mode(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo|bar",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 2);
    let matched: Vec<&str> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(matched, vec!["foo", "bar"]);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_literal_mode_matches_exact_pipe_text() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_literal_pipe", "foo\nbar\nfoo|bar\n");

    let report = CorridorGrep::search_with_mode(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo|bar",
        GrepMode::Literal,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();

    assert_eq!(report.total_matches, 1);
    let matched: Vec<&str> = report.files[0]
        .lines
        .iter()
        .filter(|l| l.is_match)
        .map(|l| l.content.as_str())
        .collect();
    assert_eq!(matched, vec!["foo|bar"]);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_invalid_regex_returns_actionable_error() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_bad_regex", "foo\n");

    let result = CorridorGrep::search_with_mode(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo(",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    );

    let err = result.expect_err("malformed regex must error, not silently match literally");
    let message = format!("{err}");
    assert!(message.contains("Invalid regex"), "got: {message}");
    assert!(message.contains("foo("), "got: {message}");

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn test_grep_regex_smart_case_and_explicit_case_flag() {
    let (temp_dir, sample_file) = write_sample("flowrail_grep_regex_case", "FOO\nfoo\n");

    // Smart case: all-lowercase query searches case-insensitively.
    let report = CorridorGrep::search_with_mode(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo",
        GrepMode::Regex,
        false,
        None,
        0,
        20,
        None,
    )
    .unwrap();
    assert_eq!(report.total_matches, 2);

    // Explicit case-sensitive flag is honored in regex mode.
    let report = CorridorGrep::search_with_mode(
        &temp_dir,
        std::slice::from_ref(&sample_file),
        "foo",
        GrepMode::Regex,
        false,
        Some(true),
        0,
        20,
        None,
    )
    .unwrap();
    assert_eq!(report.total_matches, 1);

    let _ = fs::remove_dir_all(&temp_dir);
}
