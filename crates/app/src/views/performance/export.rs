//! Report files for a load test.
use super::Saved;
use std::fmt::Write;

pub fn text(s: &Saved, format: &str) -> anyhow::Result<String> {
    Ok(match format {
        "json" => serde_json::to_string_pretty(s)?,
        "csv" => csv(s),
        "html" => html(s),
        other => anyhow::bail!("unknown report format '{other}'"),
    })
}

fn quote(v: &str) -> String {
    // Leading =+-@ would be evaluated as a formula by spreadsheets.
    let v = if v.starts_with(['=', '+', '-', '@']) { format!("'{v}") } else { v.to_owned() };
    format!("\"{}\"", v.replace('"', "\"\""))
}

fn csv(s: &Saved) -> String {
    let mut o = String::from("request,count,errors,min_ms,avg_ms,p90_ms,p95_ms,p99_ms,max_ms\n");
    for r in &s.report.requests {
        let _ = writeln!(o, "{},{},{},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1}", quote(&r.name), r.count, r.errors, r.min_ms, r.avg_ms, r.p90_ms, r.p95_ms, r.p99_ms, r.max_ms);
    }
    o.push_str("\nt_s,users,rps,avg_ms,p90_ms,p95_ms,p99_ms,error_pct\n");
    for x in &s.report.samples {
        let _ = writeln!(o, "{:.0},{},{:.1},{:.1},{:.1},{:.1},{:.1},{:.2}", x.t_s, x.users, x.rps, x.avg_ms, x.p90_ms, x.p95_ms, x.p99_ms, x.error_pct);
    }
    o
}

fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

fn html(s: &Saved) -> String {
    let r = &s.report;
    let mut o = format!("<!doctype html><html><head><meta charset=\"utf-8\"><title>{0} - load test</title><style>body{{font:14px system-ui,sans-serif;margin:24px}}table{{border-collapse:collapse}}th,td{{border:1px solid #ccc;padding:5px 10px;text-align:right}}td:first-child{{text-align:left}}.fail{{color:#c0262d}}.pass{{color:#187a2f}}</style></head><body><h1>{0}</h1>", esc(&s.name));
    let _ = write!(o, "<p>{} virtual users, {:.0} s, {} requests, {} errors, {:.1} requests/s</p>", s.users, r.duration_s, r.total, r.errors, r.total as f64 / r.duration_s.max(0.001));
    if r.breaches.is_empty() { o.push_str("<p class=\"pass\">All pass criteria met.</p>"); }
    for b in &r.breaches { let _ = write!(o, "<p class=\"fail\">{}</p>", esc(b)); }
    o.push_str("<table><tr><th>Request</th><th>Count</th><th>Errors</th><th>Min</th><th>Avg</th><th>p90</th><th>p95</th><th>p99</th><th>Max</th></tr>");
    for q in &r.requests {
        let _ = write!(o, "<tr><td>{}</td><td>{}</td><td>{}</td><td>{:.0}</td><td>{:.0}</td><td>{:.0}</td><td>{:.0}</td><td>{:.0}</td><td>{:.0}</td></tr>", esc(&q.name), q.count, q.errors, q.min_ms, q.avg_ms, q.p90_ms, q.p95_ms, q.p99_ms, q.max_ms);
    }
    o.push_str("</table></body></html>\n");
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use packet_engine::perf;

    #[test]
    fn exports_escape_request_names() {
        let report = perf::Report { requests: vec![perf::PerRequest { name: "=<b>\"x\"".into(), count: 1, ..Default::default() }], total: 1, ..Default::default() };
        let s = Saved { id: "a".into(), name: "<c>".into(), at_ms: 0, profile: perf::Profile::Fixed, users: 1, report };
        assert!(text(&s, "csv").unwrap().contains("\"'=<b>\"\"x\"\"\""));
        let h = text(&s, "html").unwrap();
        assert!(h.contains("&lt;c&gt;") && !h.contains("<b>"));
        assert!(serde_json::from_str::<Saved>(&text(&s, "json").unwrap()).is_ok());
        assert!(text(&s, "pdf").is_err());
    }
}
