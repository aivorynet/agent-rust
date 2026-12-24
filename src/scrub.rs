//! Removes secrets before a capture leaves the process.

use crate::capture::{ExceptionCapture, Variable};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value;

const HIDDEN: &str = "[hidden]";

static SECRET_NAME: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)pass(word|wd|phrase)?$|pwd|secret|token|api_?key|access_?key|private_?key|credential|authorization|cookie|session_?id|dsn$|connection_?string").unwrap()
});

static SECRET_TEXT: Lazy<Vec<(Regex, &'static str)>> = Lazy::new(|| {
    [
        (r"(?i)(\b[a-z][a-z0-9+.-]*://[^\s:/@]*:)[^\s@/]+(@)", "${1}[hidden]${2}"),
        (r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}", "${1} [hidden]"),
        (r#"(?i)\b((?:password|passwd|pwd|secret|token|api_?key)["']?\s*[=:]\s*["']?)[^\s"'&,;}]+"#, "${1}[hidden]"),
        (r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*", HIDDEN),
        (r"\b(?:sk|pk|rk|ghp|gho|ghs|glpat|xox[abpr]|aiv_mon|AKIA)[-_]?[A-Za-z0-9_-]{12,}", HIDDEN),
        (r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)", HIDDEN),
    ]
    .into_iter()
    .map(|(pattern, replacement)| (Regex::new(pattern).unwrap(), replacement))
    .collect()
});

fn scrub_text(text: &str) -> String {
    SECRET_TEXT.iter().fold(text.to_string(), |s, (pattern, replacement)| {
        pattern.replace_all(&s, *replacement).into_owned()
    })
}

pub(crate) fn scrub(capture: &mut ExceptionCapture) {
    capture.message = scrub_text(&capture.message);
    capture.local_variables.values_mut().for_each(scrub_variable);
    for (key, value) in capture.context.iter_mut() {
        scrub_named(key, value);
    }
}

fn scrub_variable(variable: &mut Variable) {
    if SECRET_NAME.is_match(&variable.name) {
        variable.value = HIDDEN.to_string();
        variable.children = None;
        variable.array_elements = None;
        return;
    }
    variable.value = scrub_text(&variable.value);
    variable.children.iter_mut().flat_map(|c| c.values_mut()).for_each(scrub_variable);
    variable.array_elements.iter_mut().flatten().for_each(scrub_variable);
}

fn scrub_named(name: &str, value: &mut Value) {
    if value.is_null() {
        return;
    }
    if SECRET_NAME.is_match(name) {
        *value = Value::String(HIDDEN.to_string());
        return;
    }
    match value {
        Value::String(s) => *s = scrub_text(s),
        Value::Array(items) => items.iter_mut().for_each(|item| scrub_named("", item)),
        Value::Object(map) => map.iter_mut().for_each(|(key, item)| scrub_named(key, item)),
        _ => {}
    }
}

pub(crate) fn scrub_value(mut value: Value) -> Value {
    scrub_named("", &mut value);
    value
}
