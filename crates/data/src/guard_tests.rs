use super::*;

#[test]
fn only_read_statements_pass() {
    for ok in ["select 1", "  -- c\n (SELECT 1)", "/* drop */ with a as (select 1) select * from a", "show tables", "explain select 1"] {
        assert!(require_read_statement(ok).is_ok(), "{ok}");
    }
    for bad in [
        "commit", "set transaction read write", "copy (select 1) to program 'id'", "call p()",
        "-- select\ndelete from t", "select * from t into outfile '/tmp/x'", "",
    ] {
        assert!(require_read_statement(bad).is_err(), "{bad}");
    }
}

#[test]
fn secrets_are_replaced_in_both_spellings() {
    let s = secrets("postgres://bob:a%40b@host/db");
    let e = scrub(anyhow::anyhow!("bob a@b a%40b"), &s);
    assert_eq!(e.to_string(), "*** *** ***");
}
