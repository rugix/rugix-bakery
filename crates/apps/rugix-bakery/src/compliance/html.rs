//! Self-contained report. Escape all build data, including project policy text.

use std::fmt::Write;

use crate::config::compliance::ComplianceReport;
use crate::config::sources::SourceContent;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn render(report: &ComplianceReport) -> String {
    let mut out = String::from(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Release evidence</title><style>body{font:16px/1.5 system-ui;margin:4% auto;max-width:76rem;padding:1rem;color:#17233a}h1,h2{color:#165a57}table{border-collapse:collapse;width:100%;margin-bottom:2rem}th,td{text-align:left;vertical-align:top;padding:.6rem;border-bottom:1px solid #ccc;overflow-wrap:anywhere}th{background:#e8f4f2}code{font-size:.8rem}a{color:#005d8a}</style>"#,
    );
    let ctx = &report.context;
    write!(out,"<h1>{} · {}</h1><p>{} · {} components · {} files · {} policy errors</p><p>These checks describe available evidence. Legal review remains a separate step.</p>",escape(&ctx.system),escape(&ctx.release_version),ctx.architecture.as_str(),report.inventory.components.len(),report.files,report.errors).unwrap();
    out.push_str("<h2>Release evidence</h2>");
    for name in super::EVIDENCE {
        write!(out, "<a href=\"{name}\">{name}</a> ").unwrap();
    }
    out.push_str(
        "<h2>Findings and decisions</h2><table><tr><th>Result<th>Subject<th>Evidence and review",
    );
    for finding in &report.findings {
        let result = if finding.review.is_some() {
            "Reviewed".into()
        } else {
            format!("{:?}", finding.severity)
        };
        write!(
            out,
            "<tr><td>{result}<br>{}<td>{} {}<td>{}<br><code>{}</code>",
            escape(&finding.code),
            escape(&finding.subject),
            escape(&finding.version),
            escape(&finding.detail),
            escape(&finding.evidence)
        )
        .unwrap();
        if let Some(review) = &finding.review {
            write!(
                out,
                "<br>{} {}",
                escape(&review.reason),
                escape(review.license.as_deref().unwrap_or(""))
            )
            .unwrap();
        }
    }
    out.push_str("</table><h2>License conclusions</h2><table><tr><th>Expression<th>Components");
    for (name, count) in &report.licenses {
        write!(out, "<tr><td>{}<td>{count}", escape(name)).unwrap();
    }
    out.push_str("</table><h2>Components</h2><table><tr><th>Name<th>Version<th>Origin<th>Sources");
    for entry in &report.inventory.components {
        let c = &entry.component;
        write!(
            out,
            "<tr><td>{}<td>{}<td>{}<td>",
            escape(&c.name),
            escape(&c.version),
            escape(&entry.origin)
        )
        .unwrap();
        for id in &entry.source_ids {
            let status = match report
                .sources
                .sources
                .iter()
                .find(|s| &s.id == id)
                .map(|s| &s.content)
            {
                Some(SourceContent::Included(included)) => {
                    format!("{} files", included.files.len())
                }
                Some(SourceContent::Exempt(exemption)) => {
                    format!("Exempt · {}", escape(&exemption.reason))
                }
                None => "Missing".into(),
            };
            write!(
                out,
                "{} {} · {status}<br>",
                escape(&id.name),
                escape(&id.version)
            )
            .unwrap();
        }
    }
    out.push_str("</table></html>");
    out
}
