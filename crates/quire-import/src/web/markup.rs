// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
//! Reading a page before (or instead of) parsing it into a tree: whether
//! the parse and the steps after it would take bounded time and memory,
//! and its text when not.
//!
//! The check runs html5ever's own tree builder, the one htmd and
//! `dom_smoothie` parse with and with the same options, into a sink that
//! keeps no document: only each node's parent, to measure depth, and a
//! count of elements. So nesting, re-opened formatting elements, foster
//! parenting and the rest come out as in the real parse; a `template`'s
//! contents count one level deeper than its element, which can only make
//! a page look deeper. The input is fed a few kilobytes at a time and the
//! parse is dropped as soon as the page is found costly, or once it has
//! taken its time limit ([`Limits`]; shapes slow in the tokenizer or the tree builder
//! themselves, such as thousands of attributes on one tag or millions of
//! ignored end tags deep in the page), so no page holds the check long.

use std::cell::{Cell, Ref, RefCell};
use std::time::Duration;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink as _};
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{Attribute, ParseOpts, QualName, TokenizerResult, local_name, ns};

/// Bytes of the page fed to the parser between two looks at the counts.
const CHUNK: usize = 4096;
/// How long reading a page may take: the check (a page that takes longer
/// is costly) and the plain-text reading (the text up to then is kept).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limits {
    pub(super) count: Duration,
    pub(super) text: Duration,
}

impl Limits {
    /// For a page of `len` bytes: the check 1 s and the reading 2 s, each
    /// plus 1 s per MiB, at most 4 s. A 2 MiB page took 0.3 to 0.5 s to
    /// check in a debug build and 0.1 to 0.2 s in a release build on two
    /// CPUs, so an ordinary page stays well inside on a slow machine.
    pub(super) fn for_page(len: usize) -> Self {
        let per_mib = Duration::from_secs_f64(len as f64 / (1024.0 * 1024.0));
        let most = Duration::from_secs(4);
        Self { count: (Duration::from_secs(1) + per_mib).min(most), text: (Duration::from_secs(2) + per_mib).min(most) }
    }

    /// No time limit, for tests that are not about time.
    #[cfg(test)]
    pub(super) const NONE: Self = Self { count: Duration::MAX, text: Duration::MAX };
}

/// Why parsing a page would take too long or too much memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Costly {
    /// Elements nest deeper than the limit.
    Deep,
    /// The parse makes more elements than the limit, or far more than the
    /// page has bytes (formatting elements re-opened in block after block).
    Large,
    /// The parse took longer than its [`Limits::count`].
    Slow,
}

/// The parser options of `dom_smoothie` (through `dom_query`) and of the
/// converter (`super::converter`): scripting off, so `<noscript>` holds
/// elements, not text.
pub(super) fn parse_opts() -> ParseOpts {
    ParseOpts { tree_builder: TreeBuilderOpts { scripting_enabled: false, ..TreeBuilderOpts::default() }, ..ParseOpts::default() }
}

/// A node of the counted parse.
struct Node {
    name: QualName,
    parent: Option<usize>,
    /// Children as appended; one moved away since is skipped by its `parent`.
    children: Vec<usize>,
    /// Depth when last placed (0: the document).
    depth: usize,
    annotation_html: bool,
    template_contents: Option<usize>,
}

/// A [`TreeSink`] that keeps parent links and counts, not a document.
struct Counter {
    nodes: RefCell<Vec<Node>>,
    elements: Cell<usize>,
    /// Characters a serialiser writes back as entities: `&`, `<`, `>` and
    /// no-break spaces in text, `&`, `"` and no-break spaces in attributes.
    entities: Cell<usize>,
    deepest: Cell<usize>,
}

fn no_name() -> QualName {
    QualName::new(None, ns!(), local_name!(""))
}

impl Counter {
    fn new() -> Self {
        let doc = Node { name: no_name(), parent: None, children: Vec::new(), depth: 0, annotation_html: false, template_contents: None };
        Self { nodes: RefCell::new(vec![doc]), elements: Cell::new(0), entities: Cell::new(0), deepest: Cell::new(0) }
    }

    fn add(&self, name: QualName, annotation_html: bool) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(Node { name, parent: None, children: Vec::new(), depth: 0, annotation_html, template_contents: None });
        nodes.len() - 1
    }

    /// Put `child` under `parent`.
    fn place(&self, parent: usize, child: usize) {
        let mut nodes = self.nodes.borrow_mut();
        let depth = nodes[parent].depth + 1;
        nodes[child].parent = Some(parent);
        nodes[child].depth = depth;
        nodes[parent].children.push(child);
        if depth > self.deepest.get() {
            self.deepest.set(depth);
        }
    }

    /// The deepest node of the finished tree, from the parent links: a node
    /// moved after it had children (by the adoption agency) carries its
    /// subtree along, which the depths noted when placing miss.
    fn final_depth(&self) -> usize {
        let nodes = self.nodes.borrow();
        let mut depth: Vec<Option<usize>> = vec![None; nodes.len()];
        depth[0] = Some(0);
        let mut deepest = 0;
        let mut path = Vec::new();
        for start in 0..nodes.len() {
            let mut at = start;
            // Up to a node whose depth is known; a detached node counts from 0.
            let base = loop {
                if let Some(d) = depth[at] {
                    break d;
                }
                path.push(at);
                match nodes[at].parent {
                    Some(p) if path.len() <= nodes.len() => at = p,
                    _ => break 0,
                }
            };
            let mut d = base;
            while let Some(n) = path.pop() {
                d += 1;
                depth[n] = Some(d);
            }
            deepest = deepest.max(d);
        }
        deepest
    }
}

impl Counter {
    fn count_text(&self, t: &str) {
        let escaped = t.chars().filter(|c| matches!(c, '&' | '<' | '>' | '\u{a0}')).count();
        self.entities.set(self.entities.get() + escaped);
    }
}

impl TreeSink for Counter {
    type Handle = usize;
    type Output = Self;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Self {
        self
    }

    fn parse_error(&self, _msg: std::borrow::Cow<'static, str>) {}

    fn get_document(&self) -> usize {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a usize) -> Ref<'a, QualName> {
        Ref::map(self.nodes.borrow(), |n| &n[*target].name)
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> usize {
        self.elements.set(self.elements.get() + 1);
        let escaped: usize = attrs.iter().map(|a| a.value.chars().filter(|c| matches!(c, '&' | '"' | '\u{a0}')).count()).sum();
        self.entities.set(self.entities.get() + escaped);
        let id = self.add(name, flags.mathml_annotation_xml_integration_point);
        if flags.template {
            let contents = self.add(no_name(), false);
            self.place(id, contents);
            self.nodes.borrow_mut()[id].template_contents = Some(contents);
        }
        id
    }

    fn create_comment(&self, _text: StrTendril) -> usize {
        self.add(no_name(), false)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> usize {
        self.add(no_name(), false)
    }

    fn append(&self, parent: &usize, child: NodeOrText<usize>) {
        match child {
            NodeOrText::AppendNode(c) => self.place(*parent, c),
            NodeOrText::AppendText(t) => self.count_text(&t),
        }
    }

    fn append_based_on_parent_node(&self, element: &usize, prev_element: &usize, child: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*element].parent;
        match parent {
            Some(_) => self.append_before_sibling(element, child),
            None => self.append(prev_element, child),
        }
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}

    fn get_template_contents(&self, target: &usize) -> usize {
        self.nodes.borrow()[*target].template_contents.unwrap_or(*target)
    }

    fn same_node(&self, x: &usize, y: &usize) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &usize, new_node: NodeOrText<usize>) {
        let parent = self.nodes.borrow()[*sibling].parent;
        match (parent, new_node) {
            (Some(p), NodeOrText::AppendNode(c)) => self.place(p, c),
            (_, NodeOrText::AppendText(t)) => self.count_text(&t),
            (None, NodeOrText::AppendNode(_)) => {}
        }
    }

    fn add_attrs_if_missing(&self, _target: &usize, _attrs: Vec<Attribute>) {}

    fn remove_from_parent(&self, target: &usize) {
        self.nodes.borrow_mut()[*target].parent = None;
    }

    fn reparent_children(&self, node: &usize, new_parent: &usize) {
        let children = std::mem::take(&mut self.nodes.borrow_mut()[*node].children);
        for c in children {
            let still = self.nodes.borrow()[c].parent == Some(*node);
            if still {
                self.place(*new_parent, c);
            }
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &usize) -> bool {
        self.nodes.borrow()[*handle].annotation_html
    }
}

/// The counted parse of all of `html`: the deepest node (the document is
/// 0, `html` 1) and the number of elements.
#[cfg(test)]
pub(super) fn counts(html: &str) -> (usize, usize) {
    let c = html5ever::parse_document(Counter::new(), parse_opts()).one(html);
    (c.final_depth(), c.elements.get())
}

/// `html` in the pieces the check feeds the parser.
#[cfg(test)]
pub(super) fn pieces(html: &str) -> Vec<&str> {
    chunks(html).collect()
}

/// Whether parsing `html` would nest elements deeper than `depth` (the
/// document's `html` and `body` count), or make more than `elements`
/// elements, or more than one per byte of the page past the first
/// `elements / 10`.
#[cfg(test)]
pub(super) fn costly(html: &str, depth: usize, elements: usize) -> Option<Costly> {
    measure(html, depth, elements, Duration::MAX).err()
}

/// Whether parsing `html` would nest elements deeper than `depth` (the
/// document's `html` and `body` count), or make more than `elements`
/// elements, or more than one per byte of the page past the first
/// `elements / 10`; and for a page that isn't, how many characters of its parse
/// a serialiser writes back as entities (Readability's time grows with
/// their square in one text).
/// The check gives up as costly after `time`.
pub(super) fn measure(html: &str, depth: usize, elements: usize, time: Duration) -> Result<usize, Costly> {
    let verdict = |c: &Counter, fed: usize| {
        let made = c.elements.get();
        if c.deepest.get() > depth {
            Some(Costly::Deep)
        } else if made > elements || made > fed + elements / 10 {
            Some(Costly::Large)
        } else {
            None
        }
    };
    let started = std::time::Instant::now();
    let mut parser = html5ever::parse_document(Counter::new(), parse_opts());
    let mut fed = 0;
    for chunk in chunks(html) {
        parser.process(StrTendril::from_slice(chunk));
        fed += chunk.len();
        if let Some(v) = verdict(&parser.tokenizer.sink.sink, fed) {
            return Err(v);
        }
        if started.elapsed() > time {
            return Err(Costly::Slow);
        }
    }
    let counter = parser.finish();
    match verdict(&counter, fed).or_else(|| (counter.final_depth() > depth).then_some(Costly::Deep)) {
        Some(v) => Err(v),
        None => Ok(counter.entities.get()),
    }
}

/// `html` in pieces of about [`CHUNK`] bytes, cut at character boundaries.
fn chunks(html: &str) -> impl Iterator<Item = &str> {
    let mut at = 0;
    std::iter::from_fn(move || {
        if at >= html.len() {
            return None;
        }
        let mut end = (at + CHUNK).min(html.len());
        while !html.is_char_boundary(end) {
            end += 1;
        }
        let piece = &html[at..end];
        at = end;
        Some(piece)
    })
}

// ------------------------------------------------------------ plain text

/// The text of a page by its tokens alone, for pages too costly to parse:
/// raw-text elements switch the tokenizer as in the parser (by name;
/// `noscript` holds elements with scripting off), and the text inside an
/// element of [`SKIP_TAGS`](super::SKIP_TAGS) is skipped.
struct TextSink(RefCell<Text>);

#[derive(Default)]
struct Text {
    out: String,
    pending: String,
    /// Open elements of [`SKIP_TAGS`](super::SKIP_TAGS), by name.
    skipping: Vec<String>,
    /// Open `svg` and `math` elements: inside them nothing is raw text.
    foreign: usize,
}

impl Text {
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            super::push_text(&mut self.out, &self.pending);
            self.pending.clear();
        }
    }
}

/// Elements without content.
const VOID: [&str; 15] =
    ["area", "base", "br", "col", "embed", "hr", "img", "image", "input", "keygen", "link", "meta", "param", "source", "wbr"];

impl TokenSink for TextSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut t = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                t.flush();
                let name: &str = &tag.name;
                // `<x/>` is empty in SVG and MathML, and for `svg` and `math` themselves.
                let void = VOID.contains(&name) || (tag.self_closing && (t.foreign > 0 || matches!(name, "svg" | "math")));
                match tag.kind {
                    TagKind::StartTag => {
                        if matches!(name, "svg" | "math") && !void {
                            t.foreign += 1;
                        }
                        if super::SKIP_TAGS.contains(&name) && !void {
                            t.skipping.push(name.to_string());
                        }
                        if t.skipping.is_empty() {
                            super::open_tag(&mut t.out, name);
                        }
                        if t.foreign == 0 {
                            return match name {
                                "script" => TokenSinkResult::RawData(RawKind::ScriptData),
                                "style" | "xmp" | "iframe" | "noembed" | "noframes" => TokenSinkResult::RawData(RawKind::Rawtext),
                                "textarea" | "title" => TokenSinkResult::RawData(RawKind::Rcdata),
                                "plaintext" => TokenSinkResult::Plaintext,
                                _ => TokenSinkResult::Continue,
                            };
                        }
                    }
                    TagKind::EndTag => {
                        if matches!(name, "svg" | "math") {
                            t.foreign = t.foreign.saturating_sub(1);
                        }
                        if let Some(i) = t.skipping.iter().rposition(|s| s == name) {
                            t.skipping.truncate(i);
                        }
                    }
                }
            }
            Token::CharacterTokens(s) if t.skipping.is_empty() => t.pending.push_str(&s),
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.0.borrow().foreign > 0
    }
}

/// `html`'s text as escaped plain text, without the parser: no element of
/// [`SKIP_TAGS`](super::SKIP_TAGS), a blank line between blocks. Read for
/// at most `budget`: the text up to then, and whether that is all.
pub(super) fn text(html: &str, budget: Duration) -> (String, bool) {
    let tok = Tokenizer::new(TextSink(RefCell::new(Text::default())), TokenizerOpts::default());
    let input = BufferQueue::default();
    let started = std::time::Instant::now();
    let mut whole = true;
    for chunk in chunks(html) {
        input.push_back(StrTendril::from_slice(chunk));
        if !matches!(tok.feed(&input), TokenizerResult::Done) || started.elapsed() > budget {
            whole = false;
            break;
        }
    }
    if whole {
        tok.end();
    }
    let mut t = tok.sink.0.into_inner();
    t.flush();
    (t.out, whole)
}
