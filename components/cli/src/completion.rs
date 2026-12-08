//! Local completion, ported from the TUI. No provider calls, typing-time I/O,
//! or cycling. Preview and Tab share one ranked word matcher; commands retain
//! common-prefix completion. Ranking uses accepted prompt word frequencies.
use std::{collections::HashMap, sync::{LazyLock}};
use terminal_ui::editor::Editor;

const STARTER: &[u8] = include_bytes!("../data/vocabulary.json");
static VOCABULARY: LazyLock<Vocabulary> = LazyLock::new(|| {
    let words = serde_json::from_slice(STARTER).expect("bundled vocabulary JSON");
    Vocabulary::new(words)
});

#[derive(Clone)]
pub(crate) struct Vocabulary {
    pub(crate) aliases: Vec<String>,
    words: Vec<String>,
    usage: HashMap<String, usize>,
    commands: std::collections::BTreeMap<String, Vec<String>>,
}
impl Default for Vocabulary {
    fn default() -> Self {
        VOCABULARY.clone()
    }
}
impl Vocabulary {
    pub(crate) fn clear_usage(&mut self) { self.usage.clear(); }
    pub(crate) fn set_commands(&mut self, commands: std::collections::BTreeMap<String, Vec<String>>) {
        self.commands = commands;
    }
    pub(crate) fn with_personal(words: Vec<String>) -> Self {
        let mut merged = VOCABULARY.words.clone();
        merged.extend(words);
        Self::new(merged)
    }
    /// Display-only suffix. The editor remains the sole owner of actual input.
    pub(crate) fn preview<'a>(&'a self, editor: &Editor) -> &'a str {
        suffix(editor, self)
    }
    pub(crate) fn complete(&self, editor: &mut Editor, max_bytes: usize) -> bool {
        editor.insert(self.preview(editor), max_bytes)
    }
    fn new(mut words: Vec<String>) -> Self {
        for word in &mut words {
            assert!(word.len() >= 2 && word.bytes().all(|b| b.is_ascii_alphabetic()));
            word.make_ascii_lowercase();
        }
        words.sort_unstable();
        words.dedup();
        Self {
            aliases:crate::ui_commands::DEFINITIONS.iter().map(|d|d.name.to_owned()).collect(),
            words,
            usage: HashMap::new(),
            commands: Default::default(),
        }
    }
    fn suffix(&self, prefix: &str) -> &str {
        if prefix.len() < 2 || !prefix.bytes().all(|b| b.is_ascii_alphabetic()) {
            return "";
        }
        let prefix = prefix.to_ascii_lowercase();
        let start = self
            .words
            .partition_point(|word| word.as_str() < prefix.as_str());
        let matches = &self.words[start..];
        let end = matches.partition_point(|word| word.starts_with(&prefix));
        if end == 0 {
            return "";
        }
        // Exact matches have no suffix; rank only longer continuations.
        let best = matches[..end]
            .iter()
            .filter(|word| word.len() > prefix.len())
            .min_by_key(|word| {
                (
                    std::cmp::Reverse(self.usage.get(word.as_str()).copied().unwrap_or(0)),
                    word.len(),
                    word.as_str(),
                )
            });
        best.map_or("", |word| &word[prefix.len()..])
    }
    /// Observe only accepted prompts, never keystrokes or displayed suggestions.
    pub(crate) fn observe_prompt(&mut self, prompt: &str) {
        if prompt.trim_start().starts_with('/') {
            return;
        }
        for token in prompt.split(|c: char| !c.is_alphabetic()) {
            if token.len() < 2 || !token.is_ascii() {
                continue;
            }
            let word = token.to_ascii_lowercase();
            if self.words.binary_search(&word).is_ok() {
                *self.usage.entry(word).or_default() += 1;
            }
        }
    }
}

/// All candidates are ASCII. Preserve the user's prefix (including its case).
fn common_suffix<'a>(prefix: &str, candidates: &[&'a str], ignore_case: bool) -> &'a str {
    let folded;
    let prefix = if ignore_case {
        folded = prefix.to_ascii_lowercase();
        &folded
    } else {
        prefix
    };
    let mut matches = candidates
        .iter()
        .copied()
        .filter(|word| word.starts_with(prefix));
    let Some(first) = matches.next() else {
        return "";
    };
    let mut common = first.len();
    for word in matches {
        common = first[..common]
            .bytes()
            .zip(word.bytes())
            .take_while(|(a, b)| a == b)
            .count();
    }
    &first[prefix.len()..common]
}

fn word_suffix<'a>(editor: &Editor, vocabulary: &'a Vocabulary) -> &'a str {
    editor
        .word_before_cursor()
        .map_or("", |word| vocabulary.suffix(&word))
}

fn suffix<'a>(editor: &Editor, vocabulary: &'a Vocabulary) -> &'a str {
    let projection = editor.projection();
    if !projection.text.trim_start().starts_with('/') {
        return word_suffix(editor, vocabulary);
    }
    // Pasted command tokens/arguments are atomic and must not be inspected.
    let Some(typed) = editor.typed_before_cursor() else {
        return "";
    };
    // Only complete at the end of a token, preserving any following arguments.
    if projection.text[projection.cursor..]
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace())
    {
        return "";
    }
    let typed=typed.trim_start();
    let (prefix,help)=match typed.strip_prefix("/help "){Some(prefix)=>(prefix.trim_start().trim_start_matches('/'),true),None=>(typed,false)};
    for (surface,operations) in &vocabulary.commands {
        let surface=if help{surface.trim_start_matches('/')}else{surface.as_str()};
        if let Some(arguments)=prefix.strip_prefix(surface).and_then(|rest|rest.strip_prefix(char::is_whitespace)) {
            let arguments=arguments.trim_start();
            if arguments.contains(char::is_whitespace){return "";}
            return common_suffix(arguments,&operations.iter().map(String::as_str).chain(["--help"]).collect::<Vec<_>>(),false);
        }
    }
    let names:Vec<&str>=["/cli","/bin","/live","/help"].into_iter().chain(vocabulary.aliases.iter().map(String::as_str)).collect();
    let candidates:Vec<_>=names.into_iter().chain(vocabulary.commands.keys().map(String::as_str))
        .map(|s|if help{s.trim_start_matches('/')}else{s}).collect();
    common_suffix(prefix,&candidates,false)

}

/// Uses the editor's atomic, size-limited insertion; rejection leaves the draft
/// and cursor unchanged. The console owns the subsequent coordinated redraw.
#[cfg(test)]
fn complete(editor: &mut Editor, max_bytes: usize) -> bool {
    VOCABULARY.complete(editor, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_completion_uses_only_cached_owner_descriptions(){
        let mut v=Vocabulary::default();v.set_commands(std::collections::BTreeMap::from([
            ("/bin goal".into(),vec!["goal_get".into(),"goal_list".into()]),
            ("/live run".into(),vec!["steering".into()])
        ]));
        for (input,want) in [("/bi","/bin"),("/bin go","/bin goal"),("/bin goal goal_g","/bin goal goal_get"),
            ("/help bin go","/help bin goal"),("/help live run ste","/help live run steering"),
            ("/stats","/stats"),("/run ste","/run ste"),("/live run steering args","/live run steering args")] {
            let mut draft=editor(input);v.complete(&mut draft,LIMIT);assert_eq!(draft.expanded(),want);
        }
        v.set_commands(Default::default());assert_eq!(v.preview(&editor("/live run ste")),"");
    }
    const LIMIT: usize = 4096;
    fn editor(text: &str) -> Editor {
        let mut e = Editor::default();
        assert!(e.insert(text, LIMIT));
        e
    }
    fn completed(text: &str) -> String {
        let mut e = editor(text);
        assert!(complete(&mut e, LIMIT));
        e.expanded()
    }
    #[test]
    fn preview_selects_a_branch_and_tab_accepts_exactly_that_suffix() {
        let v = Vocabulary::new(vec!["abcXa".into(), "abcYb".into()]);
        let mut e = editor("ab");
        assert_eq!(v.preview(&e), "cxa");
        assert_eq!(e.expanded(), "ab");
        assert_eq!(e.projection().cursor, 2);
        e.insert("c", LIMIT);
        assert_eq!(v.preview(&e), "xa");
        e.insert("X", LIMIT);
        assert_eq!(v.preview(&e), "a");
        assert!(v.complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "abcXa");
        assert_eq!(e.projection().cursor, 5);
        assert_eq!(v.preview(&e), "");
    }
    #[test]
    fn preview_starts_at_two_letters_not_five() {
        let v = Vocabulary::new(vec!["background".into()]);
        assert_eq!(v.preview(&editor("b")), "");
        assert_eq!(v.preview(&editor("ba")), "ckground");
        let mut e = editor("ba");
        assert!(v.complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "background");
        // A fork now selects a whole word (shorter first without usage).
        let v = Vocabulary::new(vec!["background".into(), "balance".into()]);
        assert_eq!(v.preview(&editor("ba")), "lance");
        assert_eq!(v.preview(&editor("bac")), "kground");
    }
    #[test]
    fn usage_ranks_forks_case_insensitively_without_mutating_the_draft() {
        let mut v = Vocabulary::new(vec!["background".into(), "balance".into(), "backup".into()]);
        assert_eq!(v.preview(&editor("ba")), "ckup");
        v.observe_prompt("Background, BACKGROUND! balance");
        let mut e = editor("Ba");
        assert_eq!(v.preview(&e), "ckground");
        assert_eq!(e.expanded(), "Ba");
        assert_eq!(e.projection().cursor, 2);
        assert!(v.complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "Background");
        assert_eq!(v.preview(&e), "");
        // Continued typing can select another branch regardless of its rank.
        assert_eq!(v.preview(&editor("bal")), "ance");
        v.observe_prompt("balance balance");
        assert_eq!(v.preview(&editor("ba")), "lance");
        v.observe_prompt("/steer backup backup backup backup");
        assert_eq!(v.preview(&editor("ba")), "lance");
    }
    #[test]
    fn canonical_completion_uses_descriptions_and_ui_commands_need_no_discovery() {
        let mut vocabulary = Vocabulary::default();
        vocabulary.set_commands(std::collections::BTreeMap::from([
            ("/bin fixture".into(), vec!["future_read".into(), "future_write".into()]),
        ]));
        assert_eq!(vocabulary.preview(&editor("/bin fi")), "xture");
        assert_eq!(vocabulary.preview(&editor("/bin fixture fut")), "ure_");
        assert_eq!(vocabulary.preview(&editor("/bin fixture future_r")), "ead");
        assert_eq!(vocabulary.preview(&editor("/bin fixture --h")), "elp");
        assert_eq!(vocabulary.preview(&editor("/bin fixture future_read {\"text\":\"im")), "");
        assert_eq!(vocabulary.preview(&editor("/absent fut")), "");
        assert_eq!(vocabulary.preview(&editor("/go")), "al");
        assert_eq!(vocabulary.preview(&editor("/reas")), "oning");
        vocabulary.set_commands(Default::default());
        assert_eq!(vocabulary.preview(&editor("/bin fi")), "");
    }
    #[test]
    fn exact_word_does_not_block_ranked_longer_suggestions() {
        let mut v = Vocabulary::new(vec!["ba".into(), "background".into(), "backup".into()]);
        v.observe_prompt("ba ba ba background background");
        let mut e = editor("Ba");
        assert_eq!(v.preview(&e), "ckground");
        assert_eq!(e.expanded(), "Ba");
        assert_eq!(e.projection().cursor, 2);
        assert!(v.complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "Background");
        assert_eq!(v.preview(&e), "");
        v.observe_prompt("backup backup backup");
        assert_eq!(v.preview(&editor("ba")), "ckup");
        let exact_only = Vocabulary::new(vec!["ba".into()]);
        let mut e = editor("ba");
        assert_eq!(exact_only.preview(&e), "");
        exact_only.complete(&mut e, LIMIT);
        assert_eq!(e.expanded(), "ba");
    }
    #[test]
    fn personal_words_merge_case_insensitively_and_use_the_same_matcher() {
        let v = Vocabulary::with_personal(vec!["Zzpersonal".into(), "zzpersonal".into()]);
        let mut e = editor("zzper");
        assert_eq!(v.preview(&e), "sonal");
        assert!(v.complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "zzpersonal");
        assert_eq!(v.words.iter().filter(|w| *w == "zzpersonal").count(), 1);
        assert!(v.words.iter().any(|w| w == "implement"));
        assert_eq!(v.preview(&editor("/zzper")), "");
        let mut pasted = Editor::default();
        pasted.paste("zzper", LIMIT);
        assert_eq!(v.preview(&pasted), "");
        let mut e = editor("zzper");
        assert!(!v.complete(&mut e, 5));
        assert_eq!(e.expanded(), "zzper");
    }
    #[test]
    fn vocabulary_matches_all_words_and_preserves_typed_case() {
        let v = Vocabulary::new(vec![
            "implement".into(),
            "implementation".into(),
            "implicit".into(),
        ]);
        assert_eq!(v.suffix("i"), "");
        assert_eq!(v.suffix("im"), "plicit");
        assert_eq!(v.suffix("imple"), "ment");
        assert_eq!(v.suffix("implement"), "ation");
        assert_eq!(v.suffix("IMPLE"), "ment");
        for prefix in ["", "é", "zz", "im1", "implementations"] {
            assert_eq!(v.suffix(prefix), "");
        }
        assert_eq!(completed("Please IMPLE"), "Please IMPLEment");
        assert_eq!(completed("Please imple"), "Please implement");
        assert_eq!(completed("Please implement"), "Please implemented");
    }
    #[test]
    fn bundled_vocabulary_matches_tui_starter_invariants() {
        let raw: Vec<String> = serde_json::from_slice(STARTER).unwrap();
        assert!(raw.len() > 1000);
        assert!(raw.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            raw.iter()
                .all(|w| w.len() > 4 && w.bytes().all(|b| b.is_ascii_lowercase()))
        );
        for word in [
            "implement",
            "develop",
            "configuration",
            "architecture",
            "please",
            "another",
            "understand",
        ] {
            assert!(raw.iter().any(|w| w == word));
        }
        assert_eq!(VOCABULARY.suffix("impl"), "icit");
        assert_eq!(VOCABULARY.suffix("devel"), "op");
    }
    #[test]
    fn cursor_in_middle_is_untouched_but_token_end_preserves_following_text() {
        for (text, cursor, expected) in [
            ("/stats", 4, "/stats"),
            ("/stats ctx", 8, "/stats ctx"),
            ("implement", 5, "implement"),
            ("/li c", 3, "/live c"),
            ("/help bi extra", 8, "/help bin extra"),
            ("é imple, please", 7, "é implement, please"),
        ] {
            let mut e = editor(text);
            e.home();
            for _ in 0..cursor {
                e.right();
            }
            let before = e.cursor();
            assert!(complete(&mut e, LIMIT));
            assert_eq!(e.expanded(), expected);
            assert_eq!(
                e.cursor(),
                before + expected.chars().count() - text.chars().count()
            );
        }
    }
    #[test]
    fn pasted_tokens_are_not_completed_or_modified() {
        for text in ["imple", "/sta", "/stats c", "/reasoning mi"] {
            let mut e = Editor::default();
            assert!(e.paste(text, LIMIT));
            let before = e.clone();
            assert!(complete(&mut e, LIMIT));
            assert_eq!(e, before);
        }
        let mut e = editor("/stats ");
        e.paste("c", LIMIT);
        assert!(complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "/stats c");
        let mut e = editor("imple");
        e.paste("payload", LIMIT);
        e.left();
        let before = e.clone();
        assert!(complete(&mut e, LIMIT));
        assert_eq!(e, before);
        e.end();
        e.insert(" devel", LIMIT);
        assert!(complete(&mut e, LIMIT));
        assert_eq!(e.expanded(), "implepayload develop");
    }
    #[test]
    fn completion_obeys_byte_limit_atomically() {
        for text in ["é imple", "/bi", "/li", "/hel"] {
            let mut e = editor(text);
            let before = e.clone();
            assert!(!complete(&mut e, text.len()));
            assert_eq!(e, before);
        }
    }
}
