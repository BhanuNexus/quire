// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later

use std::cell::{Cell, Ref, RefCell};
use std::time::Duration;

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink as _};
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts};
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{Attribute, ParseOpts, QualName, TokenizerResult, local_name, ns};

const BYTES_BETWEEN_CHECKS: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limits {
    pub(super) count: Duration,
    pub(super) text: Duration,
}

impl Limits {
    pub(super) fn for_page(len: usize) -> Self {
        let per_mib = Duration::from_secs_f64(len as f64 / (1024.0 * 1024.0));
        let most = Duration::from_secs(4);
        Self { count: (Duration::from_secs(1) + per_mib).min(most), text: (Duration::from_secs(2) + per_mib).min(most) }
    }

    #[cfg(test)]
    pub(super) const NONE: Self = Self { count: Duration::MAX, text: Duration::MAX };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Costly {
    Deep,
    Large,
    Slow,
}

pub(super) fn parse_opts_of_the_converter_and_dom_smoothie() -> ParseOpts {
    ParseOpts { tree_builder: TreeBuilderOpts { scripting_enabled: false, ..TreeBuilderOpts::default() }, ..ParseOpts::default() }
}

struct Node {
    name: QualName,
    parent: Option<usize>,
    children: Vec<usize>,
    depth: usize,
    is_html_annotation: bool,
    template_contents: Option<usize>,
}

struct Counter {
    nodes: RefCell<Vec<Node>>,
    elements: Cell<usize>,
    chars_written_as_entities: Cell<usize>,
    deepest: Cell<usize>,
}

fn no_name() -> QualName {
    QualName::new(None, ns!(), local_name!(""))
}

impl Counter {
    fn new() -> Self {
        let doc =
            Node { name: no_name(), parent: None, children: Vec::new(), depth: 0, is_html_annotation: false, template_contents: None };
        Self { nodes: RefCell::new(vec![doc]), elements: Cell::new(0), chars_written_as_entities: Cell::new(0), deepest: Cell::new(0) }
    }

    fn add(&self, name: QualName, is_html_annotation: bool) -> usize {
        let mut nodes = self.nodes.borrow_mut();
        nodes.push(Node { name, parent: None, children: Vec::new(), depth: 0, is_html_annotation, template_contents: None });
        nodes.len() - 1
    }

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

    fn depth_counting_moved_subtrees(&self) -> usize {
        let nodes = self.nodes.borrow();
        let mut depth: Vec<Option<usize>> = vec![None; nodes.len()];
        depth[0] = Some(0);
        let mut deepest = 0;
        let mut path = Vec::new();
        for start in 0..nodes.len() {
            let mut at = start;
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
        self.chars_written_as_entities.set(self.chars_written_as_entities.get() + escaped);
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
        self.chars_written_as_entities.set(self.chars_written_as_entities.get() + escaped);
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
            let not_moved_since = self.nodes.borrow()[c].parent == Some(*node);
            if not_moved_since {
                self.place(*new_parent, c);
            }
        }
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &usize) -> bool {
        self.nodes.borrow()[*handle].is_html_annotation
    }
}

#[cfg(test)]
pub(super) fn counts(html: &str) -> (usize, usize) {
    let c = html5ever::parse_document(Counter::new(), parse_opts_of_the_converter_and_dom_smoothie()).one(html);
    (c.depth_counting_moved_subtrees(), c.elements.get())
}

#[cfg(test)]
pub(super) fn pieces(html: &str) -> Vec<&str> {
    chunks(html).collect()
}

#[cfg(test)]
pub(super) fn costly(html: &str, depth: usize, elements: usize) -> Option<Costly> {
    measure(html, depth, elements, Duration::MAX).err()
}

pub(super) fn measure(html: &str, depth: usize, elements: usize, time: Duration) -> Result<usize, Costly> {
    let verdict = |c: &Counter, fed: usize| {
        let made = c.elements.get();
        let far_more_elements_than_bytes = made > fed + elements / 10;
        if c.deepest.get() > depth {
            Some(Costly::Deep)
        } else if made > elements || far_more_elements_than_bytes {
            Some(Costly::Large)
        } else {
            None
        }
    };
    let started = std::time::Instant::now();
    let mut parser = html5ever::parse_document(Counter::new(), parse_opts_of_the_converter_and_dom_smoothie());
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
    match verdict(&counter, fed).or_else(|| (counter.depth_counting_moved_subtrees() > depth).then_some(Costly::Deep)) {
        Some(v) => Err(v),
        None => Ok(counter.chars_written_as_entities.get()),
    }
}

fn chunks(html: &str) -> impl Iterator<Item = &str> {
    let mut at = 0;
    std::iter::from_fn(move || {
        if at >= html.len() {
            return None;
        }
        let mut end = (at + BYTES_BETWEEN_CHECKS).min(html.len());
        while !html.is_char_boundary(end) {
            end += 1;
        }
        let piece = &html[at..end];
        at = end;
        Some(piece)
    })
}

struct TextSink(RefCell<Text>);

#[derive(Default)]
struct Text {
    out: String,
    pending: String,
    open_skip_tags: Vec<String>,
    open_svg_and_math: usize,
}

impl Text {
    fn flush(&mut self) {
        if !self.pending.is_empty() {
            super::push_text(&mut self.out, &self.pending);
            self.pending.clear();
        }
    }
}

const ELEMENTS_WITHOUT_CONTENT: [&str; 15] =
    ["area", "base", "br", "col", "embed", "hr", "img", "image", "input", "keygen", "link", "meta", "param", "source", "wbr"];

impl TokenSink for TextSink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut t = self.0.borrow_mut();
        match token {
            Token::TagToken(tag) => {
                t.flush();
                let name: &str = &tag.name;
                let empty = ELEMENTS_WITHOUT_CONTENT.contains(&name)
                    || (tag.self_closing && (t.open_svg_and_math > 0 || matches!(name, "svg" | "math")));
                match tag.kind {
                    TagKind::StartTag => {
                        if matches!(name, "svg" | "math") && !empty {
                            t.open_svg_and_math += 1;
                        }
                        if super::SKIP_TAGS.contains(&name) && !empty {
                            t.open_skip_tags.push(name.to_string());
                        }
                        if t.open_skip_tags.is_empty() {
                            super::open_tag(&mut t.out, name);
                        }
                        if t.open_svg_and_math == 0 {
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
                            t.open_svg_and_math = t.open_svg_and_math.saturating_sub(1);
                        }
                        if let Some(i) = t.open_skip_tags.iter().rposition(|s| s == name) {
                            t.open_skip_tags.truncate(i);
                        }
                    }
                }
            }
            Token::CharacterTokens(s) if t.open_skip_tags.is_empty() => t.pending.push_str(&s),
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.0.borrow().open_svg_and_math > 0
    }
}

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
