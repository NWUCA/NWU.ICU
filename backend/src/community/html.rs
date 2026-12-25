//! Parse fragments with an HTML5 parser and emit only supported elements.
//! Never serialize arbitrary source attributes, even for administrator posts.
use super::*;
use scraper::{ElementRef, Html};
use std::fmt::Write;
use uuid::Uuid;

fn escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}
fn anchor(out: &mut String, href: &str) -> bool {
    if href.is_empty()
        || href.chars().count() > 2048
        || href.contains(['\\'])
        || href.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let internal = href.starts_with('/') && !href.starts_with("//");
    if !internal {
        let Some((scheme, host)) = href.split_once("://") else {
            return false;
        };
        if host.starts_with('/')
            || !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            || !url::Url::parse(href).is_ok_and(|url| url.has_host())
        {
            return false;
        }
    }
    out.push_str("<a href=\"");
    escaped(out, href);
    out.push('"');
    if !internal {
        out.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"")
    }
    out.push('>');
    true
}
fn image(out: &mut String, el: ElementRef<'_>) {
    let src = el
        .attr("src")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let Some(raw) = src
        .strip_prefix("/api/download/")
        .and_then(|id| id.strip_suffix('/'))
    else {
        return;
    };
    if !Uuid::parse_str(raw).is_ok_and(|id| id.to_string() == raw) {
        return;
    }
    let _ = write!(out, "<img src=\"{src}\"");
    if let Some(alt) = el.attr("alt").map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(" alt=\"");
        escaped(out, &alt.chars().take(200).collect::<String>());
        out.push('"');
    }
    if let Some(size @ ("25" | "50" | "75" | "100")) = el.attr("data-size") {
        let _ = write!(out, " data-size=\"{size}\"");
    }
    out.push_str("/>");
}

#[derive(Default)]
struct Fragment {
    html: String,
    plain: String,
    rich: bool,
    moderation: bool,
}
impl Fragment {
    fn visit(&mut self, element: ElementRef<'_>, depth: u16) -> Result<()> {
        if depth > 128 {
            return Err(invalid("content"));
        }
        for child in element.children() {
            if let Some(text) = child.value().as_text() {
                if self.moderation {
                    let s = text.trim();
                    if !s.is_empty() {
                        if !self.plain.is_empty() {
                            self.plain.push(' ')
                        }
                        self.plain.push_str(s)
                    }
                } else {
                    self.plain.push_str(text);
                    escaped(&mut self.html, text)
                }
                continue;
            }
            let Some(el) = ElementRef::wrap(child) else {
                continue;
            };
            let name = el.value().name();
            let close = match name {
                "script" | "style" | "iframe" | "object" | "embed" | "template" | "svg"
                | "math" => continue,
                _ if self.moderation => false,
                "p" | "strong" | "em" | "s" | "u" => {
                    let _ = write!(self.html, "<{name}>");
                    true
                }
                "br" => {
                    self.html.push_str("<br/>");
                    continue;
                }
                "img" if self.rich => {
                    image(&mut self.html, el);
                    continue;
                }
                "a" if self.rich => {
                    anchor(&mut self.html, el.attr("href").unwrap_or_default().trim())
                }
                _ => false,
            };
            self.visit(el, depth + 1)?;
            if close {
                let _ = write!(self.html, "</{name}>");
            }
        }
        Ok(())
    }
}
pub(super) fn clean(input: &Value, rich: bool) -> Result<String> {
    let content = text(input, "content", 16_000)?;
    let mut out = Fragment {
        rich,
        ..Default::default()
    };
    out.visit(Html::parse_fragment(content).root_element(), 0)?;
    if out.plain.trim().is_empty() && !out.html.contains("<img ") {
        return Err(err(400, "content", "invalid", "内容不能为空。"));
    }
    if out.plain.trim().chars().count() > 500 {
        return Err(err(400, "content", "invalid", "内容不能超过 500 字。"));
    }
    Ok(out.html.trim().to_owned())
}
pub(super) fn plain(raw: &str) -> String {
    let mut out = Fragment {
        moderation: true,
        ..Default::default()
    };
    let _ = out.visit(Html::parse_fragment(raw).root_element(), 0);
    out.plain
}
pub(super) fn search_text(raw: &str) -> String {
    if !raw.contains(['<', '&']) {
        return raw.to_owned();
    }
    let doc = Html::parse_fragment(raw);
    let mut result = String::new();
    // Match reviewPlainText in the client. Block edges separate words, but
    // inline marks do not. Walk iteratively even for deeply nested imports.
    let mut pending = vec![Some(*doc.root_element())];
    let mut boundary = false;
    while let Some(item) = pending.pop() {
        let Some(node) = item else {
            boundary = true;
            continue;
        };
        if let Some(text) = node.value().as_text() {
            if boundary && !result.is_empty() && !result.ends_with('\n') {
                result.push('\n')
            }
            boundary = false;
            result.push_str(text);
        } else if let Some(el) = node.value().as_element() {
            match el.name() {
                "style" | "script" | "template" | "iframe" | "object" | "svg" | "math" => continue,
                "img" => {
                    if boundary && !result.is_empty() && !result.ends_with('\n') {
                        result.push('\n')
                    }
                    result.push_str("[图片]\n");
                    boundary = false;
                }
                "br" | "hr" | "p" | "div" | "li" | "td" | "th" | "tr" | "h1" | "h2" | "h3"
                | "h4" | "h5" | "h6" | "blockquote" | "pre" | "section" | "article" => {
                    boundary = true;
                    pending.push(None);
                }
                _ => {}
            }
            pending.extend(node.children().rev().map(Some));
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn search_preserves_visible_word_boundaries() {
        let text = search_text(
            "<p>乐队</p><p>长跑<br>偏高</p><ul><li>等数学</li><li>📖<strong>北斗</strong>七星</li></ul><table><tr><td>分</td><td>数</td></tr></table>",
        );
        assert_eq!(text, "乐队\n长跑\n偏高\n等数学\n📖北斗七星\n分\n数");
        assert!(!pinyin(&text).contains("duichang"));
        assert_eq!(highlight_ranges(&text, "北斗七星"), [(14, 18)]);
    }
    #[test]
    fn fragments() {
        let data = json!({"content":r#"<p onclick="bad">甲<script>乙</script><a href="javascript:alert(1)">丙</a></p><p>丁</p>"#});
        assert_eq!(
            clean(&data, true).ok().as_deref(),
            Some("<p>甲丙</p><p>丁</p>")
        );
        assert_eq!(
            plain(data["content"].as_str().unwrap_or_default()),
            "甲 丙 丁"
        );
        assert_eq!(
            search_text("<p>A&amp;B<IMG src='/a'>中文</p>"),
            "A&B[图片]\n中文"
        );
        assert!(clean(&json!({"content":"<p>文</p>".repeat(500)}), false).is_ok());
        assert!(clean(&json!({"content":"文".repeat(501)}), false).is_err());
        let mut out = String::new();
        assert!(!anchor(&mut out, "//outside"));
        assert!(!anchor(&mut out, "https://example.org:70000"));
        assert!(anchor(&mut out, "https://example.org"));
        assert!(out.contains("noopener noreferrer"));
        let saved = clean(
            &json!({"content":r#"<a href="HtTpS://example.org/Path?a=B">Link</a>"#}),
            true,
        );
        assert!(saved.is_ok_and(|html| html.contains(r#"href="HtTpS://example.org/Path?a=B""#)));
        for bad in [
            "http:example.org",
            "HTTP:///example.org",
            "JaVaScRiPt://example.org",
            "https://",
        ] {
            assert!(!anchor(&mut String::new(), bad));
        }
    }
}
