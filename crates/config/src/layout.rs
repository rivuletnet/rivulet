//! The rules of a configuration source as their author laid them out: the
//! blocks they are written in, the comments of these and of single rules,
//! and changes that keep all of it.
//!
//! A blank line or a comment between two rules begins another block. A
//! comment is above the block that follows it, unless it is directly below
//! a rule and set off from the next one: then it is below that block. What
//! is on the last line of a rule or within its braces is the comment of that
//! rule alone, and so is what is above and below a block of one rule. The
//! comment of a block of several is of none of them, and stays when one is
//! changed, moved or removed.
//!
//! Where a blank line sets off every rule, it is how the author writes rules
//! and makes no blocks; only comments do, and one directly at a rule is of
//! that rule.
use crate::{RuleSection, comments, edit::gaps, source};
use jsonc_parser::{Scanner, ScannerOptions, tokens::Token};
use serde_json::Value;
use std::{collections::BTreeSet, ops::Range};

/// Why rules cannot be made a block.
pub(crate) const COMMENT_BETWEEN: &str = "there is a comment between these rules, which would be about none of them; remove it first or take other rules";
pub(crate) const COMMENT_SHARED: &str = "rules that are not among these would come under another comment or lose theirs; take them, too, or fewer";

/// Rules written together.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleBlock {
    /// Position of its first rule in `rules`.
    pub first: usize,
    /// Whether a blank line sets it off from the block before.
    pub spaced: bool,
    /// The lines above it, without comment marks.
    pub above: Option<String>,
    /// The lines below it.
    pub below: Option<String>,
}

/// The comment of one rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleComment {
    /// Position of the rule in `rules`.
    pub index: usize,
    /// All of it: `beside` and, for the only rule of a block, what is above
    /// and below that.
    pub text: String,
    /// The part on its last line or within its braces.
    pub beside: Option<String>,
}

/// What the author wrote around the route rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RuleLayout {
    /// The blocks; none when they are one without a comment.
    pub blocks: Vec<RuleBlock>,
    /// The comments of the rules that have one.
    pub comments: Vec<RuleComment>,
}

/// How the route rules of the configuration source `text` are laid out.
/// `None` when it does not hold exactly `rules`.
pub fn rule_layout(text: &str, rules: &[Value]) -> Option<RuleLayout> {
    let doc = source::parse(text).ok()?;
    let written = doc.value.get("rules").and_then(Value::as_array);
    if written.map_or(&[][..], Vec::as_slice) != rules {
        return None;
    }
    Some(List::read(&doc, RuleSection::Rules).map_or_else(RuleLayout::default, |l| l.layout()))
}

/// The rules of `section`.
pub(crate) fn values(doc: &source::Document, section: RuleSection) -> &[Value] {
    doc.value
        .pointer(pointer(section))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn pointer(section: RuleSection) -> &'static str {
    match section {
        RuleSection::Rules => "/rules",
        RuleSection::DnsRules => "/dns/rules",
    }
}

/// A piece of what is between two values.
#[derive(Clone, Debug, PartialEq)]
enum Bit {
    Space(String),
    Comma,
    Comment(String),
}
impl Bit {
    fn text(&self) -> &str {
        match self {
            Self::Space(text) | Self::Comment(text) => text,
            Self::Comma => ",",
        }
    }
    fn comment(&self) -> Option<&str> {
        match self {
            Self::Comment(text) => Some(text),
            _ => None,
        }
    }
}

/// A line with the line break before it.
#[derive(Clone, Debug, PartialEq)]
struct Line {
    newline: String,
    bits: Vec<Bit>,
}
impl Line {
    fn blank(&self) -> bool {
        self.bits.iter().all(|bit| matches!(bit, Bit::Space(_)))
    }
    fn commented(&self) -> bool {
        self.bits.iter().any(|bit| bit.comment().is_some())
    }
    fn indent(&self) -> &str {
        match self.bits.first() {
            Some(Bit::Space(space)) => space,
            _ => "",
        }
    }
}

/// What is between two rules, before the first or after the last.
#[derive(Clone, Debug, Default)]
struct Gap {
    /// The rest of the line of what is before.
    same: Vec<Bit>,
    /// The lines between.
    lines: Vec<Line>,
    /// The start of the line of what follows, unless that is on the same.
    lead: Option<Line>,
}

/// A comment of a gap: the line it is on, `lines.len()` for the lead, and
/// its place in there.
type Spot = (usize, usize);

/// Comments on lines that follow each other.
#[derive(Clone, Debug)]
struct Para {
    /// Its lines, the lead counting as one after the last.
    at: Range<usize>,
    /// The comments with words: not those of a rule that is commented out.
    spots: Vec<Spot>,
    /// Without a blank line to what is before.
    top: bool,
    /// Without a blank line to what follows.
    bottom: bool,
}

impl Gap {
    fn read(text: &str) -> Self {
        let mut gap = Self::default();
        let mut line = Line {
            newline: String::new(),
            bits: Vec::new(),
        };
        let mut first = true;
        for bit in bits(text) {
            match bit {
                Piece::Newline(newline) => {
                    let next = Line {
                        newline: newline.to_owned(),
                        bits: Vec::new(),
                    };
                    let done = std::mem::replace(&mut line, next);
                    if std::mem::take(&mut first) {
                        gap.same = done.bits;
                    } else {
                        gap.lines.push(done);
                    }
                }
                Piece::Space(text) => line.bits.push(Bit::Space(text.to_owned())),
                Piece::Comment(text) => line.bits.push(Bit::Comment(text.to_owned())),
                Piece::Comma => line.bits.push(Bit::Comma),
            }
        }
        if first {
            gap.same = line.bits;
        } else {
            gap.lead = Some(line);
        }
        gap
    }

    fn write(&self, out: &mut String) {
        let bits = |bits: &[Bit], out: &mut String| {
            for bit in bits {
                out.push_str(bit.text());
            }
        };
        bits(&self.same, out);
        for line in self.lines.iter().chain(&self.lead) {
            out.push_str(&line.newline);
            bits(&line.bits, out);
        }
    }

    fn line(&self, at: usize) -> Option<&Line> {
        self.lines.get(at).or(self.lead.as_ref())
    }
    fn raw(&self, (line, bit): Spot) -> &str {
        self.line(line).map_or("", |line| line.bits[bit].text())
    }
    fn blank(&self) -> bool {
        self.lines.iter().any(Line::blank)
    }

    /// The comments on lines of their own, or before what follows.
    fn paras(&self) -> Vec<Para> {
        let mut found: Vec<Para> = Vec::new();
        let mut open = false;
        let mut blank = false;
        let last = self.lines.len();
        for (at, line) in self.lines.iter().chain(&self.lead).enumerate() {
            if line.commented() {
                if !open {
                    found.push(Para {
                        at: at..at,
                        spots: Vec::new(),
                        top: !blank,
                        bottom: true,
                    });
                    open = true;
                }
                let para = found.last_mut().expect("one is open");
                para.at.end = at + 1;
                let comments = line.bits.iter().enumerate();
                para.spots
                    .extend(comments.filter_map(|(i, b)| b.comment().map(|_| (at, i))));
            } else if at < last && line.blank() {
                blank = true;
                open = false;
                if let Some(para) = found.last_mut() {
                    para.bottom = false;
                }
            }
        }
        for para in &mut found {
            let words: Vec<String> = para
                .spots
                .iter()
                .map(|spot| comments::words(self.raw(*spot)).join("\n"))
                .collect();
            let mut out = comments::commented_out(&words, false).into_iter();
            para.spots.retain(|_| !out.next().unwrap_or(false));
        }
        found.retain(|para| !self.words(para).is_empty());
        found
    }

    fn words(&self, para: &Para) -> Vec<String> {
        let words = para.spots.iter();
        comments::tidy(words.flat_map(|s| comments::words(self.raw(*s))).collect())
    }

    /// The comments on the line of what is before, but for a rule that is
    /// commented out there.
    fn beside(&self) -> Vec<usize> {
        let spots: Vec<usize> = (0..self.same.len())
            .filter(|i| self.same[*i].comment().is_some())
            .collect();
        let words: Vec<String> = spots
            .iter()
            .map(|i| comments::words(self.same[*i].text()).join("\n"))
            .collect();
        let out = comments::commented_out(&words, false);
        spots
            .into_iter()
            .zip(out)
            .filter_map(|(at, out)| (!out).then_some(at))
            .collect()
    }

    /// Takes the comments of `para` out, with their lines where nothing else
    /// is on them. `edges` tells whether nothing is before and after the gap.
    fn take(&mut self, para: &Para, edges: (bool, bool)) -> Vec<Line> {
        let mut taken = Vec::new();
        for at in para.at.clone().rev() {
            let lead = at == self.lines.len();
            let Some(line) = (if lead {
                self.lead.as_mut()
            } else {
                self.lines.get_mut(at)
            }) else {
                continue;
            };
            let gone: Vec<usize> = para
                .spots
                .iter()
                .filter_map(|(l, bit)| (*l == at).then_some(*bit))
                .collect();
            if gone.is_empty() {
                continue;
            }
            let mut out = Line {
                newline: line.newline.clone(),
                bits: vec![Bit::Space(line.indent().to_owned())],
            };
            for bit in gone.into_iter().rev() {
                if line.bits.len() > bit + 1 && matches!(line.bits[bit + 1], Bit::Space(_)) {
                    line.bits.remove(bit + 1);
                }
                out.bits.insert(1, line.bits.remove(bit));
            }
            let mut spaced = Vec::new();
            for bit in out.bits {
                if spaced.len() > 1 {
                    spaced.push(Bit::Space(" ".into()));
                }
                spaced.push(bit);
            }
            out.bits = spaced;
            if !lead && line.blank() {
                self.lines.remove(at);
            }
            taken.insert(0, out);
        }
        self.close(para.at.start, edges);
        taken
    }

    /// Leaves no two blank lines, nor one at an end that had none, where
    /// something was taken out before line `at`.
    fn close(&mut self, at: usize, (top, bottom): (bool, bool)) {
        let at = at.min(self.lines.len());
        let blanks =
            |lines: &mut dyn Iterator<Item = &Line>| lines.take_while(|l| l.blank()).count();
        let up = blanks(&mut self.lines[..at].iter().rev());
        let down = blanks(&mut self.lines[at..].iter());
        let begins = top && up == at;
        if bottom && !begins && at + down == self.lines.len() {
            self.lines.drain(at - up..at);
        } else if begins || up > 0 && down > 0 {
            self.lines.drain(at..at + down);
        }
    }

    /// Whether there is a comma after what is before.
    fn comma(&self) -> bool {
        let lines = self.lines.iter().chain(&self.lead);
        lines
            .flat_map(|line| &line.bits)
            .chain(&self.same)
            .any(|bit| *bit == Bit::Comma)
    }
    /// Has exactly one comma, or none.
    fn set_comma(&mut self, want: bool) {
        let mut left = usize::from(want);
        let mut keep = |bit: &Bit| *bit != Bit::Comma || std::mem::replace(&mut left, 0) > 0;
        self.same.retain(&mut keep);
        self.lines.retain_mut(|line| {
            let before = line.bits.len();
            line.bits.retain(&mut keep);
            line.bits.len() == before || !line.blank()
        });
        if let Some(lead) = &mut self.lead {
            lead.bits.retain(&mut keep);
        }
        if left > 0 {
            // Before a comment that ends the line, but not in one between
            // two rules on it.
            let comment = self.same.iter().rposition(|bit| bit.comment().is_some());
            let at = comment.filter(|_| self.lead.is_none());
            self.same.insert(at.map_or(0, |at| at + 1), Bit::Comma);
        }
    }
    /// The spaces at the end of its first line.
    fn trim(&mut self) {
        while matches!(self.same.last(), Some(Bit::Space(_))) {
            self.same.pop();
        }
    }
}

enum Piece<'a> {
    Newline(&'a str),
    Space(&'a str),
    Comma,
    Comment(&'a str),
}

/// Where the comment that `text` begins with ends.
fn comment_end(text: &str) -> Option<usize> {
    if text.starts_with("//") {
        return Some(text.find(['\n', '\r']).unwrap_or(text.len()));
    }
    let block = text.strip_prefix("/*")?;
    Some(block.find("*/").map_or(text.len(), |at| at + 4))
}

/// What is between two values, in its pieces.
fn bits(text: &str) -> impl Iterator<Item = Piece<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let space = |c: char| c.is_whitespace() && !matches!(c, '\n' | '\r');
        let first = rest.chars().next()?;
        let (len, kind): (usize, fn(&str) -> Piece<'_>) = if rest.starts_with("\r\n") {
            (2, |s| Piece::Newline(s))
        } else if matches!(first, '\n' | '\r') {
            (1, |s| Piece::Newline(s))
        } else if first == ',' {
            (1, |_| Piece::Comma)
        } else if let Some(end) = comment_end(rest) {
            (end, |s| Piece::Comment(s))
        } else {
            let end = rest.find(|c| !space(c)).unwrap_or(rest.len());
            (end.max(first.len_utf8()), |s| Piece::Space(s))
        };
        let (piece, left) = rest.split_at(len);
        rest = left;
        Some(kind(piece))
    })
}

/// A rule taken out, as it was written.
#[derive(Clone, Debug, Default)]
pub(crate) struct Written {
    value: String,
    /// The comments on its line and the space around them.
    beside: Vec<Bit>,
    /// What was its own above and below it.
    above: Vec<Line>,
    below: Vec<Line>,
    indent: String,
}

impl Written {
    /// A new rule, written as `value`.
    pub fn new(value: String) -> Self {
        Self {
            value,
            ..Self::default()
        }
    }
}

/// Next to which rule another one goes, in the same block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Side {
    /// Above the rule at the place, and above a comment there that is of
    /// this rule alone.
    Before { shared: bool },
    /// Directly below the rule before the place.
    After,
    /// Below them all, and not under a comment that is of the last alone.
    Last,
}

/// What the blocks are to be.
struct Expected {
    /// The first rules of them.
    starts: BTreeSet<usize>,
    /// What is above and below the block of each rule.
    comments: Vec<(Option<String>, Option<String>)>,
    /// What is below the last block, but set off from it: it may be below
    /// another one that becomes the last.
    end: Option<String>,
}
impl Expected {
    /// Blocks without a comment cannot be told apart where a blank line sets
    /// off every rule, nor need they be.
    fn met_by(&self, list: &List) -> bool {
        let blocks = list.blocks();
        let starts: BTreeSet<usize> = blocks.iter().map(|b| b.first).collect();
        let mut of = blocks.iter().peekable();
        let mut now = None;
        let same = self
            .comments
            .iter()
            .enumerate()
            .all(|(at, (above, below))| {
                if of.peek().is_some_and(|b| b.first == at) {
                    now = of.next();
                }
                now.is_some_and(|b| {
                    let left = below.is_some() && *below == self.end && of.peek().is_some();
                    b.above == *above && (b.below == *below || left && b.below.is_none())
                })
            });
        same && (starts == self.starts
            || list.spread
                && starts.is_subset(&self.starts)
                && self.starts.difference(&starts).all(|at| {
                    let bare = |at: usize| self.comments[at] == (None, None);
                    bare(*at) && bare(at - 1)
                }))
    }
}

/// Where a part of a rule's comment is.
#[derive(Clone, Debug)]
enum Part {
    /// In the gap before (`false`) or after (`true`) the rule.
    Lines(bool, Para),
    /// Comments within the rule that follow each other.
    Within(Vec<Range<usize>>),
    /// Comments on the line of what is before this gap: the last one of a
    /// rule, or that of the bracket.
    Beside(usize, Vec<usize>),
}

/// The rules of one section and everything between them.
#[derive(Clone)]
pub(crate) struct List {
    before: String,
    rules: Vec<String>,
    /// One more than rules.
    gaps: Vec<Gap>,
    after: String,
    newline: String,
    /// Whether the last rule has a comma, too.
    trailing: bool,
    /// Whether a blank line sets off every rule.
    pub spread: bool,
}

impl List {
    pub fn read(doc: &source::Document, section: RuleSection) -> Option<Self> {
        let text = doc.text();
        let base = doc
            .value_offset(pointer(section))
            .filter(|at| text[*at..].starts_with('['))?;
        let (values, end) = elements(text, base)?;
        let mut from = base + 1;
        let mut gaps = Vec::with_capacity(values.len() + 1);
        for value in &values {
            gaps.push(Gap::read(&text[from..value.start]));
            from = value.end;
        }
        gaps.push(Gap::read(&text[from..end]));
        let newline = match text.find('\n') {
            Some(at) if text[..at].ends_with('\r') => "\r\n",
            _ => "\n",
        };
        Some(Self {
            before: text[..=base].to_owned(),
            trailing: !values.is_empty() && gaps.last().is_some_and(Gap::comma),
            spread: values.len() > 1 && gaps[1..values.len()].iter().all(Gap::blank),
            rules: values.into_iter().map(|v| text[v].to_owned()).collect(),
            gaps,
            after: text[end..].to_owned(),
            newline: newline.to_owned(),
        })
    }

    pub fn write(&self) -> String {
        let mut out = self.before.clone();
        for (gap, rule) in self.gaps.iter().zip(&self.rules) {
            gap.write(&mut out);
            out.push_str(rule);
        }
        self.gaps[self.rules.len()].write(&mut out);
        out + &self.after
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }
    /// How the rule at `at` is written.
    pub fn text(&self, at: usize) -> &str {
        &self.rules[at]
    }

    /// The comments of gap `at` that are below the rule before it, and those
    /// that are above the one after it.
    fn sides(&self, at: usize) -> (Vec<Para>, Vec<Para>) {
        let mut paras = self.gaps[at].paras();
        let below = if at == 0 {
            0
        } else if at == self.len() {
            paras.len()
        } else {
            usize::from(paras.first().is_some_and(|p| p.top && !p.bottom))
        };
        let above = paras.split_off(below);
        (paras, above)
    }
    /// Whether another block begins after gap `at`.
    pub fn splits(&self, at: usize) -> bool {
        if at == 0 || at == self.len() {
            return true;
        }
        let touched = || self.gaps[at - 1].paras().last().is_some_and(|p| p.bottom);
        !self.gaps[at].paras().is_empty()
            || if self.spread {
                touched()
            } else {
                self.gaps[at].blank()
            }
    }
    /// What is above and below the rule at `at` and its own: that of a
    /// block it is alone in. Only what is nearest is: further ones title
    /// more than it.
    fn own(&self, at: usize) -> (Option<Para>, Option<Para>) {
        if !(self.splits(at) && self.splits(at + 1)) {
            return (None, None);
        }
        let above = self.sides(at).1.pop();
        let below = self.sides(at + 1).0.into_iter().next();
        (above, below.filter(|p| p.top))
    }

    fn parts(&self, at: usize) -> Vec<(Part, Vec<String>)> {
        let (above, below) = self.own(at);
        let mut parts = Vec::new();
        if let Some(para) = above {
            let words = self.gaps[at].words(&para);
            parts.push((Part::Lines(false, para), words));
        } else if at == 0 && self.splits(1) {
            parts.extend(self.title());
        }
        parts.extend(self.beside(at));
        if let Some(para) = below {
            let words = self.gaps[at + 1].words(&para);
            parts.push((Part::Lines(true, para), words));
        }
        parts
    }
    /// The parts that are within the rule or on its last line.
    fn beside(&self, at: usize) -> Vec<(Part, Vec<String>)> {
        let rule = &self.rules[at];
        let words = |raws: &mut dyn Iterator<Item = &str>| {
            comments::tidy(raws.flat_map(comments::words).collect())
        };
        let mut parts: Vec<(Part, Vec<String>)> = within(rule)
            .into_iter()
            .map(|group| {
                let words = words(&mut group.iter().map(|r| &rule[r.clone()]));
                (Part::Within(group), words)
            })
            .collect();
        let gap = &self.gaps[at + 1];
        let beside = gap.beside();
        let lines = words(&mut beside.iter().map(|i| gap.same[*i].text()));
        parts.push((Part::Beside(at + 1, beside), lines));
        parts.retain(|(_, words)| !words.is_empty());
        parts
    }

    /// The comment on the line of the bracket.
    fn title(&self) -> Option<(Part, Vec<String>)> {
        let gap = &self.gaps[0];
        let beside = gap.beside();
        let raws = beside.iter().map(|i| gap.same[*i].text());
        let words = comments::tidy(raws.flat_map(comments::words).collect());
        (!words.is_empty()).then_some((Part::Beside(0, beside), words))
    }

    /// The blocks, also when they are one without a comment.
    fn blocks(&self) -> Vec<RuleBlock> {
        let mut blocks: Vec<RuleBlock> = Vec::new();
        let join = |at: usize, paras: Vec<Para>| -> Vec<String> {
            let gap = &self.gaps[at];
            paras.iter().map(|p| gap.words(p).join("\n")).collect()
        };
        let text = |paras: Vec<String>| (!paras.is_empty()).then(|| paras.join("\n\n"));
        for at in (0..self.len()).filter(|at| self.splits(*at)) {
            let (below, above) = self.sides(at);
            if let Some(block) = blocks.last_mut() {
                block.below = text(join(at, below));
            }
            let mut above = join(at, above);
            if let Some((_, title)) = self.title().filter(|_| at == 0) {
                above.insert(0, title.join("\n"));
            }
            blocks.push(RuleBlock {
                first: at,
                spaced: at > 0 && !self.spread && self.gaps[at].blank(),
                above: text(above),
                below: None,
            });
        }
        let last = self.sides(self.len()).0;
        if let Some(block) = blocks.last_mut() {
            block.below = text(join(self.len(), last));
        }
        blocks
    }

    fn layout(&self) -> RuleLayout {
        let mut layout = RuleLayout::default();
        if self.rules.is_empty() {
            return layout;
        }
        layout.blocks = self.blocks();
        if let [block] = &layout.blocks[..]
            && block.above.is_none()
            && block.below.is_none()
        {
            layout.blocks.clear();
        }
        layout.comments = (0..self.len())
            .filter_map(|index| {
                Some(RuleComment {
                    index,
                    text: joined(self.parts(index))?,
                    beside: joined(self.beside(index)),
                })
            })
            .collect();
        layout
    }

    /// The comment of the rule at `at`.
    pub fn comment_of(&self, at: usize) -> Option<String> {
        joined(self.parts(at))
    }

    fn indent(&self, at: usize) -> String {
        let own = |line: &Line| line.indent().to_owned();
        let leads = self.gaps[..self.len()].iter().map(|gap| gap.lead.as_ref());
        let near = leads.clone().skip(at).chain(leads).flatten().next();
        near.map_or_else(
            || {
                let end = self.gaps[self.len()].lead.as_ref();
                format!("{}  ", end.map(own).unwrap_or_default())
            },
            own,
        )
    }
    fn blank(&self) -> Line {
        Line {
            newline: self.newline.clone(),
            bits: Vec::new(),
        }
    }
    fn lead(&self, indent: String) -> Line {
        Line {
            newline: self.newline.clone(),
            bits: vec![Bit::Space(indent)],
        }
    }

    /// A heading on the opening bracket is the first rule's when
    /// nothing closer titles its block of one. Give it a line before
    /// separating that rule from the bracket.
    fn detach_title(&mut self) {
        if self.rules.is_empty() || !self.splits(1) || !self.gaps[0].paras().is_empty() {
            return;
        }
        let Some((Part::Beside(_, spots), _)) = self.title() else {
            return;
        };
        let indent = self.indent(0);
        let mut line = self.lead(indent.clone());
        for &i in &spots {
            if line.bits.len() > 1 {
                line.bits.push(Bit::Space(" ".into()));
            }
            line.bits.push(self.gaps[0].same[i].clone());
        }
        self.rewrite(0, &Part::Beside(0, spots), &[]);
        self.gaps[0].lines.push(line);
        if self.gaps[0].lead.is_none() {
            self.gaps[0].lead = Some(self.lead(indent));
        }
    }

    /// Takes the rule at `at` out, with its comment.
    pub fn remove(&mut self, at: usize) -> Written {
        let (first, last) = (at == 0, at + 1 == self.len());
        if first {
            self.detach_title();
        }
        let indent = self.indent(at);
        let (above, below) = self.own(at);
        let below = below.map(|p| self.gaps[at + 1].take(&p, (false, last)));
        let above = above.map(|p| self.gaps[at].take(&p, (first, false)));
        let mut after = self.gaps.remove(at + 1);
        let mut gap = std::mem::take(&mut self.gaps[at]);
        let beside = std::mem::take(&mut after.same);
        let junction = gap.lines.len();
        match (gap.lead.take(), after.lead.take()) {
            (Some(lead), Some(end)) => {
                // What was before the rule on its line, and is not its own.
                if lead.commented() {
                    gap.lines.push(lead);
                }
                gap.lines.append(&mut after.lines);
                gap.lead = Some(end);
            }
            (Some(lead), None) if !last => gap.lead = Some(lead),
            (Some(lead), None) => {
                let ends = gap.same.last().and_then(Bit::comment);
                if !gap.lines.is_empty() || ends.is_some_and(|c| c.starts_with("//")) {
                    gap.lead = Some(lead);
                }
            }
            (None, Some(end)) => {
                gap.trim();
                gap.lines = after.lines;
                gap.lead = Some(end);
            }
            (None, None) if last => {
                gap.set_comma(false);
                gap.trim();
                if let Some(space @ Bit::Space(_)) = beside.last() {
                    gap.same.push(space.clone());
                }
            }
            (None, None) => {}
        }
        gap.close(junction, (first, last));
        self.gaps[at] = gap;
        let value = self.rules.remove(at);
        let left = self.len();
        self.gaps[at].set_comma(at > 0 && (at < left || self.trailing));
        Written {
            value,
            beside: {
                let last = beside.iter().rposition(|bit| bit.comment().is_some());
                let beside = beside.into_iter().take(last.map_or(0, |last| last + 1));
                beside.filter(|bit| *bit != Bit::Comma).collect()
            },
            above: above.unwrap_or_default(),
            below: below.unwrap_or_default(),
            indent,
        }
    }

    /// Puts `rule` in at `at`; with its comment if `with_comment`.
    pub fn insert(&mut self, at: usize, side: Side, rule: &Written, with_comment: bool) {
        let side = match side {
            Side::Before { .. } if at == self.len() => Side::After,
            Side::After | Side::Last if at == 0 => Side::Before { shared: false },
            side => side,
        };
        if (at == 0 && matches!(side, Side::Before { shared: false }))
            || (self.len() == 1 && side == Side::Last)
        {
            self.detach_title();
        }
        let of_last = side == Side::Last && matches!(self.own(at - 1), (Some(_), _) | (_, Some(_)));
        let apart = self.spread || of_last;
        let own = (at < self.len()).then(|| self.own(at).0).flatten();

        let gap = std::mem::take(&mut self.gaps[at]);
        let alone = self.rules.is_empty();
        let indent = if alone {
            rule.indent.clone()
        } else {
            self.indent(if matches!(side, Side::Before { .. }) {
                at
            } else {
                at - 1
            })
        };
        let spaces = |n: &str| vec![Bit::Space(n.to_owned())];
        let (mut left, mut right) = (Gap::default(), Gap::default());
        match (gap.lead, side) {
            (Some(lead), side) => {
                let gap = Gap {
                    lead: Some(lead),
                    ..gap
                };
                let count = gap.lines.len();
                let cut = match side {
                    _ if alone => 0,
                    Side::Before { shared: true } => count,
                    Side::Before { shared: false } => own.as_ref().map_or(count, |p| p.at.start),
                    // What is below several stays below them all.
                    Side::After | Side::Last if !apart => 0,
                    Side::After | Side::Last => {
                        let paras = gap.paras();
                        paras.first().filter(|p| p.top).map_or(0, |p| p.at.end)
                    }
                };
                let mut lines = gap.lines;
                right.lines = lines.split_off(cut.min(count));
                // A detached heading needs a blank *above* it as well.
                // Otherwise it reads as the footer of the inserted rule.
                if matches!(side, Side::Before { shared: false })
                    && own.is_some_and(|p| !p.bottom)
                    && !right.lines.first().is_some_and(Line::blank)
                {
                    right.lines.insert(0, self.blank());
                }
                right.lead = gap.lead;
                left = Gap {
                    same: gap.same,
                    lines,
                    lead: Some(self.lead(indent.clone())),
                };
                if apart && !alone {
                    if at > 0 && !left.blank() {
                        left.lines.push(self.blank());
                    }
                    if at < self.len() && !right.blank() {
                        right.lines.insert(0, self.blank());
                    }
                }
            }
            (None, Side::Before { .. }) => {
                left.same = gap.same;
                if !alone {
                    right.same = spaces(" ");
                }
            }
            (None, Side::After | Side::Last) if at < self.len() => {
                left.same = gap.same;
                right.same = spaces(" ");
            }
            (None, Side::After | Side::Last) => {
                left.same = gap.same;
                let end = left.same.last().cloned();
                left.trim();
                if let Some(space @ Bit::Space(_)) = end {
                    right.same.push(space);
                }
                if self.gaps[at - 1].lead.is_some() {
                    left.lead = Some(self.lead(indent.clone()));
                } else {
                    left.same.push(Bit::Space(" ".into()));
                }
            }
        }
        left.set_comma(at > 0);
        self.rules.insert(at, rule.value.clone());
        self.gaps[at] = left;
        self.gaps.insert(at + 1, right);
        let comma = at + 1 < self.len() || self.trailing;
        self.gaps[at + 1].set_comma(comma);
        if !with_comment {
            return;
        }
        let lines = |lines: &[Line]| -> Vec<String> {
            let bits = lines.iter().flat_map(|line| &line.bits);
            bits.filter_map(Bit::comment)
                .flat_map(comments::words)
                .collect()
        };
        let own_lines = self.gaps[at].lead.is_some() && self.gaps[at + 1].lead.is_some();
        // Directly above another rule it would be about that one, too.
        let next = &self.gaps[at + 1];
        let apart = if rule.below.is_empty() {
            at + 1 == self.len() || next.blank() || !next.paras().is_empty()
        } else {
            next.lines.first().is_none_or(Line::blank) && (at + 1 == self.len() || next.blank())
        };
        // A footer by itself would extend to the preceding rules, and a
        // heading placed under another would become part of that heading.
        let separate = if rule.above.is_empty() {
            rule.below.is_empty() || self.splits(at)
        } else {
            self.sides(at).1.is_empty() && self.sides(at + 1).0.is_empty()
        };
        if own_lines && separate && (self.spread || alone || apart) {
            self.gaps[at].lines.extend(rule.above.iter().cloned());
            let below = rule.below.iter().cloned();
            self.gaps[at + 1].lines.splice(..0, below);
            self.put_beside(at, &rule.beside);
        } else if rule.above.is_empty() && rule.below.is_empty() {
            self.put_beside(at, &rule.beside);
        } else {
            let beside = rule.beside.iter().filter_map(Bit::comment);
            let mut all = lines(&rule.above);
            all.extend(beside.flat_map(comments::words));
            all.extend(lines(&rule.below));
            self.add_beside(at, &comments::tidy(all));
        }
    }

    /// Writes these comments on the line of the rule at `at`, which has none.
    fn put_beside(&mut self, at: usize, comments: &[Bit]) {
        let ends = self.gaps[at + 1].lead.is_some();
        let next = format!("{}{}   ", self.newline, self.indent(at));
        let bits = comments.iter().map(|bit| match bit.comment() {
            Some(raw) if !ends && raw.starts_with("//") => {
                Bit::Comment(comments::block(&comments::words(raw), &next))
            }
            _ => bit.clone(),
        });
        let bits: Vec<Bit> = bits.collect();
        let gap = &mut self.gaps[at + 1];
        if ends {
            gap.trim();
            gap.same.extend(bits);
        } else {
            gap.same.splice(..0, bits);
        }
    }
    /// Writes `lines` as a comment on the line of the rule at `at`.
    fn add_beside(&mut self, at: usize, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let next = format!("{}{}   ", self.newline, self.indent(at));
        let gap = &mut self.gaps[at + 1];
        let ended = gap
            .same
            .iter()
            .position(|bit| bit.comment().is_some_and(|c| c.starts_with("//")));
        let text = match lines {
            [line] if gap.lead.is_some() && ended.is_none() => comments::mark(line),
            lines => comments::block(lines, &next),
        };
        let mut bits = vec![Bit::Space(" ".into()), Bit::Comment(text)];
        if let Some(ended) = ended {
            bits.rotate_left(1);
            gap.same.splice(ended..ended, bits);
        } else if gap.lead.is_some() {
            gap.trim();
            gap.same.extend(bits);
        } else {
            gap.same.splice(..0, bits);
        }
    }

    /// Makes `comment` the comment of the rule at `at`, none when it is
    /// empty. What stays the same of it is left alone.
    pub fn comment(&mut self, at: usize, comment: &str) {
        let new = comments::tidy(comments::split(comment));
        let parts = self.parts(at);
        let old: Vec<&String> = parts.iter().flat_map(|(_, words)| words).collect();
        if old.iter().copied().eq(&new) {
            return;
        }
        if old.is_empty() {
            return self.add_beside(at, &new);
        }
        let as_was = self.clone();
        self.change(at, &parts, &new);
        // A part taken out may have been what kept the next rule apart: what
        // is left above would then be about both.
        let now: Vec<String> = self.parts(at).into_iter().flat_map(|(_, w)| w).collect();
        if !comments::tidy(now).ends_with(&new) {
            *self = as_was;
            for (part, _) in parts.iter().rev() {
                self.rewrite(at, part, &[]);
            }
            self.add_beside(at, &new);
        }
    }

    /// Makes the lines of `parts`, of the rule at `at`, those of `new`.
    fn change(&mut self, at: usize, parts: &[(Part, Vec<String>)], new: &[String]) {
        // Which part each line is of; what is added to one goes there, too.
        let old: Vec<(usize, &String)> = (parts.iter().enumerate())
            .flat_map(|(i, (_, words))| words.iter().map(move |word| (i, word)))
            .collect();
        let mut lines: Vec<Vec<String>> = vec![Vec::new(); parts.len()];
        let mut kept = 0;
        let words: Vec<&String> = old.iter().map(|(_, word)| *word).collect();
        let gaps = gaps(&words, &new.iter().collect::<Vec<_>>());
        for (olds, news) in gaps.unwrap_or_else(|| vec![(0..words.len(), 0..new.len())]) {
            for (part, word) in &old[kept..olds.start] {
                lines[*part].push((*word).clone());
            }
            kept = olds.end;
            let to = if olds.is_empty() {
                olds.start.saturating_sub(1)
            } else {
                olds.start
            };
            lines[old[to].0].extend_from_slice(&new[news]);
        }
        for (part, word) in &old[kept..] {
            lines[*part].push((*word).clone());
        }
        let changed = parts.iter().zip(lines).filter(|((_, old), new)| old != new);
        let changed: Vec<_> = changed.collect();
        // From the last one, so that the places of the others stay.
        for ((part, _), lines) in changed.into_iter().rev() {
            self.rewrite(at, part, &lines);
        }
    }

    /// Makes the rules from `first` to `last`, the end of its block without
    /// one, a block with these comments; one that is not given stays. The
    /// other rules keep what is above and below them, or else nothing is
    /// changed.
    pub fn set_block(
        &mut self,
        first: usize,
        last: Option<usize>,
        above: Option<&str>,
        below: Option<&str>,
    ) -> Result<(), &'static str> {
        let blocks = self.blocks();
        let of = |at: usize| blocks.iter().rposition(|b| b.first <= at).unwrap_or(0);
        let end = |block: usize| blocks.get(block + 1).map_or(self.len(), |b| b.first) - 1;
        let (from, last) = (of(first), last.unwrap_or_else(|| end(of(first))));
        let to = of(last);
        let (begins, ends) = (blocks[from].first == first, end(to) == last);
        let text = |new: Option<&str>, now: Option<String>| match new {
            Some(new) => {
                let lines = comments::tidy(comments::split(new));
                (!lines.is_empty()).then(|| lines.join("\n"))
            }
            None => now,
        };
        let want = (
            text(above, blocks[from].above.clone().filter(|_| begins)),
            text(below, blocks[to].below.clone().filter(|_| ends)),
        );
        let mine = first..last + 1;
        let after = self.sides(self.len()).0;
        let apart = after.first().is_some_and(|para| !para.top);
        let expected = Expected {
            end: blocks
                .last()
                .and_then(|b| b.below.clone())
                .filter(|_| apart),
            starts: blocks
                .iter()
                .map(|b| b.first)
                .filter(|at| !mine.contains(at))
                .chain([first, last + 1])
                .filter(|at| *at < self.len())
                .collect(),
            comments: (0..self.len())
                .map(|at| {
                    if mine.contains(&at) {
                        return want.clone();
                    }
                    let block = &blocks[of(at)];
                    (block.above.clone(), block.below.clone())
                })
                .collect(),
        };
        if expected.met_by(self) {
            return Ok(());
        }
        if (first + 1..=last).any(|at| !self.gaps[at].paras().is_empty()) {
            return Err(COMMENT_BETWEEN);
        }
        // Where they are, or else anew directly at the rules.
        for anew in [false, true] {
            let mut new = self.clone();
            new.write_block(first..last + 1, (begins, ends), &want, anew);
            if !expected.met_by(&new) && new.spread {
                new.tighten(&expected.starts);
            }
            if expected.met_by(&new) {
                *self = new;
                return Ok(());
            }
        }
        Err(COMMENT_SHARED)
    }

    /// Sets the rules `of` off, but for the ends that `are` those of a block
    /// already, and writes the comments above and below them.
    fn write_block(
        &mut self,
        of: Range<usize>,
        are: (bool, bool),
        (above, below): &(Option<String>, Option<String>),
        anew: bool,
    ) {
        if [of.start, of.end]
            .iter()
            .any(|at| self.gaps[*at].lead.is_none())
        {
            self.break_lines();
        }
        if !self.spread {
            for gap in &mut self.gaps[of.start + 1..of.end] {
                gap.lines.retain(|line| !line.blank());
            }
        }
        for (at, there) in [(of.start, are.0), (of.end, are.1)] {
            if !there {
                self.set_off(at);
            }
        }
        // Directly at the first it would be of that one alone.
        let apart = self.spread && of.len() > 1;
        // The later one first: the places of the other stay.
        self.set_side(of.end, true, apart, below.as_deref(), anew);
        self.set_side(of.start, false, apart, above.as_deref(), anew);
        for at in [of.start, of.end] {
            if self.gaps[at].paras().is_empty() {
                self.set_off(at);
            }
        }
        self.look();
    }

    /// Sees again whether a blank line sets off every rule.
    fn look(&mut self) {
        self.spread = self.len() > 1 && self.gaps[1..self.len()].iter().all(Gap::blank);
    }

    /// Has a blank line in gap `at` between two rules.
    fn set_off(&mut self, at: usize) {
        if at > 0 && at < self.len() && !self.gaps[at].blank() {
            let blank = self.blank();
            self.gaps[at].lines.insert(0, blank);
        }
    }

    /// Writes the blocks that begin at `starts` so that blank lines tell
    /// them apart: none within one, nor between a rule and what is above it.
    fn tighten(&mut self, starts: &BTreeSet<usize>) {
        let count = self.len();
        for (at, gap) in self.gaps[..count].iter_mut().enumerate() {
            if starts.contains(&at) {
                let near = gap.paras().last().map_or(gap.lines.len(), |p| p.at.end);
                let mut at = 0;
                gap.lines.retain(|line| {
                    at += 1;
                    at <= near || !line.blank()
                });
            } else {
                gap.lines.retain(|line| !line.blank());
            }
        }
        self.look();
    }

    /// Puts every rule on a line of its own.
    fn break_lines(&mut self) {
        let line = self.before.rsplit(['\n', '\r']).next().unwrap_or_default();
        let outer = spaces(line).to_owned();
        let inner = if self.gaps[..self.len()].iter().any(|gap| gap.lead.is_some()) {
            self.indent(0)
        } else {
            let more = if outer.starts_with('\t') { "\t" } else { "  " };
            format!("{outer}{more}")
        };
        for at in 0..=self.len() {
            if self.gaps[at].lead.is_none() {
                let indent = if at < self.len() { &inner } else { &outer };
                let lead = self.lead(indent.clone());
                self.gaps[at].trim();
                self.gaps[at].lead = Some(lead);
            }
        }
    }

    /// Makes `text` what is above gap `at`'s next rule or, with `below`,
    /// below the one before it: where that is, or `anew`. A new one above
    /// is `apart` from the rule by a blank line.
    fn set_side(&mut self, at: usize, below: bool, apart: bool, text: Option<&str>, anew: bool) {
        let parts = |list: &Self| {
            let (down, up) = list.sides(at);
            let title = list.title().filter(|_| at == 0);
            let lines = (if below { down } else { up }).into_iter().map(|para| {
                let words = list.gaps[at].words(&para);
                (Part::Lines(below, para), words)
            });
            title.into_iter().chain(lines).collect::<Vec<_>>()
        };
        let read = |list: &Self| -> Vec<String> {
            let words: Vec<_> = parts(list).into_iter().map(|(_, w)| w.join("\n")).collect();
            if words.is_empty() {
                return Vec::new();
            }
            comments::split(&words.join("\n\n"))
        };
        let new = text.map_or_else(Vec::new, comments::split);
        if read(self) == new {
            return;
        }
        let rule = at - usize::from(below);
        let mut old = parts(self);
        if !old.is_empty() {
            let mut fresh = self.clone();
            for (part, _) in old.iter().rev() {
                fresh.rewrite(rule, part, &[]);
            }
            // What is between two parts goes with the first.
            let count = old.len();
            for (_, words) in &mut old[..count - 1] {
                words.push(String::new());
            }
            if !anew {
                self.change(rule, &old, &new);
                if read(self) == new {
                    return;
                }
            }
            *self = fresh;
        }
        if new.is_empty() {
            return;
        }
        let indent = self.indent(rule);
        let lines = new.iter().map(|line| Line {
            newline: self.newline.clone(),
            bits: vec![
                Bit::Space(indent.clone()),
                Bit::Comment(comments::mark(line)),
            ],
        });
        let mut lines: Vec<Line> = lines.collect();
        let blank = self.blank();
        let next = at < self.len();
        let gap = &mut self.gaps[at];
        if below {
            if next && !gap.lines.first().is_some_and(Line::blank) {
                lines.push(blank);
            }
            gap.lines.splice(0..0, lines);
        } else {
            if apart {
                lines.push(blank);
            }
            gap.lines.extend(lines);
        }
    }

    fn rewrite(&mut self, at: usize, part: &Part, lines: &[String]) {
        let lines = comments::tidy(lines.to_vec());
        match part {
            Part::Lines(after, para) => {
                let edges = (!after && at == 0, *after && at + 1 == self.len());
                let gap = &mut self.gaps[at + usize::from(*after)];
                if lines.is_empty() {
                    gap.take(para, edges);
                    return;
                }
                let raws: Vec<&str> = para.spots.iter().map(|s| gap.raw(*s)).collect();
                // A comment between marks stays one.
                let (at, all, count) = replaced(&raws, &lines);
                if let Some(raw) = raws
                    .get(at)
                    .filter(|raw| count > 0 && !raw.starts_with("//"))
                    && let (line, bit) = para.spots[at]
                    && let indent = gap.line(line).map_or("", Line::indent)
                    && let Some(text) = comments::like(raw, &all, &self.newline, indent)
                {
                    let gone = Para {
                        spots: para.spots[at + 1..at + count].to_vec(),
                        ..para.clone()
                    };
                    let bits = match gap.lines.get_mut(line).or(gap.lead.as_mut()) {
                        Some(line) => &mut line.bits,
                        None => return,
                    };
                    bits[bit] = Bit::Comment(text);
                    if !gone.spots.is_empty() {
                        gap.take(&gone, (false, false));
                    }
                    return;
                }
                let (kept, new, gone) = middle(&raws, &lines);
                let first = para.spots.get(kept).or(para.spots.last());
                let (line, _) = *first.expect("a paragraph has comments");
                let past = kept == para.spots.len();
                let indent = gap.line(line).map(|l| l.indent().to_owned());
                let new = new.iter().map(|text| Line {
                    newline: self.newline.clone(),
                    bits: vec![
                        Bit::Space(indent.clone().unwrap_or_default()),
                        Bit::Comment(comments::mark(text)),
                    ],
                });
                let new: Vec<Line> = new.collect();
                let place = (line + usize::from(past)).min(gap.lines.len());
                let changed = Para {
                    at: line..para.at.end,
                    spots: para.spots[kept..kept + gone].to_vec(),
                    ..para.clone()
                };
                // The new ones first: they keep the place.
                let count = new.len();
                gap.lines.splice(place..place, new);
                if gone > 0 {
                    let move_on = |(l, b): &Spot| (l + count, *b);
                    let spots = changed.spots.iter().map(move_on).collect();
                    let at = changed.at.start + count..changed.at.end + count;
                    gap.take(
                        &Para {
                            at,
                            spots,
                            ..changed
                        },
                        (false, false),
                    );
                }
            }
            Part::Within(spots) => {
                let next = &self.newline;
                let rule = &mut self.rules[at];
                let raws: Vec<&str> = spots.iter().map(|r| &rule[r.clone()]).collect();
                let (from, lines, gone) = replaced(&raws, &lines);
                for (i, spot) in spots.iter().enumerate().skip(from).take(gone).rev() {
                    let start = rule[..spot.start].rfind(['\n', '\r']).map_or(0, |i| i + 1);
                    let indent = rule[start..spot.start].to_owned();
                    let own = start > 0 && indent.trim().is_empty();
                    let ends = rule[spot.end..].starts_with(['\n', '\r']);
                    if i > from || lines.is_empty() {
                        let cut = start + indent.trim_end().len();
                        let cut = if own && ends {
                            let line = &rule[..start - 1];
                            line.strip_suffix('\r').unwrap_or(line).len()
                        } else {
                            cut
                        };
                        rule.replace_range(cut..spot.end, "");
                        continue;
                    }
                    let marked = rule[spot.clone()].starts_with("//");
                    let text = if own && ends {
                        let lines: Vec<_> = lines.iter().map(|l| comments::mark(l)).collect();
                        lines.join(&format!("{next}{indent}"))
                    } else if let (true, [line]) = (marked, &lines[..]) {
                        comments::mark(line)
                    } else {
                        comments::block(&lines, &format!("{next}{}   ", spaces(&indent)))
                    };
                    rule.replace_range(spot.clone(), &text);
                }
            }
            Part::Beside(of, spots) => {
                let next = format!("{}{}   ", self.newline, self.indent(at));
                let gap = &mut self.gaps[*of];
                let raws: Vec<&str> = spots.iter().map(|i| gap.same[*i].text()).collect();
                let (from, lines, gone) = replaced(&raws, &lines);
                for (i, spot) in spots.iter().enumerate().skip(from).take(gone).rev() {
                    if i > from || lines.is_empty() {
                        gap.same.remove(*spot);
                        if *spot > 0 && matches!(gap.same[*spot - 1], Bit::Space(_)) {
                            gap.same.remove(*spot - 1);
                        }
                        continue;
                    }
                    let marked = gap.same[*spot].text().starts_with("//");
                    gap.same[*spot] = Bit::Comment(match &lines[..] {
                        [line] if marked => comments::mark(line),
                        lines => comments::block(lines, &next),
                    });
                }
            }
        }
    }
}

fn joined(parts: Vec<(Part, Vec<String>)>) -> Option<String> {
    let lines: Vec<String> = parts.into_iter().flat_map(|(_, words)| words).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The white space `text` begins with.
fn spaces(text: &str) -> &str {
    &text[..text.len() - text.trim_start().len()]
}

/// How many of the comments `raws` stay before what changes to `lines`, the
/// lines that are new, and how many comments these are for.
fn middle<'l>(raws: &[&str], lines: &'l [String]) -> (usize, &'l [String], usize) {
    let words: Vec<Vec<String>> = raws.iter().map(|raw| comments::words(raw)).collect();
    let mut rest = lines;
    let mut kept = 0;
    for words in &words {
        let Some(left) = rest.strip_prefix(&words[..]) else {
            break;
        };
        rest = left;
        kept += 1;
    }
    let mut gone = raws.len() - kept;
    for words in words[kept..].iter().rev() {
        let Some(left) = rest.strip_suffix(&words[..]) else {
            break;
        };
        rest = left;
        gone -= 1;
    }
    (kept, rest, gone)
}

/// [`middle`], with at least one comment for new lines to be written in.
fn replaced(raws: &[&str], lines: &[String]) -> (usize, Vec<String>, usize) {
    let (kept, new, gone) = middle(raws, lines);
    if gone > 0 || new.is_empty() {
        return (kept, new.to_vec(), gone);
    }
    let at = kept.saturating_sub(1);
    let mut all = comments::words(raws[at]);
    if kept == 0 {
        all.splice(..0, new.iter().cloned());
    } else {
        all.extend_from_slice(new);
    }
    (at, all, 1)
}

/// The comments within `rule`, those together that follow each other
/// without a blank line, but for what is commented out.
fn within(rule: &str) -> Vec<Vec<Range<usize>>> {
    let mut groups: Vec<Vec<Range<usize>>> = Vec::new();
    let mut at = 0;
    // Where the last comment ended, while nothing but space follows it.
    let mut last: Option<usize> = None;
    while let Some(c) = rule[at..].chars().next() {
        let rest = &rule[at..];
        let Some(len) = comment_end(rest) else {
            if c == '"' {
                last = None;
                let mut escaped = false;
                at += 1;
                for c in rule[at..].chars() {
                    at += c.len_utf8();
                    if c == '"' && !escaped {
                        break;
                    }
                    escaped = c == '\\' && !escaped;
                }
                continue;
            }
            if !c.is_whitespace() {
                last = None;
            }
            at += c.len_utf8();
            continue;
        };
        let range = at..at + len;
        at = range.end;
        let near = last.is_some_and(|end| {
            let between = rule[end..range.start].replace("\r\n", "\n");
            between.matches(['\n', '\r']).count() < 2
        });
        last = Some(range.end);
        match groups.last_mut() {
            Some(group) if near => group.push(range),
            _ => groups.push(vec![range]),
        }
    }
    for group in &mut groups {
        let words: Vec<String> = group
            .iter()
            .map(|r| comments::words(&rule[r.clone()]).join("\n"))
            .collect();
        let mut out = comments::commented_out(&words, true).into_iter();
        group.retain(|_| !out.next().unwrap_or(false));
    }
    groups.retain(|group| !group.is_empty());
    groups
}

/// The elements of the array at `base` of the well-formed `text`, and where
/// it ends.
fn elements(text: &str, base: usize) -> Option<(Vec<Range<usize>>, usize)> {
    let mut scanner = Scanner::new(
        &text[base..],
        &ScannerOptions {
            allow_single_quoted_strings: false,
            allow_hexadecimal_numbers: false,
            allow_unary_plus_numbers: false,
            allow_bare_decimal_point_numbers: false,
            allow_non_finite_numbers: false,
            allow_extended_string_escapes: false,
        },
    );
    let mut found: Vec<Range<usize>> = Vec::new();
    let mut depth = 0usize;
    while let Ok(Some(token)) = scanner.scan() {
        let range = base + scanner.token_start()..base + scanner.token_end();
        match token {
            Token::CommentLine(_) | Token::CommentBlock(_) | Token::Comma => {}
            Token::CloseBrace | Token::CloseBracket => {
                depth -= 1;
                if depth == 0 {
                    return Some((found, range.start));
                }
                if depth == 1 {
                    found.last_mut()?.end = range.end;
                }
            }
            token => {
                if depth == 1 {
                    found.push(range);
                }
                if matches!(token, Token::OpenBrace | Token::OpenBracket) {
                    depth += 1;
                }
            }
        }
    }
    None
}
