//! OpenAPI governance, collection checks, secret scanning and response validation.

mod collection;
mod openapi;
mod ruleset;
mod secrets;
mod validate;

pub use collection::collection;
pub use openapi::openapi;
pub use secrets::{SecretHit, scan_secrets};
pub use validate::{drift, validate_response};

#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Severity { Error, Warning, Info, Hint }
#[derive(Clone, Debug)] pub struct Finding { pub rule: String, pub severity: Severity, pub message: String, /** JSON pointer or request id */ pub path: String, pub line: Option<usize> }

fn finding(rule: &str, severity: Severity, message: impl Into<String>, path: impl Into<String>) -> Finding {
    Finding { rule: rule.into(), severity, message: message.into(), path: path.into(), line: None }
}

fn ptr(base: &str, seg: &str) -> String {
    format!("{base}/{}", seg.replace('~', "~0").replace('/', "~1"))
}
