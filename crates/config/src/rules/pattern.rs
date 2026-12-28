use regex_syntax::ast::{
    self, Ast, ClassSet, ClassSetItem, LiteralKind, RepetitionKind, RepetitionRange,
};

/// Validates the shared ASCII Go/Rust regular expression dialect.
pub fn validate_domain_regex(patterns: &[String]) -> Result<(), String> {
    for p in patterns {
        let ast = ast::parse::Parser::new()
            .parse(p)
            .map_err(|e| e.to_string())?;
        if !p.is_ascii() || !compatible(&ast, p, 1) {
            return Err(format!("domain_regex outside shared Go/Rust subset: {p}"));
        }
    }
    Ok(())
}

fn literal(lit: &ast::Literal) -> bool {
    match lit.kind {
        LiteralKind::Verbatim => lit.c.is_ascii_alphanumeric() || matches!(lit.c, '-' | '_' | '.'),
        LiteralKind::Meta | LiteralKind::Superfluous => lit.c.is_ascii_punctuation(),
        _ => false,
    }
}

fn class_item(item: &ClassSetItem) -> bool {
    match item {
        ClassSetItem::Literal(x) => literal(x),
        ClassSetItem::Perl(_) | ClassSetItem::Ascii(_) => true,
        ClassSetItem::Range(r) => literal(&r.start) && literal(&r.end),
        ClassSetItem::Union(u) => u.items.iter().all(class_item),
        _ => false,
    }
}

fn flags(f: &ast::Flags) -> bool {
    use ast::{Flag, FlagsItemKind};
    !f.items.last().is_some_and(|i| i.kind.is_negation())
        && f.items.iter().all(|item| {
            matches!(
                item.kind,
                FlagsItemKind::Negation
                    | FlagsItemKind::Flag(
                        Flag::CaseInsensitive
                            | Flag::MultiLine
                            | Flag::DotMatchesNewLine
                            | Flag::SwapGreed
                    )
            )
        })
}

fn compatible(ast: &Ast, pattern: &str, multiplier: u32) -> bool {
    match ast {
        Ast::Empty(_) | Ast::Dot(_) | Ast::ClassPerl(_) => true,
        Ast::Flags(f) => flags(&f.flags),
        Ast::Literal(lit) => literal(lit),
        Ast::Assertion(a) => matches!(
            a.kind,
            ast::AssertionKind::StartLine
                | ast::AssertionKind::EndLine
                | ast::AssertionKind::StartText
                | ast::AssertionKind::EndText
                | ast::AssertionKind::WordBoundary
                | ast::AssertionKind::NotWordBoundary
        ),
        Ast::ClassBracketed(c) => matches!(&c.kind, ClassSet::Item(i) if class_item(i)),
        Ast::Group(g) => {
            let valid = match &g.kind {
                ast::GroupKind::CaptureIndex(_) => true,
                ast::GroupKind::NonCapturing(f) => flags(f),
                ast::GroupKind::CaptureName { .. } => false,
            };
            valid && compatible(&g.ast, pattern, multiplier)
        }
        Ast::Alternation(a) => a
            .asts
            .iter()
            .all(|part| compatible(part, pattern, multiplier)),
        Ast::Concat(c) => c
            .asts
            .iter()
            .all(|part| compatible(part, pattern, multiplier)),
        Ast::Repetition(r) => {
            // Go rejects adjacent repetitions, oversized counted repetitions and
            // noncanonical count spellings Rust's parser may otherwise accept.
            if matches!(*r.ast, Ast::Repetition(_)) {
                return false;
            }
            let factor = if let RepetitionKind::Range(range) = &r.op.kind {
                let (text, n) = match range {
                    RepetitionRange::Exactly(n) => (format!("{{{n}}}"), *n),
                    RepetitionRange::AtLeast(n) => (format!("{{{n},}}"), *n),
                    RepetitionRange::Bounded(a, b) => (format!("{{{a},{b}}}"), *b),
                };
                if !pattern[r.op.span.start.offset..r.op.span.end.offset].starts_with(&text) {
                    return false;
                }
                n.max(1)
            } else {
                1
            };
            let weight = multiplier.saturating_mul(factor);
            weight <= 1000 && compatible(&r.ast, pattern, weight)
        }
        _ => false,
    }
}
