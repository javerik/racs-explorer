//! Markdown of chat answers, as language models write it: CommonMark with the GitHub extensions
//! (tables, task lists, strikethrough, alerts in quotes), parsed with `pulldown-cmark` into blocks
//! that are easy to draw. HTML is shown as text, except `<br>`, which breaks the line.

use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, Options, Parser, Tag, TagEnd,
};

/// Text with styles.
pub type Text = Vec<Span>;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    /// Keeps its line breaks.
    Paragraph(Text),
    Heading {
        /// 1 to 6.
        level: u8,
        text: Text,
    },
    List {
        /// The number of the first item of a numbered list, `None` for bullets.
        start: Option<u64>,
        items: Vec<Item>,
    },
    Quote {
        /// `> [!NOTE]` and its kin.
        alert: Option<Alert>,
        blocks: Vec<Block>,
    },
    Code {
        /// The first word after the fence, lower case, may be empty.
        lang: String,
        code: String,
    },
    Table(Table),
    /// `---`
    Rule,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    /// `- [ ]` is `Some(false)`, `- [x]` is `Some(true)`.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table {
    /// One per column.
    pub align: Vec<Align>,
    pub head: Vec<Text>,
    /// Have as many cells as `head`.
    pub rows: Vec<Vec<Text>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl Alert {
    pub fn title(self) -> &'static str {
        match self {
            Alert::Note => "Note",
            Alert::Tip => "Tip",
            Alert::Important => "Important",
            Alert::Warning => "Warning",
            Alert::Caution => "Caution",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    /// Where a link goes.
    pub link: Option<String>,
}

impl Span {
    fn same_style(&self, other: &Span) -> bool {
        (self.bold, self.italic, self.strike, self.code, &self.link)
            == (
                other.bold,
                other.italic,
                other.strike,
                other.code,
                &other.link,
            )
    }
}

/// Accepts any text: a code block that is still open reaches to the end.
pub fn parse(text: &str) -> Vec<Block> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM;
    let mut builder = Builder::default();
    for event in Parser::new_ext(text, options) {
        builder.event(event);
    }
    builder.finish()
}

/// [`parse`] for an answer that is still arriving. A last, unfinished line of only `-`, `=`, `|`,
/// `:` and spaces waits for its line end: it may become the line under a heading, the alignment
/// row of a table, a rule or a list item, and would show as something else for a moment.
pub fn parse_partial(text: &str) -> Vec<Block> {
    let start = text.rfind('\n').map_or(0, |n| n + 1);
    let last = text[start..].trim();
    let pending = !last.is_empty() && last.chars().all(|c| "-=|: ".contains(c));
    parse(if pending { &text[..start] } else { text })
}

/// Something that holds blocks or cells while it is open.
enum Open {
    Quote(Option<Alert>, Vec<Block>),
    List(Option<u64>, Vec<Item>),
    Item(Item),
    Table(Table),
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    open: Vec<Open>,
    /// Inline text of the paragraph, heading or cell being read.
    text: Text,
    bold: u32,
    italic: u32,
    strike: u32,
    links: Vec<String>,
    /// Language and text of a code block being read.
    code: Option<(String, String)>,
    in_head: bool,
}

impl Builder {
    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => self.push(&text, false),
            },
            Event::Code(text) => self.push(&text, true),
            Event::Html(text) => self.push(&text, false),
            Event::InlineHtml(html) => {
                let tag: String = html.chars().filter(|c| !c.is_whitespace()).collect();
                let tag = tag.to_ascii_lowercase();
                let br = matches!(tag.as_str(), "<br>" | "<br/>");
                self.push(if br { "\n" } else { &html }, false);
            }
            Event::SoftBreak | Event::HardBreak => self.push("\n", false),
            Event::Rule => {
                self.flush();
                self.add(Block::Rule);
            }
            Event::TaskListMarker(done) => {
                if let Some(Open::Item(item)) = self.open.last_mut() {
                    item.task = Some(done);
                }
            }
            // Math and footnotes are not switched on.
            Event::InlineMath(text) | Event::DisplayMath(text) | Event::FootnoteReference(text) => {
                self.push(&text, false);
            }
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Emphasis => self.italic += 1,
            Tag::Strong => self.bold += 1,
            Tag::Strikethrough => self.strike += 1,
            Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
                self.links.push(dest_url.to_string());
            }
            Tag::Superscript | Tag::Subscript => {}
            Tag::TableCell | Tag::Paragraph | Tag::Heading { .. } | Tag::HtmlBlock => self.flush(),
            Tag::TableHead => self.in_head = true,
            Tag::TableRow => {
                if let Some(Open::Table(table)) = self.open.last_mut() {
                    table.rows.push(Vec::new());
                }
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((lang, String::new()));
            }
            tag => {
                self.flush();
                self.open.push(match tag {
                    Tag::BlockQuote(kind) => Open::Quote(kind.map(alert), Vec::new()),
                    Tag::List(start) => Open::List(start, Vec::new()),
                    Tag::Table(align) => Open::Table(Table {
                        align: align.into_iter().map(align_of).collect(),
                        ..Table::default()
                    }),
                    // Items, and what is not switched on (footnotes, definition lists, metadata).
                    _ => Open::Item(Item::default()),
                });
            }
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
            TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
            TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
            TagEnd::Link | TagEnd::Image => {
                self.links.pop();
            }
            TagEnd::Superscript | TagEnd::Subscript => {}
            TagEnd::Paragraph => self.flush(),
            TagEnd::HtmlBlock => {
                if let Some(last) = self.text.last_mut() {
                    last.text.truncate(last.text.trim_end().len());
                }
                self.flush();
            }
            TagEnd::Heading(level) => {
                let text = self.take_text();
                if !text.is_empty() {
                    let level = level as u8;
                    self.add(Block::Heading { level, text });
                }
            }
            TagEnd::TableHead => self.in_head = false,
            TagEnd::TableRow => {}
            TagEnd::TableCell => {
                let cell = self.take_text();
                if let Some(Open::Table(table)) = self.open.last_mut() {
                    match table.rows.last_mut() {
                        Some(row) if !self.in_head => row.push(cell),
                        _ => table.head.push(cell),
                    }
                }
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut code)) = self.code.take() {
                    if code.ends_with('\n') {
                        code.pop();
                    }
                    self.add(Block::Code { lang, code });
                }
            }
            _ => self.close(),
        }
    }

    /// Ends the innermost quote, list, item or table.
    fn close(&mut self) {
        self.flush();
        let block = match self.open.pop() {
            Some(Open::Quote(alert, blocks)) => Block::Quote { alert, blocks },
            Some(Open::List(start, items)) => Block::List { start, items },
            Some(Open::Item(item)) => {
                if let Some(Open::List(_, items)) = self.open.last_mut() {
                    items.push(item);
                } else {
                    // An item outside a list cannot happen; keep the text anyway.
                    for block in item.blocks {
                        self.add(block);
                    }
                }
                return;
            }
            Some(Open::Table(mut table)) => {
                let columns = table.align.len().max(table.head.len());
                table.head.resize(columns, Text::new());
                for row in &mut table.rows {
                    row.resize(columns, Text::new());
                }
                Block::Table(table)
            }
            None => return,
        };
        self.add(block);
    }

    /// Adds a block to the innermost quote or item.
    fn add(&mut self, block: Block) {
        for open in self.open.iter_mut().rev() {
            match open {
                Open::Quote(_, blocks) => {
                    blocks.push(block);
                    return;
                }
                Open::Item(item) => {
                    item.blocks.push(block);
                    return;
                }
                Open::List(..) | Open::Table(_) => {}
            }
        }
        self.blocks.push(block);
    }

    fn push(&mut self, text: &str, code: bool) {
        let span = Span {
            text: text.into(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.strike > 0,
            code,
            link: self.links.last().cloned(),
        };
        match self.text.last_mut() {
            Some(last) if last.same_style(&span) => last.text.push_str(text),
            _ => self.text.push(span),
        }
    }

    fn take_text(&mut self) -> Text {
        autolink(std::mem::take(&mut self.text))
    }

    /// Ends the paragraph being read.
    fn flush(&mut self) {
        let text = self.take_text();
        if !text.is_empty() {
            self.add(Block::Paragraph(text));
        }
    }

    fn finish(mut self) -> Vec<Block> {
        if let Some((lang, code)) = self.code.take() {
            self.add(Block::Code { lang, code });
        }
        while !self.open.is_empty() {
            self.close();
        }
        self.flush();
        self.blocks
    }
}

fn alert(kind: BlockQuoteKind) -> Alert {
    match kind {
        BlockQuoteKind::Note => Alert::Note,
        BlockQuoteKind::Tip => Alert::Tip,
        BlockQuoteKind::Important => Alert::Important,
        BlockQuoteKind::Warning => Alert::Warning,
        BlockQuoteKind::Caution => Alert::Caution,
    }
}

fn align_of(align: Alignment) -> Align {
    match align {
        Alignment::None => Align::None,
        Alignment::Left => Align::Left,
        Alignment::Center => Align::Center,
        Alignment::Right => Align::Right,
    }
}

/// Makes links of bare `http://` and `https://` addresses, as GitHub does.
fn autolink(text: Text) -> Text {
    let mut out = Text::new();
    for span in text {
        if span.link.is_some() || span.code {
            out.push(span);
            continue;
        }
        let mut rest = span.text.as_str();
        while let Some(at) = find_url(rest) {
            let len = url_len(&rest[at..]);
            if at > 0 {
                out.push(Span {
                    text: rest[..at].into(),
                    ..span.clone()
                });
            }
            let url = &rest[at..at + len];
            out.push(Span {
                text: url.into(),
                link: Some(url.into()),
                ..span.clone()
            });
            rest = &rest[at + len..];
        }
        if !rest.is_empty() {
            out.push(Span {
                text: rest.into(),
                ..span
            });
        }
    }
    out
}

/// Where an address starts that is not part of a word.
fn find_url(text: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(at) = text[from..].find("http").map(|n| n + from) {
        let rest = &text[at..];
        let scheme = ["https://", "http://"]
            .iter()
            .find(|s| rest.starts_with(*s));
        let word = text[..at]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric);
        if let Some(scheme) = scheme {
            if !word && url_len(rest) > scheme.len() {
                return Some(at);
            }
        }
        from = at + 4;
    }
    None
}

/// Up to a space, without punctuation at the end and without a `)` that closes text around it.
fn url_len(text: &str) -> usize {
    let end = text
        .find(|c: char| c.is_whitespace() || c == '<')
        .unwrap_or(text.len());
    let mut url = &text[..end];
    loop {
        let trimmed = url.trim_end_matches(|c| ".,:;!?'\"*_~".contains(c));
        let unbalanced =
            trimmed.ends_with(')') && trimmed.matches('(').count() < trimmed.matches(')').count();
        let trimmed = if unbalanced {
            &trimmed[..trimmed.len() - 1]
        } else {
            trimmed
        };
        if trimmed.len() == url.len() {
            return url.len();
        }
        url = trimmed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spans as text: b/i/s/c, the link and the content, e.g. `bi[x]` or `[a](url)`.
    fn styled(text: &Text) -> String {
        let style = |s: &Span| {
            let mut out = String::new();
            for (on, c) in [
                (s.bold, 'b'),
                (s.italic, 'i'),
                (s.strike, 's'),
                (s.code, 'c'),
            ] {
                if on {
                    out.push(c);
                }
            }
            out.push_str(&format!("[{}]", s.text));
            if let Some(link) = &s.link {
                out.push_str(&format!("({link})"));
            }
            out
        };
        text.iter().map(style).collect()
    }

    /// The spans of a text that is one paragraph.
    fn inline(text: &str) -> String {
        match parse(text).as_slice() {
            [Block::Paragraph(text)] => styled(text),
            other => panic!("{other:?}"),
        }
    }

    fn plain(text: &str) -> Text {
        vec![Span {
            text: text.into(),
            ..Span::default()
        }]
    }

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(plain(text))
    }

    #[test]
    fn inline_styles() {
        assert_eq!(inline("a **b** *c* `d`"), "[a ]b[b][ ]i[c][ ]c[d]");
        assert_eq!(inline("**a `b*` _c_**"), "b[a ]bc[b*]b[ ]bi[c]");
        assert_eq!(inline("``a`b``"), "c[a`b]");
        assert_eq!(inline("***both*** ~~gone~~"), "bi[both][ ]s[gone]");
        assert_eq!(inline("**bold *and italic***"), "b[bold ]bi[and italic]");
    }

    #[test]
    fn marks_that_are_text() {
        for text in [
            "2 * 3 * 4",
            "frame_shown_at",
            "a ** b",
            "`open",
            "**open",
            "ä_b",
        ] {
            assert_eq!(inline(text), format!("[{text}]"));
        }
        assert_eq!(inline(r"\*not\* \`code\` a\_b"), "[*not* `code` a_b]");
        assert_eq!(inline("a<br>b &amp; <span>"), "[a\nb & <span>]");
    }

    #[test]
    fn links() {
        assert_eq!(
            inline("see [the **docs**](https://x.org/a) or <https://y.org>"),
            "[see ][the ](https://x.org/a)b[docs](https://x.org/a)[ or ][https://y.org](https://y.org)"
        );
        assert_eq!(
            inline("at https://x.org/a_(b). (http://y.org) xhttp://no"),
            "[at ][https://x.org/a_(b)](https://x.org/a_(b))[. (][http://y.org](http://y.org)[) xhttp://no]"
        );
        assert_eq!(inline("`https://x.org`"), "c[https://x.org]");
        assert_eq!(inline("![a picture](p.png)"), "[a picture](p.png)");
    }

    #[test]
    fn headings_rules_and_paragraphs() {
        let text = "# One\n### Three *x*\none\ntwo\n\n---\nthree  \nfour";
        let expected = [
            Block::Heading {
                level: 1,
                text: plain("One"),
            },
            Block::Heading {
                level: 3,
                text: vec![
                    Span {
                        text: "Three ".into(),
                        ..Span::default()
                    },
                    Span {
                        text: "x".into(),
                        italic: true,
                        ..Span::default()
                    },
                ],
            },
            paragraph("one\ntwo"),
            Block::Rule,
            paragraph("three\nfour"),
        ];
        assert_eq!(parse(text), expected);
    }

    #[test]
    fn nested_and_task_lists() {
        let text = "- a\n  1. b\n  2. c\n     - d\n- [x] done\n- [ ] open\n\n3. three";
        let item = |blocks| Item { task: None, blocks };
        let task = |done, text| Item {
            task: Some(done),
            blocks: vec![paragraph(text)],
        };
        let expected = [
            Block::List {
                start: None,
                items: vec![
                    item(vec![
                        paragraph("a"),
                        Block::List {
                            start: Some(1),
                            items: vec![
                                item(vec![paragraph("b")]),
                                item(vec![
                                    paragraph("c"),
                                    Block::List {
                                        start: None,
                                        items: vec![item(vec![paragraph("d")])],
                                    },
                                ]),
                            ],
                        },
                    ]),
                    task(true, "done"),
                    task(false, "open"),
                ],
            },
            Block::List {
                start: Some(3),
                items: vec![item(vec![paragraph("three")])],
            },
        ];
        assert_eq!(parse(text), expected);
    }

    #[test]
    fn quotes_and_alerts() {
        let text = "> a\n> > b\n\n> [!WARNING]\n> hot";
        let expected = [
            Block::Quote {
                alert: None,
                blocks: vec![
                    paragraph("a"),
                    Block::Quote {
                        alert: None,
                        blocks: vec![paragraph("b")],
                    },
                ],
            },
            Block::Quote {
                alert: Some(Alert::Warning),
                blocks: vec![paragraph("hot")],
            },
        ];
        assert_eq!(parse(text), expected);
    }

    #[test]
    fn tables() {
        let text = "| Name | Value | Unit | x |\n|:-----|------:|:----:|---|\n\
                    | **Exposure** | `1000` | µs |\n| a \\| b | [l](https://l.org) | ~~s~~ | 1 | extra |";
        let [Block::Table(table)]: [Block; 1] = parse(text).try_into().unwrap() else {
            panic!("not one table");
        };
        use Align::*;
        assert_eq!(table.align, [Left, Right, Center, None]);
        let head: Vec<_> = table.head.iter().map(styled).collect();
        assert_eq!(head, ["[Name]", "[Value]", "[Unit]", "[x]"]);
        let rows: Vec<Vec<_>> = table
            .rows
            .iter()
            .map(|row| row.iter().map(styled).collect())
            .collect();
        assert_eq!(
            rows,
            [
                ["b[Exposure]", "c[1000]", "[µs]", ""],
                ["[a | b]", "[l](https://l.org)", "s[s]", "[1]"],
            ]
        );
    }

    #[test]
    fn a_table_between_text() {
        let blocks = parse("Before:\n\n| a |\n|---|\n| 1 |\n\nAfter.");
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0], paragraph("Before:"));
        assert!(matches!(&blocks[1], Block::Table(t) if t.rows.len() == 1));
        assert_eq!(blocks[2], paragraph("After."));
    }

    #[test]
    fn code_blocks() {
        let code = |text: &str| match parse(text).pop() {
            Some(Block::Code { lang, code }) => format!("{lang}:{code}"),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            code("```Lua x\nprint(1)\n\n  y\n```"),
            "lua:print(1)\n\n  y"
        );
        assert_eq!(code("```lua\nx = 1\n``"), "lua:x = 1\n``");
        assert_eq!(code("````\n```\n````"), ":```");
        assert_eq!(code("```"), ":");
        assert_eq!(code("    indented"), ":indented");
    }

    #[test]
    fn code_in_a_list_item() {
        let blocks = parse("1. run:\n   ```lua\n   x()\n     y\n   ```");
        let Some(Block::List { items, .. }) = blocks.first() else {
            panic!("{blocks:?}");
        };
        let code = Block::Code {
            lang: "lua".into(),
            code: "x()\n  y".into(),
        };
        assert_eq!(items[0].blocks, [paragraph("run:"), code]);
    }

    #[test]
    fn partial_lines_wait() {
        // The alignment row of a table that is still arriving is no heading underline.
        assert_eq!(parse_partial("| a | b |\n|-"), parse("| a | b |"));
        assert_eq!(parse_partial("Text\n-"), [paragraph("Text")]);
        assert!(matches!(
            parse_partial("| a |\n|---|\n").as_slice(),
            [Block::Table(_)]
        ));
        assert_eq!(parse_partial("a\nb"), [paragraph("a\nb")]);
    }

    /// Answers arrive in pieces: every beginning of a text is valid.
    #[test]
    fn any_prefix_parses() {
        let text = "# ä **b _c_** `d`\n1. x\n   - [ ] y\n~~~lua\nü\n~~~\n> [!NOTE]\n> q **r\n\n\
                    | a | *b* |\n|:-:|--:|\n| `1` | [2](https://x) |\n\n---\n* *y* __z__ ``";
        for (i, _) in text.char_indices() {
            parse(&text[..i]);
            parse_partial(&text[..i]);
        }
    }
}
