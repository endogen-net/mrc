//! Syntax profiling only. Never execute scripts or parse argument/file content as shell.
use std::collections::BTreeMap;
use tree_sitter::{Node, Parser};

#[derive(Default, Debug)]
pub(super) struct Profile {
    pub commands: BTreeMap<String, u64>,
    pub unresolved: u64,
    pub functions: u64,
    pub heredocs: u64,
}

pub(super) fn profile(source: &str) -> Option<Profile> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_bash::LANGUAGE.into()).expect("embedded Bash grammar");
    let tree = parser.parse(source, None)?;
    // Error recovery can turn heredoc data into apparent commands. Do not use it.
    if tree.root_node().has_error() { return None; }
    let mut result = Profile::default();
    let mut pending = vec![tree.root_node()];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "function_definition" => {
                result.functions += 1;
                continue; // A definition is not an invocation of its body.
            },
            "heredoc_body" => continue, // Deliberately opaque, including substitutions.
            "heredoc_start" => {
                if !text(node, source).contains(['\'', '"', '\\']) {
                    result.heredocs += 1;
                }
            },
            "command" => {
                match node.child_by_field_name("name").and_then(|n| literal(n, source)).filter(|n| !n.is_empty()) {
                    Some(name) => *result.commands.entry(name).or_default() += 1,
                    None => result.unresolved += 1,
                }
            },
            "declaration_command" | "unset_command" | "test_command" => {
                // These builtins have their own grammar nodes; the first token is the keyword.
                let keyword = node.child(0).expect("builtin keyword");
                *result.commands.entry(text(keyword, source).into()).or_default() += 1;
            },
            _ => {},
        }
        let mut cursor = node.walk();
        pending.extend(node.named_children(&mut cursor));
    }
    Some(result)
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    &source[node.byte_range()]
}

// Normalize only statically literal names. Expansions, globbing, and escape decoding
// are not guesses about the program ultimately selected by the shell.
fn literal(node: Node<'_>, source: &str) -> Option<String> {
    let mut result = String::new();
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        match node.kind() {
            "word" => {
                let value = text(node, source);
                if value.contains(['\\', '*', '?', '[', '{', '~', '$', '`']) { return None; }
                result.push_str(value);
            },
            "raw_string" => {
                let value = text(node, source);
                result.push_str(value.strip_prefix('\'')?.strip_suffix('\'')?);
            },
            "string_content" => {
                let value = text(node, source);
                if value.contains('\\') { return None; }
                result.push_str(value);
            },
            "command_name" | "concatenation" | "string" => {
                let mut cursor = node.walk();
                let children: Vec<_> = node.named_children(&mut cursor).collect();
                pending.extend(children.into_iter().rev());
            },
            _ => return None,
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn names(source: &str) -> BTreeMap<String, u64> { profile(source).unwrap().commands }
    fn expected(names: &[&str]) -> BTreeMap<String, u64> {
        let mut counts = BTreeMap::new();
        for name in names { *counts.entry((*name).into()).or_default() += 1; }
        counts
    }
    #[test]
    fn separators_quotes_and_assignments() {
        assert_eq!(names("A=1 git status; git diff | head -80 && echo 'git; sed|cat'\n# cargo test\nX=2"),
            expected(&["git", "git", "head", "echo"]));
    }
    #[test]
    fn file_content_and_interpreter_arguments_are_not_commands() {
        assert_eq!(names("cat > helper.sh <<'EOF'\ngit status\ngit diff\nEOF\nchmod +x helper.sh; sh -c 'git status'; python3 -c 'print(1)'"),
            expected(&["cat", "chmod", "sh", "python3"]));
    }
    #[test]
    fn substitutions_are_executable_syntax_but_heredoc_bodies_are_opaque() {
        assert_eq!(names("echo \"$(git status)\" `pwd`; diff <(git show HEAD) <(cat file)"),
            expected(&["echo", "git", "pwd", "diff", "git", "cat"]));
        let p = profile("cat <<EOF\n$(git status)\n`pwd`\nEOF\ngit diff").unwrap();
        assert_eq!(p.commands, expected(&["cat", "git"]));
        assert_eq!(p.heredocs, 1);
    }
    #[test]
    fn functions_skipped_and_loops_count_syntax_once() {
        let p = profile("f() { git status; }; for i in 1 2; do echo hi; done; f").unwrap();
        assert_eq!(p.commands, expected(&["echo", "f"]));
        assert_eq!(p.functions, 1);
    }
    #[test]
    fn literal_names_builtins_and_dynamic_names() {
        let p = profile("'git' status; \"git\" diff; g'it' show; \"$tool\" arg; export X=$(pwd); unset X; local Y=1").unwrap();
        assert_eq!(p.commands, expected(&["git", "git", "git", "export", "pwd", "unset", "local"]));
        assert_eq!(p.unresolved, 1);
    }
    #[test]
    fn shell_tests_count_as_commands() {
        assert_eq!(names("if [ -f x ]; then git status; fi; [[ -d y ]]"), expected(&["[", "git", "[["]));
    }
    #[test]
    fn parse_errors_discard_whole_submission() {
        assert!(profile("git status; echo 'unterminated").is_none());
        assert!(profile("cat <<A <<B\nfirst\nA\nsecond\nB\n").is_none());
    }
}
