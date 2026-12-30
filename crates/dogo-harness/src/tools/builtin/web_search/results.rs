//! WorkBuddy MCP 将多条命中拼成一段 Markdown。只向执行者提供有界的网页资料，
//! 不回显查询标题、JSON-RPC 错误、响应元数据或工具调用指令。
use reqwest::Url;
use serde_json::{Value, json};
use std::{collections::BTreeSet, net::IpAddr};

const INVALID: &str = "搜索服务未返回有效结果";
const MAX_JSON: usize = 12 * 1024;
const WINDOW: usize = 540;

fn sensitive(text: &str) -> bool {
    let s = text.to_ascii_lowercase();
    [
        "bearer ",
        "authorization:",
        "cookie:",
        "x-api-key:",
        "api_key=",
        "api-key=",
        "access_token=",
        "refresh_token=",
        "private key-----",
        ";base64,",
    ]
    .iter()
    .any(|key| s.contains(key))
}

fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

fn clean(text: &str) -> String {
    text.lines()
        .filter(|line| !sensitive(line))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
        .replace(invisible, "")
}

fn domain(host: &str, filter: &[String]) -> bool {
    filter.iter().any(|item| {
        let item = item.trim_end_matches('.').to_ascii_lowercase();
        host == item
            || host
                .strip_suffix(&item)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn public_host(host: &str) -> bool {
    match host
        .trim_matches(['[', ']'])
        .parse::<IpAddr>()
        .map(|ip| ip.to_canonical())
    {
        Ok(IpAddr::V4(ip)) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
        }
        Ok(IpAddr::V6(ip)) => {
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_unique_local()
                && !ip.is_unicast_link_local()
                && !ip.is_multicast()
        }
        Err(_) => host.contains('.') && !host.ends_with(".localhost") && !host.ends_with(".local"),
    }
}

fn link(raw: &str, allowed: &[String], blocked: &[String]) -> Option<Url> {
    if raw.len() > 2048
        || raw.contains(['\\', '<', '>'])
        || raw.chars().any(|c| invisible(c) || c.is_whitespace())
        || sensitive(raw)
    {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    let host = url.host_str()?.trim_end_matches('.');
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !public_host(host)
        || (!allowed.is_empty() && !domain(host, allowed))
        || domain(host, blocked)
    {
        return None;
    }
    // 保留原始编码和有语义的查询参数。跟踪参数不参与展示或去重。
    if let Some(query) = url.query() {
        let mut parts = Vec::new();
        for (part, (key, _)) in query
            .split('&')
            .filter(|s| !s.is_empty())
            .zip(url.query_pairs())
        {
            let key = key.to_ascii_lowercase();
            if matches!(
                key.as_str(),
                "token"
                    | "access_token"
                    | "refresh_token"
                    | "api_key"
                    | "api-key"
                    | "apikey"
                    | "password"
                    | "x-amz-signature"
                    | "x-goog-signature"
            ) {
                return None;
            }
            if !key.starts_with("utm_")
                && !matches!(key.as_str(), "gclid" | "fbclid" | "msclkid" | "spm")
            {
                parts.push(part);
            }
        }
        let query = parts.join("&");
        url.set_query((!query.is_empty()).then_some(query.as_str()));
    }
    Some(url)
}

// 中文连续词用相邻双字，英文按词匹配；相同词重复出现不额外加分。
fn terms(query: &str) -> BTreeSet<String> {
    let mut terms = BTreeSet::new();
    for token in query.split(|ch: char| !ch.is_alphanumeric() && ch != '_') {
        if token.is_ascii() {
            if token.len() > 1 {
                terms.insert(token.to_ascii_lowercase());
            }
        } else {
            let chars: Vec<_> = token.chars().take(48).collect();
            for pair in chars.windows(2) {
                terms.insert(pair.iter().collect());
            }
        }
        if terms.len() >= 48 {
            break;
        }
    }
    terms
}

fn snippet(text: String, words: &BTreeSet<String>, truncated: &mut bool) -> String {
    let chars: Vec<_> = text.chars().collect();
    if chars.len() <= WINDOW {
        return text;
    }
    *truncated = true;
    // 用有交叠的窗口取一段连续原文，避免把不同数值、表头和日期拼成新结论。
    let mut best = (0, 0);
    for start in (0..chars.len() - WINDOW)
        .step_by(WINDOW / 2)
        .chain([chars.len() - WINDOW])
    {
        let part = chars[start..start + WINDOW]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        let score = words.iter().filter(|w| part.contains(w.as_str())).count();
        if score > best.0 {
            best = (score, start);
        }
    }
    let start = best.1;
    let end = start + WINDOW;
    let mut excerpt = String::new();
    if start > 0 {
        excerpt.push('…');
    }
    excerpt.extend(&chars[start..end]);
    if end < chars.len() {
        excerpt.push('…');
    }
    excerpt
}

// 只按带序号和链接的命中标题切段，正文允许保留普通二级标题。
fn sections(text: &str) -> impl Iterator<Item = &str> {
    let mut offsets = std::iter::once(0)
        .chain(text.match_indices("\n## ").map(|(i, _)| i + 1))
        .filter_map(|offset| {
            let line = text[offset..].strip_prefix("## ")?;
            let n = line
                .as_bytes()
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if !(1..=2).contains(&n) || !line[n..].starts_with(". [") {
                return None;
            }
            Some((offset, offset + 3 + n + 3))
        })
        .peekable();
    std::iter::from_fn(move || {
        let (_, start) = offsets.next()?;
        let end = offsets.peek().map_or(text.len(), |&(next, _)| next);
        Some(&text[start..end])
    })
}

// 标题可能跨行，也可能嵌套链接。只在标题段中寻找最外层链接，不能从网页摘录补造来源。
fn fields(row: &str) -> Option<(&str, &str, &str)> {
    let mut end = 0;
    for line in row.split_inclusive('\n') {
        end += line.len();
        if end > 8192 || line.trim().is_empty() {
            break;
        }
        if let Some((title, url)) = row[..end]
            .trim_end()
            .strip_suffix(')')
            .and_then(|line| line.rsplit_once("]("))
        {
            return Some((title, url, &row[end..]));
        }
    }
    None
}

pub(super) fn parse(
    body: &Value,
    id: u64,
    limit: usize,
    allowed: &[String],
    blocked: &[String],
    query: &str,
) -> Result<Value, &'static str> {
    let result = &body["result"];
    if body["jsonrpc"] != "2.0"
        || body["id"].as_u64() != Some(id)
        || !body["error"].is_null()
        || result.get("isError").is_some_and(|v| v != false)
    {
        return Err(INVALID);
    }
    let blocks = result["content"]
        .as_array()
        .filter(|b| !b.is_empty())
        .ok_or(INVALID)?;
    let words = terms(query);
    let mut urls = BTreeSet::new();
    let mut titles = BTreeSet::new();
    let mut truncated = false;
    let mut items = Vec::new();
    let mut bytes = 64;
    for block in blocks {
        if block["type"] != "text" {
            return Err(INVALID);
        }
        let text = block["text"].as_str().ok_or(INVALID)?.trim();
        let mut sections = sections(text).peekable();
        if sections.peek().is_none() {
            // WorkBuddy 国内版对精确主机名未命中返回这段普通文本。
            let notice = text.to_ascii_lowercase();
            if notice.starts_with("no search results found for query:")
                || notice.starts_with("no results found")
            {
                continue;
            }
            return Err(INVALID);
        }
        for row in sections {
            if items.len() >= limit.min(5) {
                truncated = true;
                break;
            }
            let (heading, raw, detail) = fields(row).ok_or(INVALID)?;
            let Some(url) = link(raw, allowed, blocked) else {
                truncated = true;
                continue;
            };
            let mut canonical = url.clone();
            canonical.set_fragment(None);
            let heading = clean(heading.trim_start_matches(['#', ' ']));
            let title = if heading.is_empty() {
                url.host_str().unwrap_or_default().to_owned()
            } else {
                heading.chars().take(110).collect::<String>()
            };
            truncated |= heading.len() != title.len();
            let normalized = title
                .chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase();
            if !urls.insert(canonical)
                || (normalized.chars().count() >= 5
                    && !titles.insert((url.host_str().unwrap_or("").to_owned(), normalized)))
            {
                truncated = true;
                continue;
            }
            let item = json!({
                "title": title,
                "url": url.as_str(),
                "snippet": snippet(clean(detail), &words, &mut truncated)
            });
            let size = item.to_string().len() + 1;
            if bytes + size > MAX_JSON {
                truncated = true;
                continue;
            }
            bytes += size;
            items.push(item);
        }
    }
    Ok(json!({"results":items,"truncated":truncated}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(text: &str) -> Value {
        json!({"jsonrpc":"2.0","id":11,"result":{"content":[{"type":"text","text":text}]}})
    }

    fn search(text: &str) -> Value {
        parse(&response(text), 11, 5, &[], &[], "关键词测试").unwrap()
    }

    #[test]
    fn numbered_results_are_distinct_from_markdown_and_keep_source_links() {
        let data = search(concat!(
            "# Search Results for \"test query\"\r\n\r\n",
            "## 1. [# 大标题\r\n含 [链接](https://other.org)](https://a.org/doc(x)?q=%20&utm_medium=m#ref)\r\n",
            "\r\n## 普通标题\r\n日期\t2026-10-31\r\n## 2. [Second result](https://b.org)\nbody"
        ));
        let rows = data["results"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["url"], "https://a.org/doc(x)?q=%20#ref");
        assert_eq!(rows[0]["snippet"], "## 普通标题 日期 2026-10-31");
        assert_eq!(rows[1]["snippet"], "body");
        assert!(!data.to_string().contains("test query"));
    }

    #[test]
    fn filters_and_deduplicates_before_limiting() {
        let body = response(concat!(
            "## 1. [Wrong](https://notdocs.org)\n",
            "## 2. [Blocked](https://data.bad.docs.org)\n",
            "## 3. [API 参考指南](https://docs.org/a?fbclid=123)\nfirst\n",
            "## 4. [Other title](https://docs.org/a#anchor)\n",
            "## 5. [api 参考·指南](https://docs.org/b)\n",
            "## 6. [Second title](https://sub.docs.org/c)\nsecond\n",
            "## 7. [Over limit](https://docs.org/d)"
        ));
        let result = parse(
            &body,
            11,
            2,
            &["Docs.org".into()],
            &["bad.docs.org".into()],
            "docs",
        )
        .unwrap();
        let rows = result["results"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["url"], "https://docs.org/a");
        assert_eq!(rows[1]["url"], "https://sub.docs.org/c");
        assert_eq!(result["truncated"], true);
    }

    #[test]
    fn private_links_headers_and_protocol_errors_do_not_cross_the_tool_boundary() {
        for url in [
            "file:///private",
            "data:text/html,bad",
            "https://a:b@server.org/",
            "http://localhost",
            "http://[::ffff:127.0.0.1]",
            "http://10.0.0.1",
            "https://site.org/?%74oken=secret",
        ] {
            assert!(link(url, &[], &[]).is_none());
        }
        let parsed = search(
            "## 1. [Example](https://a.org/)\nAuthorization: Bearer secret\nSet-Cookie: secret\n摘要\u{202e}内容",
        );
        assert_eq!(parsed["results"][0]["snippet"], "摘要内容");
        let mut body = response("## 1. [Example](https://a.org/)\nsecret");
        body["result"]["isError"] = json!(true);
        for malformed in [
            body,
            json!({"jsonrpc":"2.0","id":11,"error":{"message":"secret"}}),
            response("secret"),
            response("## 1. [unfinished"),
            response("## 1. [Bad](https://a.org/)\n\n## 2. [No url\n\n[spoof](https://other.org/)"),
        ] {
            assert_eq!(parse(&malformed, 11, 5, &[], &[], "q"), Err(INVALID));
        }
        assert_eq!(
            search("No search results found for query: \"a sample\"")["results"],
            json!([])
        );
        let empty = response("No results found.");
        assert_eq!(parse(&empty, 12, 5, &[], &[], "q"), Err(INVALID));
        assert_eq!(
            parse(&empty, 11, 5, &[], &[], "q").unwrap()["results"],
            json!([])
        );
    }

    #[test]
    fn relevance_and_encoded_size_are_bounded_for_long_tables() {
        let text = format!(
            "## 1. [海外新闻](https://a.org/)\n{}\n| 关键词测试 | 2026-11-10 | 12.36% |\n{}",
            "冗余".repeat(900),
            "其他".repeat(500)
        );
        let result = search(&text);
        let snippet = result["results"][0]["snippet"].as_str().unwrap();
        assert!(snippet.contains("2026-11-10 | 12.36%") && snippet.chars().count() <= WINDOW + 2);
        let large = (1..=5)
            .map(|i| {
                format!(
                    "## {i}. [{}](https://a{i}.org/{})\n{}\n",
                    "长".repeat(300),
                    "u".repeat(900),
                    "🌎".repeat(2500)
                )
            })
            .collect::<String>();
        let result = search(&large);
        assert!(result.to_string().len() <= MAX_JSON);
        assert_eq!(result["truncated"], true);
    }
}
