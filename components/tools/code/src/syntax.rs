//! Private syntax adapter. No tree or parser is retained between requests.
use protocol::interfaces::tool_code::{Declaration, Kind, Range, Selector};
use std::{
    ops::ControlFlow,
    time::{Duration, Instant},
};
use tree_sitter::{Node, ParseOptions, Parser};

pub struct Parsed {
    pub items: Vec<Declaration>,
    pub parents: Vec<Option<usize>>,
    pub has_error: bool,
    pub complete: bool,
}
fn kind(n: Node<'_>) -> Option<Kind> {
    Some(match n.kind() {
        "function_item" | "function_signature_item" => Kind::Function,
        "struct_item" => Kind::Struct,
        "enum_item" => Kind::Enum,
        "trait_item" => Kind::Trait,
        "impl_item" => Kind::Impl,
        "mod_item" => Kind::Module,
        "type_item" | "associated_type" => Kind::Type,
        "const_item" => Kind::Const,
        "static_item" => Kind::Static,
        "macro_definition" => Kind::Macro,
        "field_declaration" => Kind::Field,
        "enum_variant" => Kind::Variant,
        _ => return None,
    })
}
pub fn range(n: Node<'_>) -> Range {
    Range {
        start_byte: n.start_byte(),
        end_byte: n.end_byte(),
        start_line: n.start_position().row + 1,
        end_line: n.end_position().row + 1,
    }
}
fn text<'a>(n: Node<'_>, s: &'a str) -> &'a str {
    &s[n.byte_range()]
}
fn prefix(s: &str, max: usize) -> (&str, bool) {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], end < s.len())
}
fn attached(n: Node<'_>, source: &str) -> usize {
    let mut start = n.start_byte();
    let mut previous = n.prev_named_sibling();
    while let Some(p) = previous {
        let t = text(p, source);
        let outer_doc = (t.starts_with("///") && !t.starts_with("////"))
            || (t.starts_with("/**") && !t.starts_with("/***"));
        if p.kind() != "attribute_item" && !outer_doc {
            break;
        }
        if !source[p.end_byte()..start].chars().all(char::is_whitespace) {
            break;
        }
        start = p.start_byte();
        previous = p.prev_named_sibling();
    }
    start
}
pub fn parse(source: &str, stop: &dyn Fn() -> bool) -> Result<Parsed, &'static str> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .expect("bundled grammar ABI");
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut progress = |_: &tree_sitter::ParseState| {
        if stop() || Instant::now() >= deadline {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let tree = parser
        .parse_with_options(
            &mut |offset, _| &source.as_bytes()[offset..],
            None,
            Some(ParseOptions::new().progress_callback(&mut progress)),
        )
        .ok_or("parse_interrupted")?;
    let mut result = Parsed {
        items: Vec::new(),
        parents: Vec::new(),
        has_error: tree.root_node().has_error(),
        complete: true,
    };
    let mut cursor = tree.walk();
    let mut parent = None;
    let mut ancestors = Vec::new();
    let mut visited = 0;
    let mut metadata_bytes = 0;
    loop {
        visited += 1;
        if stop() {
            return Err("cancelled");
        }
        if visited > 200_000
            || result.items.len() >= 4096
            || ancestors.len() > 256
            || Instant::now() >= deadline
        {
            result.complete = false;
            break;
        }
        let n = cursor.node();
        let previous_parent = parent;
        if let Some(k) = kind(n) {
            let body = n.child_by_field_name("body");
            let header_end = if let Some(b) = body {
                b.start_byte()
            } else if k == Kind::Macro {
                n.child_by_field_name("name")
                    .map_or(n.end_byte(), |v| v.end_byte())
            } else if matches!(k, Kind::Const | Kind::Static) {
                n.child_by_field_name("value")
                    .map_or(n.end_byte(), |v| v.start_byte())
            } else {
                n.end_byte()
            };
            let header = source[n.start_byte()..header_end].trim_end();
            let (signature, signature_truncated) = prefix(header, 1024);
            let name = n
                .child_by_field_name("name")
                .map(|v| text(v, source))
                .unwrap_or(header);
            if name.len() > 1024 {
                result.complete = false;
            } else {
                let mut scope =
                    parent.map_or_else(Vec::new, |i: usize| result.items[i].scope.clone());
                if scope.len() >= 64 {
                    result.complete = false;
                    break;
                }
                if let Some(i) = parent {
                    scope.push(result.items[i].name.clone());
                    result.items[i].children += 1;
                }
                metadata_bytes +=
                    name.len() + signature.len() + scope.iter().map(String::len).sum::<usize>();
                if metadata_bytes > 4 * 1024 * 1024 {
                    result.complete = false;
                    break;
                }
                result.items.push(Declaration {
                    kind: k,
                    name: name.into(),
                    scope,
                    range: range(n),
                    attached_start_byte: attached(n, source),
                    signature: signature.into(),
                    signature_truncated,
                    children: 0,
                    has_error: n.has_error(),
                });
                result.parents.push(parent);
                parent = Some(result.items.len() - 1);
            }
        }
        // Macro token trees are opaque: declarations inside them are not expanded source.
        if !matches!(
            n.kind(),
            "macro_definition" | "macro_invocation" | "token_tree"
        ) && cursor.goto_first_child()
        {
            ancestors.push(previous_parent);
            continue;
        }
        parent = previous_parent;
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok(result);
            }
            parent = ancestors.pop().expect("cursor ancestor");
        }
    }
    Ok(result)
}
impl Parsed {
    pub fn select(&self, s: &Selector) -> Vec<usize> {
        match s {
            Selector::Name { name, scope, kind } => self
                .items
                .iter()
                .enumerate()
                .filter(|(_, d)| {
                    d.name == *name
                        && scope.as_ref().is_none_or(|s| s == &d.scope)
                        && kind.as_ref().is_none_or(|k| k == &d.kind)
                })
                .map(|(i, _)| i)
                .collect(),
            Selector::Byte { offset } => self
                .items
                .iter()
                .enumerate()
                .filter(|(_, d)| d.attached_start_byte <= *offset && *offset < d.range.end_byte)
                .min_by_key(|(_, d)| d.range.end_byte - d.range.start_byte)
                .map(|(i, _)| vec![i])
                .unwrap_or_default(),
        }
    }
    pub fn outline(&self, container: Option<usize>, depth: usize) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| {
                let mut p = self.parents[i];
                let mut levels = 1;
                loop {
                    if p == container {
                        return levels <= depth;
                    }
                    match p {
                        Some(n) => {
                            levels += 1;
                            p = self.parents[n];
                        }
                        None => return false,
                    }
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_discards_the_parse() {
        assert!(parse("fn f() {}", &|| true).is_err());
    }
    #[test]
    fn extraction_limit_is_explicit() {
        let p = parse(&"fn f() {}\n".repeat(4200), &|| false).unwrap();
        assert!(!p.complete);
        assert!(p.items.len() <= 4096);
    }
}
