//! Native command names shared by completion and keybinding validation.
pub fn names()->impl Iterator<Item=&'static str>{
    ["/help","/bin","/live","/cli"].into_iter().chain(crate::ui_commands::DEFINITIONS.iter().map(|d|d.name))
}

/// Native command error: literal input, styled like inline code without parsing
/// user-supplied Markdown or terminal escapes.
pub fn unsupported(text: &str, theme: &presentation::theme::Theme) -> presentation::content::Content {
    use presentation::{content::Content, model::{Context, Origin, Purpose, Role}};
    let context = Context { origin: Origin::Command, purpose: Purpose::Error };
    let body = theme.resolve(context, Role::Body, true);
    let mut content = Content::text("Unsupported command `", body);
    content.extend(&Content::text(&crate::input::safe(text), theme.resolve(context, Role::Code, true)));
    content.extend(&Content::text("`\n", body));
    content
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_command_is_literal_and_uses_code_theme() {
        use presentation::model::{Context, Origin, Purpose, Role};
        let theme = presentation::theme::Theme::default();
        let content = unsupported("/typo *oops* `arg`", &theme);
        assert_eq!(content.plain(), "Unsupported command `/typo *oops* `arg``\n");
        assert_eq!(content.lines[0][1].style, theme.resolve(
            Context { origin: Origin::Command, purpose: Purpose::Error }, Role::Code, true));
        assert!(!unsupported("/bad\x1b[2J", &theme).plain().contains('\x1b'));
    }
}
