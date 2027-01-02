//! Token boundaries shared by native skill activation and external CLI dispatch.
use std::ops::Range;

fn cjk_script(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{ac00}'..='\u{d7af}'
    )
}

fn boundary(c: char) -> bool {
    c.is_whitespace()
        || cjk_script(c)
        || matches!(
            c,
            '，' | '。' | '！' | '？' | '；' | '：' | '（' | '）' | '【' | '】'
        )
}

fn peer_envelope_closing_tag(rest: &str) -> Option<&'static str> {
    for (open, close) in [
        ("<peer_bot_message", "</peer_bot_message>"),
        ("<peer_bot_reply", "</peer_bot_reply>"),
        ("<delegated_task_result", "</delegated_task_result>"),
    ] {
        if rest.starts_with(open)
            && rest[open.len()..]
                .chars()
                .next()
                .is_some_and(|c| c.is_whitespace() || c == '>')
        {
            return Some(close);
        }
    }
    None
}

pub(crate) fn command_ranges(content: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let bytes = content.as_bytes();
    let mut fence = 0;
    let mut i = 0;
    while i < bytes.len() {
        let rest = &content[i..];
        if (i == 0 || bytes[i - 1] == b'\n') && rest.starts_with("Delegated task ") {
            i += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if fence == 0 || rest.starts_with("<delegated_task_result") {
            if let Some(close) = peer_envelope_closing_tag(rest) {
                match rest.find(close) {
                    Some(offset) => i += offset + close.len(),
                    None => break,
                }
                continue;
            }
        }
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let count = i - start;
            if fence == 0 {
                fence = count;
            } else if fence == count {
                fence = 0;
            }
            continue;
        }
        let c = content[i..].chars().next().unwrap();
        let previous = content[..i].chars().next_back();
        if fence != 0 || c != '/' || previous.is_some_and(|c| !boundary(c)) {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b':' | b'-'))
        {
            i += 1;
        }
        if i == start + 1
            || bytes
                .get(i)
                .is_some_and(|b| matches!(b, b'/' | b'.' | b'\\'))
        {
            continue;
        }
        // Prose pairs such as `线程/Agent` or `接口/API` glue CJK to a capitalized Latin term.
        if previous.is_some_and(cjk_script) && bytes[start + 1].is_ascii_uppercase() {
            continue;
        }
        let line_prefix = content[..start]
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .trim_start();
        if line_prefix.starts_with('>')
            || line_prefix.starts_with("[工作会话协同请求 · ")
            || line_prefix.starts_with("[工作会话咨询回执 · ")
            || line_prefix.starts_with("[跨设备 Bot 协作回执 · ")
            || line_prefix.starts_with("[Kivio: the agent in thread ")
        {
            continue;
        }
        ranges.push(start..i);
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delegated_envelope_does_not_activate_slash_words_in_wake() {
        let text = "Delegated task example (notes ` /review) in child thread worker [completed]\n<delegated_task_result>\n/plan\n</delegated_task_result>\n/reload";
        let found: Vec<_> = command_ranges(text)
            .into_iter()
            .map(|range| &text[range])
            .collect();
        assert_eq!(found, vec!["/reload"]);
    }

    #[test]
    fn inline_commands_preserve_utf8_offsets_and_ignore_literals() {
        let text = "请用/review 检查 /plugin:foo\n/plan args";
        assert_eq!(
            command_ranges(text)
                .iter()
                .map(|r| &text[r.clone()])
                .collect::<Vec<_>>(),
            ["/review", "/plugin:foo", "/plan"]
        );
        for text in [
            "https://host/review",
            "C:/review",
            "/review/file",
            "`/review`",
            "```\n/review\n```",
            "> /review",
            "是线程/Agent 运行层与接口/API",
            "[工作会话协同请求 · 来自对话「联调」(conv: `c1`) · 类型：handoff · 主题：排查 /tmp 路径]\n说明\n\n<peer_bot_message from=\"联调\">\n请核对线程/Agent 运行层与 /review 输出\n</peer_bot_message>",
            "[工作会话咨询回执 · 来自「小D」(id: `b1`) · 类型：completed]\n说明\n\n<peer_bot_reply from=\"小D\">\n已输出到 /Desktop 目录并完成输入/output 对比\n</peer_bot_reply>",
        ] {
            assert!(command_ranges(text).is_empty(), "{text}");
        }
    }
}
