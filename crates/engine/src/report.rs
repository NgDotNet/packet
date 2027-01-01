//! Run report formats.
use crate::runner::{Detail, Report, Step};
use std::fmt::Write;

/// Escapes for XML/HTML and drops control characters XML 1.0 forbids.
pub(crate) fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"), '"' => out.push_str("&quot;"), '\'' => out.push_str("&#39;"),
            c if c < ' ' && !matches!(c, '\n' | '\r' | '\t') => {}
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn export(r: &Report, format: &str) -> anyhow::Result<String> {
    Ok(match format {
        "json" => serde_json::to_string_pretty(r)?,
        "junit" => junit(r),
        "html" => html(r),
        "csv" => csv_report(r)?,
        other => anyhow::bail!("unknown report format '{other}' (expected json, junit, html or csv)"),
    })
}

/// Each request is a suite; a transport or script error is its own errored case.
fn junit(r: &Report) -> String {
    let errored = r.steps.iter().filter(|s| s.error.is_some()).count();
    let cases = |s: &Step| s.tests.len() + usize::from(s.error.is_some() || s.tests.is_empty());
    let total: usize = r.steps.iter().map(cases).sum();
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    let _ = writeln!(x, "<testsuites name=\"{}\" tests=\"{total}\" failures=\"{}\" errors=\"{errored}\" time=\"{:.3}\">", esc(&r.collection), r.failed, r.duration_ms / 1000.0);
    for s in &r.steps {
        let failures = s.tests.iter().filter(|t| !t.passed && !t.skipped).count();
        let skipped = s.tests.iter().filter(|t| t.skipped).count();
        let name = esc(&s.name);
        let _ = writeln!(x, "  <testsuite name=\"{name}\" id=\"{}\" tests=\"{}\" failures=\"{failures}\" errors=\"{}\" skipped=\"{skipped}\" time=\"{:.3}\">", s.iteration, cases(s), u8::from(s.error.is_some()), s.ms / 1000.0);
        if let Some(e) = &s.error {
            let _ = writeln!(x, "    <testcase name=\"request\" classname=\"{name}\"><error message=\"{}\"/></testcase>", esc(e));
        } else if s.tests.is_empty() {
            let _ = writeln!(x, "    <testcase name=\"request\" classname=\"{name}\"/>");
        }
        for t in &s.tests {
            let _ = write!(x, "    <testcase name=\"{}\" classname=\"{name}\">", esc(&t.name));
            if t.skipped { x.push_str("<skipped/>"); } else if !t.passed { let _ = write!(x, "<failure message=\"{}\"/>", esc(t.error.as_deref().unwrap_or("failed"))); }
            x.push_str("</testcase>\n");
        }
        x.push_str("  </testsuite>\n");
    }
    x.push_str("</testsuites>\n");
    x
}

fn html(r: &Report) -> String {
    let mut x = format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{0} - run report</title><style>body{{font:14px system-ui,sans-serif;margin:24px}}table{{border-collapse:collapse;width:100%}}th,td{{border:1px solid #ccc;padding:6px 8px;text-align:left;vertical-align:top}}pre{{white-space:pre-wrap;word-break:break-all;max-height:320px;overflow:auto;background:#f6f6f6;padding:6px}}.pass{{color:#187a2f}}.fail{{color:#c0262d}}.skip{{color:#777}}</style></head><body><h1>{0}</h1>", esc(&r.collection));
    let _ = write!(x, "<p>{} requests ({} failed) &middot; tests: <span class=\"pass\">{} passed</span>, <span class=\"fail\">{} failed</span>, <span class=\"skip\">{} skipped</span> &middot; {:.0} ms total, {:.0} ms average</p>", r.requests, r.failed_requests, r.passed, r.failed, r.skipped, r.duration_ms, r.avg_ms);
    if let Some(by) = &r.stopped_by { let _ = write!(x, "<p class=\"fail\">The run was stopped by a script in {}.</p>", esc(by)); }
    x.push_str("<table><tr><th>Iteration</th><th>Request</th><th>Status</th><th>Time</th><th>Size</th><th>Tests</th></tr>");
    for s in &r.steps {
        let _ = write!(x, "<tr><td>{}</td><td><b>{}</b><br>{} {}</td><td>{}</td><td>{:.0} ms</td><td>{} B</td><td>", s.iteration + 1, esc(&s.name), esc(&s.method), esc(&s.url), s.status, s.ms, s.bytes);
        if let Some(e) = &s.error { let _ = write!(x, "<div class=\"fail\">{}</div>", esc(e)); }
        for t in &s.tests {
            let (class, mark) = if t.skipped { ("skip", "SKIP") } else if t.passed { ("pass", "PASS") } else { ("fail", "FAIL") };
            let _ = write!(x, "<div class=\"{class}\">{mark} {}{}</div>", esc(&t.name), t.error.as_deref().map(|e| format!(": {}", esc(e))).unwrap_or_default());
        }
        if let Some(d) = &s.detail { detail(&mut x, d); }
        x.push_str("</td></tr>");
    }
    x.push_str("</table></body></html>\n");
    x
}

fn detail(x: &mut String, d: &Detail) {
    for (title, headers, body) in [("Request", &d.request_headers, &d.request_body), ("Response", &d.response_headers, &d.response_body)] {
        let _ = write!(x, "<details><summary>{title}</summary><pre>");
        for h in headers { let _ = writeln!(x, "{}: {}", esc(&h.key), esc(&h.value)); }
        if !body.is_empty() { let _ = write!(x, "\n{}", esc(body)); }
        x.push_str("</pre></details>");
    }
}

fn csv_report(r: &Report) -> anyhow::Result<String> {
    // Leading =+-@ would be evaluated as a formula by spreadsheets.
    let safe = |s: &str| if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_owned() };
    let mut w = csv::Writer::from_writer(vec![]);
    w.write_record(["iteration", "request", "method", "url", "status", "ms", "bytes", "test", "result", "error"])?;
    for s in &r.steps {
        let base = [(s.iteration + 1).to_string(), safe(&s.name), safe(&s.method), safe(&s.url), s.status.to_string(), format!("{:.1}", s.ms), s.bytes.to_string()];
        let mut row = |test: &str, result: &str, error: &str| w.write_record(base.iter().map(String::as_str).chain([safe(test).as_str(), result, safe(error).as_str()]));
        if s.tests.is_empty() || s.error.is_some() { row("", if s.error.is_some() { "error" } else { "" }, s.error.as_deref().unwrap_or(""))?; }
        for t in &s.tests { row(&t.name, if t.skipped { "skipped" } else if t.passed { "passed" } else { "failed" }, t.error.as_deref().unwrap_or(""))?; }
    }
    Ok(String::from_utf8(w.into_inner()?)?)
}
