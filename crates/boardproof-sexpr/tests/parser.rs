use std::borrow::Cow;

use boardproof_sexpr::{ParseError, SExpr, Span, parse, parse_mm_to_nm};
use proptest::prelude::*;

#[test]
fn retains_source_and_distinguishes_atoms_from_strings() {
    let source = " # comment with )\r\n(foo α \"α\" () (future (nested)) \"a\\n\\\"b\") tail";
    let doc = parse(source).unwrap();
    let mut roots = doc.roots();
    let list = roots.next().unwrap();
    assert!(list.is_list("foo"));
    assert_eq!(list.span(), Span::new(2, 1, source.find("(foo").unwrap()));
    assert_eq!(
        list.raw(),
        &source[source.find("(foo").unwrap()..source.find(" tail").unwrap()]
    );
    let nodes: Vec<_> = list.children().collect();
    assert!(matches!(nodes[1].kind(), SExpr::Atom(Cow::Borrowed("α"))));
    assert!(matches!(nodes[2].kind(), SExpr::String(Cow::Borrowed("α"))));
    assert_eq!(nodes[2].span(), Span::new(2, 8, source.find('"').unwrap()));
    assert_eq!(nodes[3].children().count(), 0);
    assert_eq!(nodes[4].raw(), "(future (nested))");
    assert!(matches!(nodes[5].kind(), SExpr::String(Cow::Owned(value)) if value == "a\n\"b"));
    assert_eq!(nodes[5].raw(), r#""a\n\"b""#);
    assert_eq!(roots.next().unwrap().text(), Some("tail"));
    assert!(roots.next().is_none());
}

#[test]
fn decodes_c_escapes_including_multibyte_utf8() {
    let doc = parse(r#""\101\x42\303\xA9\r\n\t\v\a\b\f\\\q""#).unwrap();
    assert_eq!(
        doc.roots().next().unwrap().text(),
        Some("ABé\r\n\t\x0b\x07\x08\x0c\\\\q")
    );
    assert!(parse(r#""\xff""#).is_err());
}

#[test]
fn reports_the_offending_source_position() {
    for (source, span) in [
        ("(ok)\r\n  )", Span::new(2, 3, 8)),
        ("(\n (x", Span::new(2, 2, 3)),
        ("(α \"unfinished", Span::new(1, 4, 4)),
        ("\"escape\\", Span::new(1, 8, 7)),
    ] {
        assert!(
            matches!(parse(source), Err(ParseError::Syntax { span: actual, .. }) if actual == span)
        );
    }
}

#[test]
fn deeply_nested_success_and_error_paths_are_stack_safe() {
    let depth = 75_000;
    let mut source = "(".repeat(depth);
    source.push_str(&")".repeat(depth));
    let doc = parse(&source).unwrap();
    let mut node = doc.roots().next().unwrap();
    for _ in 1..depth {
        node = node.children().next().unwrap();
    }
    assert_eq!(node.raw(), "()");
    drop(doc);
    source.pop();
    assert!(parse(&source).is_err());
}

#[test]
fn exact_decimal_boundaries() {
    for (input, value) in [
        ("-9223372036854.775808", i64::MIN),
        ("9223372036854.775807", i64::MAX),
        ("+.000001000", 1),
        ("-0.000", 0),
        ("0001.", 1_000_000),
    ] {
        assert_eq!(parse_mm_to_nm(input), Ok(value));
    }
    for input in ["", "+", ".", "-.", "1e-6", "NaN", "0.1.2", " 1", "--1"] {
        assert_eq!(parse_mm_to_nm(input), Err(ParseError::InvalidDecimal));
    }
    assert_eq!(parse_mm_to_nm(".0000001"), Err(ParseError::SubNanometer));
    assert_eq!(
        parse_mm_to_nm("-9223372036854.775809"),
        Err(ParseError::Overflow)
    );
    assert_eq!(
        parse_mm_to_nm("9223372036854.775808"),
        Err(ParseError::Overflow)
    );
}

fn format_nm(n: i128) -> String {
    let magnitude = n.unsigned_abs();
    let sign = if n < 0 { "-" } else { "" };
    format!(
        "{sign}{}.{:06}",
        magnitude / 1_000_000,
        magnitude % 1_000_000
    )
}

proptest! {
    #[test]
    fn coordinates_round_trip(n in any::<i64>()) {
        prop_assert_eq!(parse_mm_to_nm(&format_nm(n.into())), Ok(n));
    }

    #[test]
    fn overflow_is_detected_on_both_sides(distance in 1..=u64::MAX) {
        for value in [i128::from(i64::MAX) + i128::from(distance), i128::from(i64::MIN) - i128::from(distance)] {
            prop_assert_eq!(parse_mm_to_nm(&format_nm(value)), Err(ParseError::Overflow));
        }
    }
}
