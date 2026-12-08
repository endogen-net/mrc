//! Semantic styling only: no parsing, layout, file loading, or terminal effects.
use crate::{
    model::{Context, Origin, Purpose, Role},
    style::{Attribute, Color, Style},
};
#[derive(Clone, Debug)]
pub struct Rule {
    pub origin: Option<Origin>,
    pub purpose: Option<Purpose>,
    pub role: Option<Role>,
    pub ready: Option<bool>,
    pub style: Style,
}
#[derive(Clone, Debug)]
pub struct Theme {
    pub use_default_roles: bool,
    pub heading: Style,
    pub pending_heading: Style,
    /// Matching rules compose in declaration order after semantic defaults.
    pub rules: Vec<Rule>,
}
impl Default for Theme {
    fn default() -> Self {
        let mut heading = Style {
            foreground_color: Some(Color::AnsiValue(14)),
            ..Style::default()
        };
        heading.attributes.set(Attribute::Bold);
        Self {
            use_default_roles: true,
            heading,
            pending_heading: Style {
                foreground_color: Some(Color::AnsiValue(8)),
                ..heading
            },
            rules: vec![
                // Conversation entries are distinct from editable input/local echo.
                // Personal theme rules can override both contexts independently.
                Rule {
                    origin: Some(Origin::User),
                    purpose: Some(Purpose::Message),
                    role: None,
                    ready: None,
                    style: Style {
                        foreground_color: Some(Color::Rgb { r: 0x7d, g: 0xcf, b: 0xff }),
                        ..Style::default()
                    },
                },
                Rule {
                    origin: Some(Origin::User),
                    purpose: Some(Purpose::Message),
                    role: Some(Role::Label),
                    ready: None,
                    style: {
                        let mut style = Style::default();
                        style.attributes.set(Attribute::Bold);
                        style
                    },
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Confirmation),
                    role: None,
                    ready: None,
                    style: {
                        let mut style = Style {
                            foreground_color: Some(Color::AnsiValue(13)),
                            ..Style::default()
                        };
                        style.attributes.set(Attribute::Bold);
                        style
                    },
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Success),
                    role: None,
                    ready: None,
                    style: Style {
                        foreground_color: Some(Color::AnsiValue(10)),
                        background_color: Some(Color::AnsiValue(22)),
                        ..Style::default()
                    },
                },
                Rule {
                    origin: Some(Origin::System), purpose: Some(Purpose::Progress),
                    role: Some(Role::Label), ready: None,
                    style: Style {foreground_color:Some(Color::AnsiValue(14)),background_color:Some(Color::AnsiValue(17)),..Style::default()},
                },
                Rule {
                    origin: Some(Origin::Assistant),
                    purpose: Some(Purpose::Commentary),
                    role: Some(Role::Heading),
                    ready: Some(true),
                    style: Style {
                        foreground_color: Some(Color::AnsiValue(6)),
                        ..Style::default()
                    },
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Warning),
                    role: None,
                    ready: None,
                    style: Style {foreground_color:Some(Color::AnsiValue(11)),..Style::default()},
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Result),
                    role: None,
                    ready: None,
                    style: Style {foreground_color:Some(Color::AnsiValue(11)),..Style::default()},
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Error),
                    role: None,
                    ready: None,
                    style: Style {foreground_color:Some(Color::Rgb {r:0xf7,g:0x76,b:0x8e}),..Style::default()},
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Warning),
                    role: Some(Role::Label),
                    ready: None,
                    style: Style {
                        foreground_color: Some(Color::AnsiValue(11)),
                        background_color:Some(Color::AnsiValue(58)),
                        ..Style::default()
                    },
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Error),
                    role: Some(Role::Label),
                    ready: None,
                    style: Style {
                        foreground_color: Some(Color::Rgb {r:0xf7,g:0x76,b:0x8e}),
                        background_color:Some(Color::Rgb {r:0x32,g:0x19,b:0x23}),
                        ..Style::default()
                    },
                },
                Rule {
                    origin: Some(Origin::System),
                    purpose: Some(Purpose::Status),
                    role: None,
                    ready: None,
                    style: Style {
                        foreground_color: Some(Color::AnsiValue(8)),
                        ..Style::default()
                    },
                },
            ],
        }
    }
}
impl Theme {
    pub fn resolve(&self, context: Context, role: Role, ready: bool) -> Style {
        let mut style = match role.family() {
            Role::Heading if ready => self.heading,
            Role::Heading => self.pending_heading,
            _ if !self.use_default_roles => Style::default(),
            Role::Prompt => Style { foreground_color: Some(Color::AnsiValue(11)), ..Style::default() },
            Role::Completion => Style { foreground_color: Some(Color::AnsiValue(0)), background_color: Some(Color::AnsiValue(6)), ..Style::default() },
            Role::Strong => {
                let mut s = Style::default();
                s.attributes.set(Attribute::Bold);
                s
            }
            Role::Emphasis => {
                let mut s = Style::default();
                s.attributes.set(Attribute::Italic);
                s
            }
            Role::Strike => {
                let mut s = Style::default();
                s.attributes.set(Attribute::CrossedOut);
                s
            }
            Role::Code => Style {
                foreground_color: Some(Color::AnsiValue(3)),
                ..Style::default()
            },
            Role::Path => Style {
                foreground_color: Some(Color::AnsiValue(12)),
                ..Style::default()
            },
            Role::Quote => Style {
                foreground_color: Some(Color::AnsiValue(8)),
                ..Style::default()
            },
            Role::Link => {
                let mut s = Style {
                    foreground_color: Some(Color::AnsiValue(12)),
                    ..Style::default()
                };
                s.attributes.set(Attribute::Underlined);
                s
            }
            _ => Style::default(),
        };
        for rule in &self.rules {
            if rule.origin.is_none_or(|v| v == context.origin)
                && rule.purpose.is_none_or(|v| v == context.purpose)
                && rule.role.is_none_or(|v| v == role || v == role.family())
                && rule.ready.is_none_or(|v| v == ready)
            {
                style = style.overlay(rule.style);
            }
        }
        style
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn problem_labels_have_semantic_colors_and_remain_themeable() {
        let mut theme = Theme::default();
        for (purpose, color) in [(Purpose::Warning, Color::AnsiValue(11)),
            (Purpose::Error, Color::Rgb {r:0xf7,g:0x76,b:0x8e})] {
            let context = Context { origin: Origin::System, purpose };
            for role in [Role::Label,Role::Body,Role::Description,Role::Value,Role::Path] {
                assert_eq!(theme.resolve(context, role, true).foreground_color,Some(color));
            }
            theme.rules.push(Rule { origin: Some(Origin::System), purpose: Some(purpose),
                role: Some(Role::Label), ready: None,
                style: Style { foreground_color: Some(Color::AnsiValue(5)), ..Style::default() } });
            assert_eq!(theme.resolve(context, Role::Label, true).foreground_color,
                Some(Color::AnsiValue(5)));
        }
    }
    #[test]
    fn success_is_bright_green_and_distinct_from_status() {
        let theme = Theme::default();
        for role in [Role::Label, Role::Body] {
            assert_eq!(
                theme
                    .resolve(
                        Context {
                            origin: Origin::System,
                            purpose: Purpose::Success
                        },
                        role,
                        true
                    )
                    .foreground_color,
                Some(Color::AnsiValue(10))
            );
            assert_eq!(
                theme
                    .resolve(
                        Context {
                            origin: Origin::System,
                            purpose: Purpose::Status
                        },
                        role,
                        true
                    )
                    .foreground_color,
                Some(Color::AnsiValue(8))
            );
        }
    }
}
