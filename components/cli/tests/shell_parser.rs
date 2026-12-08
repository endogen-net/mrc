//! Build/grammar compatibility checks for exec shell-use profiling.
//! These inspect syntax only; none of the sample shell commands are executed.
use tree_sitter::{Node, Parser};

fn command_names(node: Node<'_>, source: &str, names: &mut Vec<String>) {
    if node.kind() == "command" {
        if let Some(name) = node.child_by_field_name("name") {
            names.push(name.utf8_text(source.as_bytes()).unwrap().to_owned());
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        command_names(child, source, names);
    }
}

#[test]
fn embedded_bash_grammar_separates_commands_from_literal_file_content() {
    let source = "cat > helper.sh <<'EOF'\ngit status\ngit diff\nEOF\nchmod +x helper.sh; git diff | head -80\n";
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_bash::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).expect("parser returns a syntax tree");
    assert!(!tree.root_node().has_error(), "{}", tree.root_node().to_sexp());

    let mut names = Vec::new();
    command_names(tree.root_node(), source, &mut names);
    assert_eq!(names, ["cat", "chmod", "git", "head"]);
}

#[test]
fn embedded_bash_grammar_exposes_incomplete_syntax() {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_bash::LANGUAGE.into()).unwrap();
    let tree = parser.parse("echo 'unterminated", None).expect("parser returns a syntax tree");
    assert!(tree.root_node().has_error());
}
