//! Render only the queued review event. The submission may already have
//! changed by the time its ten-minute notification window closes.
use super::*;

#[derive(sqlx::FromRow, Default)]
pub(super) struct Notice {
    pub id: i32,
    pub event_key: String,
    pub channel: String,
    pub recipient_id: Option<i32>,
    pub subject: String,
    pub body: String,
    pub result_snapshot: Value,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn number(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|n| *n > 0)
}

fn event(snapshot: &Value, rejected: bool) -> Option<(String, String)> {
    let id = number(&snapshot["id"])?;
    let revision = number(&snapshot["revision"])?;
    let title = format!("你的资料投稿 #{id}（第 {revision} 版）");
    if rejected {
        let reason = snapshot["rejection_reason"].as_str()?;
        let body = format!("{title} 未通过审核，已退回修改。理由：{reason}");
        let html = escape(&body);
        Some((body, html))
    } else {
        let path = snapshot["target_path"].as_str()?;
        let url = escape(&upload::resource_url(path));
        let prefix = format!("{title} 已审核通过并成功发布到 ");
        Some((
            format!("{prefix}{path}。"),
            format!("{prefix}<a href=\"{url}\">{}</a>。", escape(path)),
        ))
    }
}

// Rows arrive in event id order. Only consecutive equal outcomes share a heading.
pub(super) fn batch(rows: &[Notice]) -> (String, String, String) {
    let mut lines = Vec::with_capacity(rows.len());
    let mut html = String::from("<html><body>");
    let mut previous = None;
    for row in rows {
        use status::UploadEvent;
        let outcome = match row.result_snapshot["result"]
            .as_str()
            .and_then(|s| s.parse().ok())
        {
            Some(UploadEvent::Approved) => Some(false),
            Some(UploadEvent::Rejected) => Some(true),
            _ => None,
        };
        let rejected = outcome.unwrap_or_else(|| row.event_key.contains(":rejected:"));
        if previous != Some(rejected) {
            let label = if rejected {
                "[审核拒绝]"
            } else {
                "[审核通过]"
            };
            lines.push(label.to_owned());
            html.push_str(&format!("<h2>{label}</h2>"));
            if rejected {
                let url = format!(
                    "{}/upload",
                    env("FRONTEND_URL", "http://localhost:5173").trim_end_matches('/')
                );
                lines.push(format!("可在{url}修改后重新提交"));
                let link = escape(&url);
                html.push_str(&format!(
                    "<p>可在<a href=\"{link}\">{link}</a>修改后重新提交</p>"
                ));
            }
            previous = Some(rejected);
        }
        let (text, rich) = outcome
            .and_then(|v| event(&row.result_snapshot, v))
            .unwrap_or_else(|| (row.body.clone(), escape(&row.body)));
        lines.push(text);
        html.push_str("<p>");
        html.push_str(&rich);
        html.push_str("</p>");
    }
    html.push_str("</body></html>");
    (
        format!("{} 资料投稿审核结果", env("WEBSITE_NAME", "本站")),
        lines.join("\n"),
        html,
    )
}

#[test]
fn review_order_links_and_legacy_fallback() {
    let (subject, text, html) = batch(&[
        Notice {
            result_snapshot: json!({"id":41,"revision":1,"result":"rejected","rejection_reason":"补充 <script>课程</script> 信息"}),
            ..Default::default()
        },
        Notice {
            result_snapshot: json!({"id":"41","revision":"2","result":"approved","target_path":"/课程/approved & original"}),
            ..Default::default()
        },
        Notice {
            event_key: "old:rejected:email".into(),
            body: "历史 <旧理由>".into(),
            ..Default::default()
        },
        Notice {
            event_key: "old:rejected:email".into(),
            body: "另一份历史理由".into(),
            ..Default::default()
        },
    ]);
    assert!(subject.contains("资料投稿审核结果"));
    assert!(text.contains(
        "补充 <script>课程</script> 信息\n[审核通过]\n你的资料投稿 #41（第 2 版） 已审核通过"
    ));
    assert!(text.ends_with("历史 <旧理由>\n另一份历史理由"));
    assert_eq!(text.matches("[审核拒绝]").count(), 2);
    assert!(!html.contains("<script>"));
    assert!(html.contains("&lt;旧理由&gt;"));
    assert!(html.contains(
        "/disk/%E8%AF%BE%E7%A8%8B/approved%20%26%20original\">/课程/approved &amp; original</a>"
    ));
    assert!(html.contains("/upload\""));
}
