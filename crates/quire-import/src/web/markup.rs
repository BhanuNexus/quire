// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading a page before (or instead of) parsing it: whether the HTML
//! parser would take it in bounded time and memory, and its text when not.
//!
//! The tags come from html5ever's own tokenizer, the one htmd and
//! `dom_smoothie` parse with, so a tag, an attribute, a comment, CDATA or the
//! text of a raw-text element (`script`, `style`, `xmp`, `iframe`, …) is
//! read exactly as the parser reads it. Over the tokens runs a small model
//! of the parser's stack of open elements: start tags push, end tags pop
//! when the parser would (within its scopes), the usual implied ends
//! (`<p>`, `<li>`, table cells and rows) and implied table rows are
//! followed, and SVG and `MathML` switch what a tag means as in the parser.
//! Where the model and the parser could differ, the model keeps more open,
//! never fewer: a page it finds shallow is no deeper to the parser than
//! [`MAX_NESTING`](super::MAX_NESTING) plus the formatting elements the
//! parser re-opens, which the same walk counts.
//!
//! Linear in the page: each tag looks at most [`LOOK`] entries down the
//! stack, and a page found costly stops the walk.

use std::cell::RefCell;

use html5ever::LocalName;
use html5ever::TokenizerResult;
use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, Tag, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};

/// Most stack entries one tag looks at. A search that finds nothing within
/// it acts as if nothing were there: an end tag is ignored, so more stays
/// open. Past [`MAX_NESTING`](super::MAX_NESTING), so a page the guard
/// lets through is always searched whole.
const LOOK: usize = 320;

/// Why the parser would take too long or too much memory over a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Costly {
    /// Elements nest deeper than the limit.
    Deep,
    /// More formatting elements are left open than the limit.
    Formatting,
}

/// Elements the parser keeps open across blocks, re-opening each still-open
/// one in every later block (the "active formatting elements").
const FORMATTING: [&str; 14] = ["a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u"];

/// Elements without content: never on the stack.
const VOID: [&str; 18] = [
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "hr", "img", "image", "input", "keygen", "link", "meta", "param",
    "source", "track", "wbr",
];

/// Start tags that close an open `p` first.
const CLOSES_P: [&str; 37] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "search",
    "section",
    "summary",
    "ul",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "listing",
    "form",
    "plaintext",
    "xmp",
    "hr",
];

/// End tags that close their element when it is in (default) scope.
const BLOCK_ENDS: [&str; 33] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "button",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "pre",
    "search",
    "section",
    "select",
    "summary",
    "ul",
    "form",
    "applet",
    "marquee",
    "object",
    "template",
];

/// The HTML parser's "special" elements: an end tag of another name stops at them.
const SPECIAL: [&str; 82] = [
    "address",
    "applet",
    "area",
    "article",
    "aside",
    "base",
    "basefont",
    "bgsound",
    "blockquote",
    "body",
    "br",
    "button",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dir",
    "div",
    "dl",
    "dt",
    "embed",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hgroup",
    "hr",
    "html",
    "iframe",
    "img",
    "input",
    "keygen",
    "li",
    "link",
    "listing",
    "main",
    "marquee",
    "menu",
    "meta",
    "nav",
    "noembed",
    "noframes",
    "noscript",
    "object",
    "ol",
    "p",
    "param",
    "plaintext",
    "pre",
    "script",
    "search",
    "section",
    "select",
    "source",
    "style",
    "summary",
    "table",
    "tbody",
    "td",
    "template",
    "textarea",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
    "wbr",
];

/// Start tags that leave SVG or `MathML` for HTML.
const BREAKOUT: [&str; 44] = [
    "b",
    "big",
    "blockquote",
    "body",
    "br",
    "center",
    "code",
    "dd",
    "div",
    "dl",
    "dt",
    "em",
    "embed",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "hr",
    "i",
    "img",
    "li",
    "listing",
    "menu",
    "meta",
    "nobr",
    "ol",
    "p",
    "pre",
    "ruby",
    "s",
    "small",
    "span",
    "strong",
    "strike",
    "sub",
    "sup",
    "table",
    "tt",
    "u",
    "ul",
    "var",
];

const HEADINGS: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];
const TABLE_ENDS: [&str; 9] = ["table", "tbody", "thead", "tfoot", "tr", "td", "th", "caption", "colgroup"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ns {
    Html,
    Svg,
    MathMl,
}

/// An element on the model's stack.
struct Open {
    name: LocalName,
    ns: Ns,
    /// A `MathML` `annotation-xml` holding HTML: an HTML integration point.
    html_annotation: bool,
}

impl Open {
    fn html(&self, names: &[&str]) -> bool {
        self.ns == Ns::Html && names.contains(&&*self.name)
    }

    /// `mi`, `mo`, `mn`, `ms` or `mtext`: its child tags are HTML.
    fn mathml_text_point(&self) -> bool {
        self.ns == Ns::MathMl && matches!(&*self.name, "mi" | "mo" | "mn" | "ms" | "mtext")
    }

    /// SVG `foreignObject`, `desc` or `title`, or HTML in `annotation-xml`.
    fn html_point(&self) -> bool {
        (self.ns == Ns::Svg && matches!(&*self.name, "foreignobject" | "desc" | "title")) || self.html_annotation
    }

    /// Where a search in "default scope" stops.
    fn bounds_scope(&self) -> bool {
        self.html(&["applet", "caption", "html", "table", "td", "th", "marquee", "object", "select", "template"])
            || self.mathml_text_point()
            || (self.ns == Ns::MathMl && &*self.name == "annotation-xml")
            || (self.ns == Ns::Svg && matches!(&*self.name, "foreignobject" | "desc" | "title"))
    }

    fn special(&self) -> bool {
        self.html(&SPECIAL)
            || (self.ns == Ns::MathMl && matches!(&*self.name, "mi" | "mo" | "mn" | "ms" | "mtext" | "annotation-xml"))
            || (self.ns == Ns::Svg && matches!(&*self.name, "foreignobject" | "desc" | "title"))
    }
}

/// The model of the parser's stack, and what the walk found.
struct Walk {
    stack: Vec<Open>,
    /// Entries of [`SKIP_TAGS`](super::SKIP_TAGS) on the stack: their text is skipped.
    skipping: usize,
    /// Formatting elements opened and not closed by their own end tag.
    formatting: usize,
    /// Limits of depth and open formatting elements; reaching one stops the walk.
    limits: Option<(usize, usize)>,
    costly: Option<Costly>,
    /// Collecting the text: what came out, and text not yet added.
    text: Option<(String, String)>,
}

impl Walk {
    /// Index of the topmost entry `hit` takes, looking down past none that
    /// `stop` takes, within [`LOOK`] entries.
    fn find(&self, hit: impl Fn(&Open) -> bool, stop: impl Fn(&Open) -> bool) -> Option<usize> {
        for (i, e) in self.stack.iter().enumerate().rev().take(LOOK) {
            if hit(e) {
                return Some(i);
            }
            if stop(e) {
                return None;
            }
        }
        None
    }

    /// Pop entry `i` and everything above it.
    fn pop_to(&mut self, i: usize) {
        while self.stack.len() > i {
            self.pop();
        }
    }

    fn pop(&mut self) {
        if let Some(e) = self.stack.pop()
            && super::SKIP_TAGS.contains(&&*e.name)
        {
            self.skipping -= 1;
        }
    }

    fn top(&self) -> Option<&Open> {
        self.stack.last()
    }

    fn top_is(&self, names: &[&str]) -> bool {
        self.top().is_some_and(|e| e.html(names))
    }

    fn push(&mut self, name: &str, ns: Ns, html_annotation: bool) {
        if super::SKIP_TAGS.contains(&name) {
            self.skipping += 1;
        }
        self.stack.push(Open { name: LocalName::from(name), ns, html_annotation });
        if let Some((depth, _)) = self.limits
            && self.stack.len() > depth
        {
            self.costly = Some(Costly::Deep);
        }
    }

    /// Close an open `p` in button scope.
    fn close_p(&mut self) {
        if let Some(i) = self.find(|e| e.html(&["p"]), |e| e.bounds_scope() || e.html(&["button"])) {
            self.pop_to(i);
        }
    }

    /// Close an open element of `names` (an `li`, or a `dd` or `dt`) the way a new one does.
    fn close_item(&mut self, names: &[&str]) {
        if let Some(i) = self.find(|e| e.html(names), |e| e.special() && !e.html(&["address", "div", "p"])) {
            self.pop_to(i);
        }
    }

    /// The topmost table part of `names`, below no `template` or `html`.
    fn find_in_table(&self, names: &[&str]) -> Option<usize> {
        self.find(|e| e.html(names), |e| e.html(&["template", "html"]))
    }

    /// A start tag, by the HTML rules or, inside SVG or `MathML`, by theirs.
    fn start(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        let foreign = self.top().is_some_and(|top| {
            top.ns != Ns::Html
                && (!top.mathml_text_point() || matches!(name, "mglyph" | "malignmark"))
                && !(top.ns == Ns::MathMl && &*top.name == "annotation-xml" && name == "svg")
                && !top.html_point()
        });
        if foreign {
            let font_breaks = name == "font" && tag.attrs.iter().any(|a| matches!(&*a.name.local, "color" | "face" | "size"));
            if !BREAKOUT.contains(&name) && !font_breaks {
                let ns = self.top().map_or(Ns::Html, |t| t.ns);
                if !tag.self_closing {
                    let html_annotation = ns == Ns::MathMl
                        && name == "annotation-xml"
                        && tag.attrs.iter().any(|a| {
                            &*a.name.local == "encoding"
                                && (a.value.eq_ignore_ascii_case("text/html") || a.value.eq_ignore_ascii_case("application/xhtml+xml"))
                        });
                    self.push(name, ns, html_annotation);
                }
                return TokenSinkResult::Continue;
            }
            while self.top().is_some_and(|t| t.ns != Ns::Html && !t.mathml_text_point() && !t.html_point()) {
                self.pop();
            }
        }
        self.start_html(tag)
    }

    fn start_html(&mut self, tag: &Tag) -> TokenSinkResult<()> {
        let name = &*tag.name;
        match name {
            "html" | "head" | "body" | "frameset" | "frame" => {}
            "svg" | "math" => {
                if !tag.self_closing {
                    self.push(name, if name == "svg" { Ns::Svg } else { Ns::MathMl }, false);
                }
            }
            "li" | "dd" | "dt" => {
                self.close_item(if name == "li" { &["li"] } else { &["dd", "dt"] });
                self.close_p();
                self.push(name, Ns::Html, false);
            }
            "option" | "optgroup" => {
                if self.top_is(&["option"]) {
                    self.pop();
                }
                self.push(name, Ns::Html, false);
            }
            "td" | "th" => {
                if let Some(i) =
                    self.find(|e| e.html(&["td", "th"]), |e| e.html(&["tr", "tbody", "thead", "tfoot", "table", "template", "html"]))
                {
                    self.pop_to(i);
                }
                if self.open_row() {
                    self.push(name, Ns::Html, false);
                }
            }
            "tr" => {
                if let Some(i) = self.find_in_table(&["tr", "tbody", "thead", "tfoot", "table"]) {
                    if self.stack[i].html(&["tr"]) {
                        self.pop_to(i);
                    } else {
                        let table = self.stack[i].html(&["table"]);
                        self.pop_to(i + 1);
                        if table {
                            self.push("tbody", Ns::Html, false);
                        }
                    }
                    self.push(name, Ns::Html, false);
                }
            }
            "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => {
                if let Some(i) = self.find_in_table(&["table"]) {
                    self.pop_to(i + 1);
                    self.push(name, Ns::Html, false);
                }
            }
            _ if VOID.contains(&name) => {
                if name == "hr" {
                    self.close_p();
                }
            }
            _ => {
                if CLOSES_P.contains(&name) {
                    self.close_p();
                }
                if HEADINGS.contains(&name) && self.top_is(&HEADINGS) {
                    self.pop();
                }
                self.push(name, Ns::Html, false);
                if FORMATTING.contains(&name) {
                    self.formatting += 1;
                    if let Some((_, most)) = self.limits
                        && self.formatting > most
                    {
                        self.costly = Some(Costly::Formatting);
                    }
                }
                return match name {
                    "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                    "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => TokenSinkResult::RawData(RawKind::Rawtext),
                    "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
                    "plaintext" => TokenSinkResult::Plaintext,
                    _ => TokenSinkResult::Continue,
                };
            }
        }
        TokenSinkResult::Continue
    }

    /// Make a table row the current node for a new cell, as the parser does
    /// (an implied `tbody` and `tr` under a bare `table`); false outside a table.
    fn open_row(&mut self) -> bool {
        let Some(i) = self.find_in_table(&["tr", "tbody", "thead", "tfoot", "table"]) else { return false };
        let (row, table) = (self.stack[i].html(&["tr"]), self.stack[i].html(&["table"]));
        self.pop_to(i + 1);
        if table {
            self.push("tbody", Ns::Html, false);
        }
        if !row {
            self.push("tr", Ns::Html, false);
        }
        true
    }

    /// An end tag, by the HTML rules or, inside SVG or `MathML`, by theirs.
    fn end(&mut self, name: &str) {
        if self.top().is_some_and(|t| t.ns != Ns::Html) {
            if matches!(name, "br" | "p") {
                while self.top().is_some_and(|t| t.ns != Ns::Html && !t.mathml_text_point() && !t.html_point()) {
                    self.pop();
                }
            } else {
                // Down to the first HTML element: a foreign one of this name closes.
                let mut reached_html = false;
                let mut at = None;
                for (i, e) in self.stack.iter().enumerate().rev().take(LOOK) {
                    if e.ns == Ns::Html {
                        reached_html = true;
                        break;
                    }
                    if (*e.name).eq_ignore_ascii_case(name) {
                        at = Some(i);
                        break;
                    }
                }
                if let Some(i) = at {
                    self.pop_to(i);
                    return;
                }
                if !reached_html {
                    return;
                }
            }
        }
        let found = match name {
            "html" | "body" | "head" | "br" => None,
            "p" => self.find(|e| e.html(&["p"]), |e| e.bounds_scope() || e.html(&["button"])),
            "li" => self.find(|e| e.html(&["li"]), |e| e.bounds_scope() || e.html(&["ol", "ul"])),
            "dd" | "dt" => self.find(|e| e.html(&[name]), Open::bounds_scope),
            _ if HEADINGS.contains(&name) => self.find(|e| e.html(&HEADINGS), Open::bounds_scope),
            _ if TABLE_ENDS.contains(&name) => self.find(|e| e.html(&[name]), |e| e.html(&["html", "table", "template"])),
            _ if BLOCK_ENDS.contains(&name) => self.find(|e| e.html(&[name]), Open::bounds_scope),
            _ => {
                let at = self.find(|e| e.html(&[name]), Open::special);
                if at.is_some() && FORMATTING.contains(&name) {
                    self.formatting = self.formatting.saturating_sub(1);
                }
                at
            }
        };
        if let Some(i) = found {
            self.pop_to(i);
        }
    }

    fn flush_text(&mut self) {
        if let Some((out, pending)) = &mut self.text
            && !pending.is_empty()
        {
            super::push_text(out, pending);
            pending.clear();
        }
    }
}

/// [`Walk`] as the tokenizer's sink.
struct Sink(RefCell<Walk>);

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut w = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                if w.costly.is_some() {
                    // Stops the tokenizer: it hands this back from `feed`.
                    return TokenSinkResult::Script(());
                }
                w.flush_text();
                match tag.kind {
                    TagKind::StartTag => {
                        let skipped = w.skipping > 0;
                        let next = w.start(&tag);
                        if !skipped
                            && w.skipping == 0
                            && let Some((out, _)) = &mut w.text
                        {
                            super::open_tag(out, &tag.name);
                        }
                        next
                    }
                    TagKind::EndTag => {
                        w.end(&tag.name);
                        TokenSinkResult::Continue
                    }
                }
            }
            Token::CharacterTokens(t) => {
                if w.skipping == 0
                    && let Some((_, pending)) = &mut w.text
                {
                    pending.push_str(&t);
                }
                TokenSinkResult::Continue
            }
            _ => TokenSinkResult::Continue,
        }
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.0.borrow().top().is_some_and(|t| t.ns != Ns::Html)
    }
}

/// Tokenize `html` through `walk`, to its end or until it is found costly.
fn run(html: &str, walk: Walk) -> Walk {
    let tok = Tokenizer::new(Sink(RefCell::new(walk)), TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    if matches!(tok.feed(&input), TokenizerResult::Done) {
        tok.end();
    }
    let mut walk = tok.sink.0.into_inner();
    walk.flush_text();
    walk
}

fn walk(limits: Option<(usize, usize)>, text: bool) -> Walk {
    Walk { stack: Vec::new(), skipping: 0, formatting: 0, limits, costly: None, text: text.then(Default::default) }
}

/// Whether the parser would nest `html`'s elements deeper than `depth`
/// (`html` and `body` not counted) or leave more than `formatting`
/// formatting elements open.
pub(super) fn costly(html: &str, depth: usize, formatting: usize) -> Option<Costly> {
    run(html, walk(Some((depth, formatting)), false)).costly
}

/// `html`'s text as escaped plain text, without the parser: no element of
/// [`SKIP_TAGS`](super::SKIP_TAGS), a blank line between blocks.
pub(super) fn text(html: &str) -> String {
    run(html, walk(None, true)).text.map(|(out, _)| out).unwrap_or_default()
}
