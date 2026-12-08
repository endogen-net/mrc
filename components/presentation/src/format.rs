//! Logical formatting. Wrapping remains the destination's responsibility.
use crate::{
    content::Content,
    model::{Context, Element, Role},
    style::Style,
    theme::Theme,
};
#[derive(Clone, Debug)]
pub struct Format {
    pub heading_marker: String,
    pub list_marker: String,
    pub section_gap: usize,
    pub indent_width: usize,
    pub quote_marker: String,
    pub rule_marker: String,
}
impl Default for Format {
    fn default() -> Self {
        Self {
            heading_marker: "#".into(),
            list_marker: "-".into(),
            section_gap: 1,
            indent_width: 2,
            quote_marker: "│".into(),
            rule_marker: "───".into(),
        }
    }
}
#[derive(Default)]
pub struct Formatter {
    context: Context,
    format: Format,
    theme: Theme,
    written: bool,
    trailing_newlines: usize,
}
impl Formatter {
    pub fn new(context: Context, format: Format, theme: Theme) -> Self {
        Self {
            context,
            format,
            theme,
            ..Self::default()
        }
    }
    pub fn push(&mut self, output: &mut Content, element: Element<'_>) {
        match element {
            Element::Heading {
                level,
                title,
                ready,
            } => {
                self.newlines(output, self.format.section_gap.saturating_add(1));
                let style = self
                    .theme
                    .resolve(self.context, Role::heading(level), ready);
                let marker = self.format.heading_marker.repeat(level.clamp(1, 6));
                for c in marker.chars().chain(" ".chars()).chain(title.chars()) {
                    self.character(output, if c.is_control() { ' ' } else { c }, style);
                }
                self.newlines(output, 1);
            }
            Element::Text { text, role } => {
                let style = self.theme.resolve(self.context, role, true);
                for c in text.chars() {
                    self.character(output, c, style);
                }
            }
            Element::ListItem => {
                self.newlines(output, 1);
                let marker = self.format.list_marker.clone();
                let style = self.theme.resolve(self.context, Role::ListMarker, true);
                for c in marker.chars().chain(" ".chars()) {
                    self.character(output, c, style);
                }
            }
            Element::Break => self.newlines(output, 1),
        }
    }
    pub fn markdown(&mut self, output: &mut Content, updates: Vec<crate::markdown::Update>) {
        for update in updates {
            match update {
                crate::markdown::Update::Text(span) => self.inline(output, &span),
                crate::markdown::Update::Line {
                    line,
                    skip,
                    newline,
                } => self.markdown_line(output, &line, skip, newline),
            }
        }
    }
    pub fn inline(&mut self, output: &mut Content, span: &crate::model::Inline) {
        let mut style = self.theme.resolve(self.context, Role::Body, true);
        for role in &span.roles {
            style = style.overlay(self.theme.resolve(self.context, *role, true));
        }
        for c in span.text.chars() {
            self.character(output, c, style);
        }
    }
    pub fn markdown_line(
        &mut self,
        output: &mut Content,
        line: &crate::model::MarkdownLine,
        mut skip: usize,
        newline: bool,
    ) {
        if let Some(level) = line.heading {
            self.newlines(output, self.format.section_gap.saturating_add(1));
            let marker = self.format.heading_marker.repeat(level.clamp(1, 6));
            self.push(
                output,
                Element::Text {
                    text: &format!("{marker} "),
                    role: Role::heading(level),
                },
            );
        }
        if line.indent > 0 || line.code {
            let depth = line.indent + usize::from(line.code);
            self.push(
                output,
                Element::Text {
                    text: &" ".repeat(depth * self.format.indent_width),
                    role: Role::Body,
                },
            );
        }
        if line.quote_depth > 0 {
            let marker = format!("{} ", self.format.quote_marker).repeat(line.quote_depth);
            self.push(
                output,
                Element::Text {
                    text: &marker,
                    role: Role::Quote,
                },
            );
        }
        if let Some(number) = line.list {
            let marker =
                number.map_or_else(|| self.format.list_marker.clone(), |n| format!("{n}."));
            self.push(
                output,
                Element::Text {
                    text: &format!("{marker} "),
                    role: Role::ListMarker,
                },
            );
        }
        if line.rule {
            let marker = self.format.rule_marker.clone();
            self.push(
                output,
                Element::Text {
                    text: &marker,
                    role: Role::RuleMarker,
                },
            );
        }
        for span in &line.spans {
            if skip >= span.text.len() {
                skip -= span.text.len();
                continue;
            }
            self.inline(
                output,
                &crate::model::Inline {
                    text: span.text[skip..].to_string(),
                    roles: span.roles.clone(),
                },
            );
            skip = 0;
        }
        if newline {
            self.character(output, '\n', Style::default());
        }
    }
    fn newlines(&mut self, output: &mut Content, count: usize) {
        while self.written && self.trailing_newlines < count {
            self.character(output, '\n', Style::default());
        }
    }
    fn character(&mut self, output: &mut Content, c: char, style: Style) {
        match c {
            '\n' => {
                output.newline();
                self.trailing_newlines += 1;
            }
            '\t' => {
                for _ in 0..4 {
                    output.push(' ', style);
                }
                self.trailing_newlines = 0;
            }
            c if c.is_control() => return,
            c => {
                output.push(c, style);
                self.trailing_newlines = 0;
            }
        }
        self.written = true;
    }
}
