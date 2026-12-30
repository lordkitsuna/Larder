//! Markdown to HTML for the file viewer (D-028), and for the text editor's
//! preview in the browser (D-087). The output is put into the page as
//! HTML, so nothing in the file may become active: raw HTML is shown as
//! text, links keep only safe schemes, and images become links (nothing is
//! loaded from elsewhere).

use pulldown_cmark::CowStr;
use pulldown_cmark::Event;
use pulldown_cmark::LinkType;
use pulldown_cmark::Options;
use pulldown_cmark::Parser;
use pulldown_cmark::Tag;
use pulldown_cmark::TagEnd;

/// Renders `text` (CommonMark with tables, strikethrough and task lists).
pub fn render(text: &str) -> String {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;
    let events = Parser::new_ext(text, options).map(|event| match event {
        Event::Html(html) | Event::InlineHtml(html) => Event::Text(html),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => Event::Start(Tag::Link {
            link_type,
            dest_url: safe_url(dest_url),
            title,
            id,
        }),
        Event::Start(Tag::Image {
            dest_url,
            title,
            id,
            ..
        }) => Event::Start(Tag::Link {
            link_type: LinkType::Inline,
            dest_url: safe_url(dest_url),
            title,
            id,
        }),
        Event::End(TagEnd::Image) => Event::End(TagEnd::Link),
        other => other,
    });
    let mut html = String::with_capacity(text.len() * 3 / 2);
    pulldown_cmark::html::push_html(&mut html, events);
    html
}

/// `url` if it is relative or uses http, https or mailto; else `#`.
fn safe_url(url: CowStr<'_>) -> CowStr<'_> {
    let cleaned: String = url
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect::<String>()
        .to_lowercase();
    let scheme_end = cleaned.find(':');
    let path_start = cleaned.find(['/', '?', '#']);
    let has_scheme = match (scheme_end, path_start) {
        (Some(colon), Some(path)) => colon < path,
        (Some(_), None) => true,
        (None, _) => false,
    };
    if !has_scheme
        || ["http:", "https:", "mailto:"]
            .iter()
            .any(|scheme| cleaned.starts_with(scheme))
    {
        url
    } else {
        CowStr::Borrowed("#")
    }
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn renders_markdown() {
        assert_eq!(
            render("# Title\n\nSome *text*."),
            "<h1>Title</h1>\n<p>Some <em>text</em>.</p>\n"
        );
        assert!(render("| a | b |\n|---|---|\n| 1 | 2 |").contains("<table>"));
        assert!(
            render("[site](https://example.com/x)").contains(r#"href="https://example.com/x""#)
        );
        assert!(render("[here](other.md#part)").contains(r#"href="other.md#part""#));
    }

    #[test]
    fn nothing_becomes_active() {
        let html = render("<script>alert(1)</script>\n\nText <img src=x onerror=alert(1)> more");
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("<img"), "{html}");
        assert!(html.contains("&lt;script&gt;"), "{html}");
        for link in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](java\tscript:alert(1))",
            "[x](data:text/html,hi)",
            "[x](vbscript:msgbox)",
        ] {
            let html = render(link);
            // Either not a link at all, or one that goes nowhere.
            assert!(
                !html.contains("<a") || html.contains(r##"href="#""##),
                "{link}: {html}"
            );
            assert!(
                html.contains(r##"href="#""##) || link.contains('\t'),
                "{link}: {html}"
            );
        }
        let html = render("![photo](https://tracker.example/p.png)");
        assert!(!html.contains("<img"), "{html}");
        assert!(
            html.contains(r#"<a href="https://tracker.example/p.png">photo</a>"#),
            "{html}"
        );
    }
}
