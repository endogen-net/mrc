//! Portable style data. Terminal adapters decide how to encode it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// Explicit terminal default; unlike an absent color, overrides inherited colors.
    Reset,
    AnsiValue(u8),
    Rgb {
        r: u8,
        g: u8,
        b: u8,
    },
}
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum Attribute {
    Bold,
    Dim,
    Italic,
    Underlined,
    Reverse,
    CrossedOut,
    Blink,
    Conceal,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attributes(u8, u8);
impl Attributes {
    pub fn set(&mut self, attribute: Attribute) {
        self.0 |= 1 << attribute as u8;
        self.1 &= !(1 << attribute as u8);
    }
    pub fn unset(&mut self, attribute: Attribute) {
        self.0 &= !(1 << attribute as u8);
        self.1 |= 1 << attribute as u8;
    }
    pub fn has(self, attribute: Attribute) -> bool {
        self.0 & (1 << attribute as u8) != 0
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Style {
    /// None inherits; Some(Reset) explicitly selects the terminal default.
    pub foreground_color: Option<Color>,
    pub background_color: Option<Color>,
    pub attributes: Attributes,
}
impl Style {
    /// Compose semantic rules without encoding ANSI or changing content.
    pub fn overlay(self, other: Self) -> Self {
        Self {
            foreground_color: other.foreground_color.or(self.foreground_color),
            background_color: other.background_color.or(self.background_color),
            attributes: Attributes(
                (self.attributes.0 & !other.attributes.1) | other.attributes.0,
                (self.attributes.1 & !other.attributes.0) | other.attributes.1,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_overlays_distinguish_inheritance_reset_and_replacement() {
        let colored = Style {
            foreground_color: Some(Color::AnsiValue(1)),
            background_color: Some(Color::AnsiValue(4)),
            ..Style::default()
        };
        assert_eq!(colored.overlay(Style::default()), colored);
        let reset = Style {
            foreground_color: Some(Color::Reset),
            background_color: Some(Color::Reset),
            ..Style::default()
        };
        assert_eq!(colored.overlay(reset), reset);
        assert_eq!(reset.overlay(Style::default()), reset);
        assert_eq!(reset.overlay(colored), colored);
    }
}
