use super::*;

fn os(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

#[test]
fn cli_defaults_to_289_and_accepts_377_flag_forms() {
    assert_eq!(
        parse_args(os(&[])).unwrap(),
        CliArgs {
            revision: Revision::R289,
            input_path: None,
        }
    );
    assert_eq!(
        parse_args(os(&["queries.jsonl"])).unwrap(),
        CliArgs {
            revision: Revision::R289,
            input_path: Some(PathBuf::from("queries.jsonl")),
        }
    );
    assert_eq!(
        parse_args(os(&["--revision", "377", "queries.jsonl"])).unwrap(),
        CliArgs {
            revision: Revision::R377,
            input_path: Some(PathBuf::from("queries.jsonl")),
        }
    );
    assert_eq!(
        parse_args(os(&["queries.jsonl", "--revision=377"])).unwrap(),
        CliArgs {
            revision: Revision::R377,
            input_path: Some(PathBuf::from("queries.jsonl")),
        }
    );
    assert_eq!(
        parse_args(os(&["--revision=289"])).unwrap(),
        CliArgs {
            revision: Revision::R289,
            input_path: None,
        }
    );
}

#[test]
fn cli_refuses_invalid_duplicate_or_unknown_revision_options() {
    assert!(parse_args(os(&["--revision"])).is_err());
    assert!(parse_args(os(&["--revision", "274"])).is_err());
    assert!(parse_args(os(&["--revision=abc"])).is_err());
    assert!(parse_args(os(&["--revision", "289", "--revision", "377"])).is_err());
    assert!(parse_args(os(&["--unknown"])).is_err());
    assert!(parse_args(os(&["a.jsonl", "b.jsonl"])).is_err());
}
