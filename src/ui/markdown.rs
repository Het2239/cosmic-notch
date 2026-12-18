//! Markdown-lite → Pango markup for chat answers (plan.md 4.4): bold,
//! italic, inline code, code blocks, headings, lists and links.
//!
//! Always returns valid markup, even for half-streamed text: a marker with
//! no closing partner stays as literal text.

pub fn to_pango(md: &str) -> String {
    let mut out = String::new();
    let mut in_code = false;
    let mut code = String::new();
    let mut first = true;

    for line in md.split('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if in_code {
                push_code(&mut out, &code, &mut first);
                code.clear();
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            if !code.is_empty() {
                code.push('\n');
            }
            code.push_str(line);
            continue;
        }
        if !first {
            out.push('\n');
        }
        first = false;

        let indent = line.len() - trimmed.len();
        if let Some(rest) = heading(trimmed) {
            out.push_str("<b>");
            out.push_str(&inline(rest));
            out.push_str("</b>");
        } else if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")).or_else(|| trimmed.strip_prefix("+ ")) {
            out.push_str(&" ".repeat(indent));
            out.push_str("•  ");
            out.push_str(&inline(rest));
        } else {
            out.push_str(&inline(line));
        }
    }
    // A code block still streaming in: show what has arrived.
    if in_code && !code.is_empty() {
        push_code(&mut out, &code, &mut first);
    }
    out
}

fn push_code(out: &mut String, code: &str, first: &mut bool) {
    if !*first {
        out.push('\n');
    }
    *first = false;
    out.push_str("<span font_family=\"monospace\" size=\"92%\" bgcolor=\"#ffffff1a\">");
    out.push_str(&escape(code));
    out.push_str("</span>");
}

fn heading(line: &str) -> Option<&str> {
    let hashes = line.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&hashes) {
        line[hashes..].strip_prefix(' ')
    } else {
        None
    }
}

/// Inline spans on one line: `code`, **bold**, *italic* / _italic_, [text](url).
fn inline(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // `code`
        if c == '`'
            && let Some(end) = find(&chars, i + 1, "`") {
                out.push_str("<tt>");
                out.push_str(&escape(&chars[i + 1..end].iter().collect::<String>()));
                out.push_str("</tt>");
                i = end + 1;
                continue;
            }
        // **bold**
        if c == '*' && chars.get(i + 1) == Some(&'*')
            && let Some(end) = find(&chars, i + 2, "**").filter(|&e| e > i + 2) {
                out.push_str("<b>");
                out.push_str(&inline(&chars[i + 2..end].iter().collect::<String>()));
                out.push_str("</b>");
                i = end + 2;
                continue;
            }
        // *italic* or _italic_ (not "* " list-like or snake_case words)
        if (c == '*' || c == '_')
            && chars.get(i + 1).is_some_and(|n| !n.is_whitespace())
            && (i == 0 || !chars[i - 1].is_alphanumeric())
        {
            let marker = c.to_string();
            if let Some(end) = find(&chars, i + 1, &marker)
                .filter(|&e| e > i + 1 && !chars[e - 1].is_whitespace())
                .filter(|&e| chars.get(e + 1).is_none_or(|n| !n.is_alphanumeric()))
            {
                out.push_str("<i>");
                out.push_str(&inline(&chars[i + 1..end].iter().collect::<String>()));
                out.push_str("</i>");
                i = end + 1;
                continue;
            }
        }
        // [text](url)
        if c == '['
            && let Some(close) = find(&chars, i + 1, "](")
                && let Some(end) = find(&chars, close + 2, ")") {
                    let text: String = chars[i + 1..close].iter().collect();
                    let url: String = chars[close + 2..end].iter().collect();
                    if url.starts_with("http://") || url.starts_with("https://") {
                        out.push_str(&format!("<a href=\"{}\">{}</a>", escape(&url), escape(&text)));
                        i = end + 1;
                        continue;
                    }
                }
        out.push_str(&escape(&c.to_string()));
        i += 1;
    }
    out
}

fn find(chars: &[char], from: usize, pat: &str) -> Option<usize> {
    let p: Vec<char> = pat.chars().collect();
    (from..chars.len()).find(|&i| chars[i..].starts_with(&p))
}

pub fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::to_pango as p;

    #[test]
    fn inline_styles() {
        assert_eq!(p("a **b** c"), "a <b>b</b> c");
        assert_eq!(p("an *em* word"), "an <i>em</i> word");
        assert_eq!(p("use `x<y`"), "use <tt>x&lt;y</tt>");
        assert_eq!(p("[site](https://a.b/?q=1&r=2)"), "<a href=\"https://a.b/?q=1&amp;r=2\">site</a>");
    }

    #[test]
    fn leaves_unclosed_markers_literal() {
        assert_eq!(p("half **bold"), "half **bold");
        assert_eq!(p("snake_case_name"), "snake_case_name");
        assert_eq!(p("2 * 3 * 4"), "2 * 3 * 4");
    }

    #[test]
    fn blocks() {
        assert_eq!(p("# Title\n- one\n- **two**"), "<b>Title</b>\n•  one\n•  <b>two</b>");
        let code = p("Run:\n```sh\nls <dir>\n```\nDone");
        assert!(code.contains("<span font_family=\"monospace\""), "{code}");
        assert!(code.contains("ls &lt;dir&gt;"));
        assert!(code.ends_with("Done"));
    }

    #[test]
    fn streaming_code_block_is_valid() {
        let s = p("```\nlet x = 1;");
        assert!(s.contains("let x = 1;"));
        assert_eq!(s.matches("<span").count(), s.matches("</span>").count());
    }

    #[test]
    fn output_parses_as_pango() {
        // `<a href>` is a GtkLabel extension that plain Pango doesn't know;
        // swap it for a span to check everything else.
        fn without_links(m: &str) -> String {
            let mut out = String::new();
            let mut rest = m;
            while let Some(i) = rest.find("<a href=\"") {
                out.push_str(&rest[..i]);
                let after = &rest[i..];
                let end = after.find('>').expect("closed tag");
                out.push_str("<span>");
                rest = &after[end + 1..];
            }
            out.push_str(rest);
            out.replace("</a>", "</span>")
        }
        for md in ["**a *b* c**", "x < y & z", "```\n<tag>\n```", "[a](https://x.y)", "*", "**", "_"] {
            let markup = without_links(&p(md));
            assert!(gtk::pango::parse_markup(&markup, '\0').is_ok(), "{md:?} → {markup:?}");
        }
    }
}
