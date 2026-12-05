#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use grit::serve3::Server;
use grit::serve3::errors::Code;
use grit::serve3::schema::{Check, KEYWORDS, checked};
use grit::wire::{Json, read, written};

fn refusal(schema: &str, arguments: &str) -> Option<(Code, String)> {
    checked(
        "test",
        &read(schema).unwrap(),
        &read(arguments).unwrap(),
        Check::Whole,
    )
    .err()
    .map(|refused| (refused.code, refused.field))
}

const BOXED: &str = r#"{"type":"object","properties":{"form":{"type":"string","enum":["dense","absorbed","tiles"],"default":"dense"},"from":{"type":"array"},"to":{"type":"array"}},"required":[],"additionalProperties":false,"if":{"required":["form"],"properties":{"form":{"enum":["absorbed","tiles"]}}},"else":{"required":["from","to"]}}"#;

#[test]
fn the_conditional_keywords_are_read_by_the_validator() {
    for key in ["if", "then", "else", "allOf"] {
        assert!(KEYWORDS.contains(&key), "{key}");
    }
}

#[test]
fn a_box_form_without_its_box_is_refused_by_the_schema() {
    let missing_from = Some((Code::Malformed, "$.from".to_owned()));
    assert_eq!(refusal(BOXED, r#"{"to":[1,1,1]}"#), missing_from);
    assert_eq!(refusal(BOXED, "{}"), missing_from);
    assert_eq!(
        refusal(BOXED, r#"{"form":"dense","to":[1,1,1]}"#),
        missing_from
    );
    assert_eq!(
        refusal(BOXED, r#"{"form":"dense","from":[0,0,0]}"#),
        Some((Code::Malformed, "$.to".to_owned()))
    );
    assert_eq!(
        refusal(BOXED, r#"{"form":"dense","from":[0,0,0],"to":[1,1,1]}"#),
        None
    );
}

#[test]
fn an_absorbed_or_tiles_read_needs_no_box() {
    assert_eq!(refusal(BOXED, r#"{"form":"absorbed"}"#), None);
    assert_eq!(refusal(BOXED, r#"{"form":"tiles"}"#), None);
}

#[test]
fn an_if_that_fails_takes_else_and_then_refuses_at_its_own_path() {
    let schema = r#"{"type":"object","properties":{"a":{"type":"integer"},"b":{"type":"integer"},"c":{"type":"integer"}},"required":[],"additionalProperties":false,"allOf":[{"if":{"required":["a"]},"then":{"required":["b"]}},{"if":{"properties":{"a":{"enum":[1]}}},"then":{"required":["c"]},"else":{"properties":{"c":{"enum":[7]}}}}]}"#;
    assert_eq!(
        refusal(schema, r#"{"a":2}"#),
        Some((Code::Malformed, "$.b".to_owned()))
    );
    assert_eq!(
        refusal(schema, r#"{"a":1,"b":0}"#),
        Some((Code::Malformed, "$.c".to_owned()))
    );
    assert_eq!(
        refusal(schema, r#"{"a":2,"b":0,"c":5}"#),
        Some((Code::Malformed, "$.c".to_owned()))
    );
    assert_eq!(refusal(schema, r#"{"a":2,"b":0,"c":7}"#), None);
    assert_eq!(refusal(schema, r#"{"c":7}"#), None);
    assert_eq!(
        refusal(schema, "{}"),
        Some((Code::Malformed, "$.c".to_owned())),
        "an if of properties alone holds when the property is missing"
    );
}

fn called(server: &mut Server<'_>, arguments: &str) -> Json {
    let line = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{{\"name\":\"grit_world_read\",\"arguments\":{arguments}}}}}"
    );
    let got = server.heard(&line).unwrap();
    got.get("result")
        .and_then(|one| one.get("structuredContent"))
        .cloned()
        .unwrap_or_else(|| panic!("{}", written(&got)))
}

fn told(answer: &Json, key: &str) -> String {
    answer
        .get(key)
        .and_then(Json::text)
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn the_read_schema_refuses_a_box_form_without_its_box_before_any_world() {
    let mut server = Server::new(None);
    for (arguments, field) in [
        (r#"{"world":1,"to":[1,1,1]}"#, "$.from"),
        (r#"{"world":1}"#, "$.from"),
        (r#"{"world":1,"current":true,"mark":true}"#, "$.from"),
        (r#"{"world":1,"form":"set","from":[0,0,0]}"#, "$.to"),
    ] {
        let answer = called(&mut server, arguments);
        assert_eq!(told(&answer, "code"), "malformed", "{arguments}");
        assert_eq!(told(&answer, "field"), field, "{arguments}");
    }
    for arguments in [
        r#"{"world":1,"form":"absorbed"}"#,
        r#"{"world":1,"form":"tiles"}"#,
    ] {
        let answer = called(&mut server, arguments);
        assert_ne!(told(&answer, "code"), "malformed", "{arguments}");
        assert_eq!(told(&answer, "field"), "$.world", "{arguments}");
    }
}
