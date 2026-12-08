//! Literal semantic fields built from runtime facts, never parsed from display text.
use presentation::model::Role;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fields(pub(super) Vec<(Role, String)>);
impl From<String> for Fields {
    fn from(text: String) -> Self {
        Self(vec![(Role::Description, text)])
    }
}
impl From<&str> for Fields {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}
impl Fields {
    pub(super) fn append(mut self, other: Self) -> Self {
        self.0.extend(other.0);
        self
    }

    pub(super) fn joined(lines: &[Self]) -> Self {
        let mut joined = Self::default();
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                joined.0.push((Role::Description, "\n".into()));
            }
            joined.0.extend(line.0.iter().cloned());
        }
        joined
    }

    #[cfg(test)]
    pub fn render(
        &self,
        label: &str,
        options: &presentation::Options,
        label_columns: usize,
        columns: usize,
    ) -> presentation::content::Content {
        self.render_for(
            label,
            presentation::model::Purpose::Status,
            options,
            label_columns,
            columns,
        )
    }
    pub fn render_for(
        &self,
        label: &str,
        purpose: presentation::model::Purpose,
        options: &presentation::Options,
        label_columns: usize,
        columns: usize,
    ) -> presentation::content::Content {
        use presentation::{
            model::{Context, Origin},
        };
        let content = self.content_for(purpose, options);
        let context = Context {
            origin: Origin::System,
            purpose,
        };
        let label = presentation::content::Content::text(
            label,
            options.theme.resolve(context, Role::Label, true),
        );
        presentation::labelled::entry(
            &label,
            &content,
            label_columns,
            columns,
            options.theme.resolve(context, Role::Separator, true),
        )
    }
    pub(crate) fn content_for(&self, purpose: presentation::model::Purpose,
        options: &presentation::Options) -> presentation::content::Content {
        use presentation::{format::Formatter, model::{Context,Element,Origin}};
        let mut formatter = Formatter::new(
            Context {
                origin: Origin::System,
                purpose,
            },
            options.format.clone(),
            options.theme.clone(),
        );
        let mut content = presentation::content::Content::default();
        for (role, text) in &self.0 {
            formatter.push(&mut content, Element::Text { text, role: *role });
        }
        content
    }
    pub fn plain(&self) -> String {
        self.0.iter().map(|(_, text)| text.as_str()).collect()
    }
    pub(super) fn push(mut self, role: Role, text: impl ToString) -> Self {
        self.0.push((role, text.to_string()));
        self
    }
    pub(super) fn description(self, text: &str) -> Self {
        self.push(Role::Description, text)
    }
    pub(super) fn value(self, value: impl ToString) -> Self {
        self.push(Role::Value, value)
    }
    pub(super) fn path(self, path: &str) -> Self {
        self.push(Role::Path, path)
    }
    pub(super) fn unit(self, text: &str) -> Self {
        self.push(Role::Unit, text)
    }
    pub(super) fn separator(self, text: &str) -> Self {
        self.push(Role::Separator, text)
    }
    pub(super) fn metadata(self, text: &str) -> Self {
        self.push(Role::Metadata, text)
    }
    /// Decimal scaling for quantities, never for identifiers or invocation indices.
    pub(super) fn quantity(self, count: u64) -> Self {
        let (value, prefix) = quantity_parts(count);
        self.value(value).unit(prefix)
    }
    pub(super) fn bytes(self, bytes: u64) -> Self {
        let (value, unit) = super::sizes::byte_parts(bytes);
        self.value(value).separator(" ").unit(unit)
    }
}

fn quantity_parts(count: u64) -> (String, &'static str) {
    for (scale, prefix) in [
        (1_000_000_000_000_000_000u64, "E"),
        (1_000_000_000_000_000, "P"),
        (1_000_000_000_000, "T"),
        (1_000_000_000, "G"),
        (1_000_000, "M"),
        (1_000, "k"),
    ] {
        if count >= scale {
            // Promote a rounded boundary (999.95k) rather than displaying 1000.0k.
            let tenths = (u128::from(count) * 10 + u128::from(scale) / 2) / u128::from(scale);
            if tenths >= 10_000 && prefix != "E" {
                continue;
            }
            return (format!("{}.{:01}", tenths / 10, tenths % 10), prefix);
        }
        // A value just below the next scale may round up to it.
        if count >= scale.saturating_sub(scale / 20_000) && scale > 1_000 {
            return ("1.0".into(), prefix);
        }
    }
    (count.to_string(), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quantities_are_decimal_and_keep_prefix_separate_from_value() {
        for (count, expected) in [
            (0, "0"),
            (749, "749"),
            (1000, "1.0k"),
            (144716, "144.7k"),
            (999950, "1.0M"),
            (1000000, "1.0M"),
            (u64::MAX, "18.4E"),
        ] {
            let fields = Fields::default().quantity(count);
            assert_eq!(fields.plain(), expected);
            assert_eq!(fields.0[0].0, Role::Value);
            assert_eq!(fields.0[1].0, Role::Unit);
        }
    }
}

#[cfg(test)]
mod rendering_tests {
    use super::*;
    use presentation::{
        model::{Origin, Purpose},
        style::{Color, Style},
        theme::Rule,
    };

    #[test]
    fn composition_lines_have_one_heading_and_gutter() {
        let options = presentation::Options::default();
        let fields = Fields::joined(&[
            Fields::from("Instructions ").bytes(1024),
            Fields::from("History ").bytes(2048),
        ]);
        assert_eq!(
            fields.render("[context]", &options, 9, 80).plain(),
            "[context]\n│ Instructions 1.0 KiB\n│ History 2.0 KiB\n"
        );
        assert_eq!(
            fields.render("[context]", &options, 9, 12).plain(),
            "[context]\n│ Instructio\n│ ns 1.0 KiB\n│ History 2.\n│ 0 KiB\n"
        );
    }
    #[test]
    fn component_labels_share_columns_and_keep_wrapped_text_indented() {
        let options = presentation::Options::default();
        let fields = Fields::from("abcdefghijklmnop");
        for component in [
            "mrc-submit",
            "mrc-context",
            "mrc-run",
            "mrc-turn",
            "mrc-cli",
        ] {
            let label = crate::progress::component_label(component);
            let plain = fields.render(&label, &options, 11, 24).plain();
            let mut lines = plain.lines();
            let first = lines.next().unwrap();
            assert!(first.starts_with(&label), "{plain}");
            assert_eq!(first.find('a'), Some(12), "{plain}");
            assert_eq!(lines.next(), Some("            mnop"), "{plain}");
            let stacked = fields.render(&label, &options, 11, 16).plain();
            assert_eq!(stacked, format!("{label}\n│ abcdefghijklmn\n│ op\n"));
        }
    }

    #[test]
    fn confirmations_are_bright_distinct_and_keep_the_same_layout() {
        use presentation::style::Attribute;
        let options = presentation::Options::default();
        let fields = Fields::from("Reasoning effort changed: ")
            .value("medium")
            .separator(" → ")
            .value("high")
            .separator(" · ")
            .metadata("model invocation ")
            .value(8);
        for columns in [80, 35, 8] {
            let ordinary = fields.render("[run]", &options, 11, columns);
            let confirmed =
                fields.render_for("[run]", Purpose::Confirmation, &options, 11, columns);
            assert_eq!(confirmed.plain(), ordinary.plain());
            for span in confirmed
                .lines
                .iter()
                .flatten()
                .filter(|span| !span.text.trim().is_empty())
            {
                assert_eq!(span.style.foreground_color, Some(Color::AnsiValue(13)));
                assert!(span.style.attributes.has(Attribute::Bold));
                assert!(!span.style.attributes.has(Attribute::Dim));
                assert_eq!(span.style.background_color, None);
            }
            assert!(
                ordinary
                    .lines
                    .iter()
                    .flatten()
                    .any(|span| span.style.foreground_color == Some(Color::AnsiValue(8)))
            );
        }
    }

    #[test]
    fn append_only_fields_keep_literal_text_and_independent_styles() {
        let mut options = presentation::Options::default();
        for (role, color) in [
            (Role::Label, 12),
            (Role::Description, 15),
            (Role::Value, 14),
            (Role::Unit, 6),
            (Role::Separator, 7),
            (Role::Metadata, 8),
            (Role::Path, 3),
        ] {
            options.theme.rules.push(Rule {
                origin: Some(Origin::System),
                purpose: Some(Purpose::Status),
                role: Some(role),
                ready: None,
                style: Style {
                    foreground_color: Some(Color::AnsiValue(color)),
                    ..Style::default()
                },
            });
        }
        let fields = Fields::from("Input ")
            .bytes(1536)
            .separator(" · ")
            .metadata("last reported")
            .separator(" · ")
            .path("/tmp/file.md");
        let first = fields.render("[execution]", &options, 11, 80);
        assert_eq!(
            first.plain(),
            "[execution] Input 1.5 KiB · last reported · /tmp/file.md\n"
        );
        // There is no retained live row: every call yields a complete appended entry.
        assert_eq!(first, fields.render("[execution]", &options, 11, 80));
        for (text, color) in [
            ("[execution]", 12),
            ("Input ", 15),
            ("1.5", 14),
            ("KiB", 6),
            (" · ", 7),
            ("last reported", 8),
            ("/tmp/file.md", 3),
        ] {
            assert!(
                first
                    .lines
                    .iter()
                    .flatten()
                    .any(|span| span.text.contains(text)
                        && span.style.foreground_color == Some(Color::AnsiValue(color))),
                "{text}"
            );
        }
        assert_eq!(
            Fields::from("**literal** `not Markdown`")
                .render("[run]", &options, 11, 80)
                .plain(),
            "[run]       **literal** `not Markdown`\n"
        );
    }
}
