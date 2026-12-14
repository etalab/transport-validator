use std::process::Command;

fn validate(input: &str, flags: &[&str], expected: i32) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_main"))
        .args(["--input", input])
        .args(flags)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(expected),
        "{input} {flags:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn exit_status_uses_all_issues_even_when_the_report_is_truncated() {
    for input in [
        "test_data/stop_times_increase",
        "test_data/agency_multiple",
        "test_data/invalid_stop_file",
    ] {
        // Use the full report as the oracle: a rule's severity can change.
        let full = validate(input, &[], 0);
        let has_error = full["validations"]
            .as_object()
            .unwrap()
            .values()
            .any(|group| {
                group
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|issue| issue["severity"] == "Fatal" || issue["severity"] == "Error")
            });
        let report = validate(input, &["--max-issues", "0"], 0);
        for (flag, status) in [
            ("--fail-on-errors", i32::from(has_error)),
            ("--fail-on-warnings", 1),
        ] {
            let actual = validate(input, &[flag, "--max-issues", "0"], status);
            assert_eq!(actual["validations"], report["validations"]);
            assert_eq!(
                actual["metadata"]["issues_count"],
                report["metadata"]["issues_count"]
            );
        }
    }
}

#[test]
fn unreadable_input_still_produces_a_fatal_report() {
    let report = validate(
        "test_data/does-not-exist.zip",
        &["--fail-on-errors", "--max-issues", "0"],
        1,
    );
    assert_eq!(
        report["validations"]["InvalidArchive"][0]["severity"],
        "Fatal"
    );
}
