//! UI-owned measurement presentation. All rounding and units stay here.
use super::Fields;
use presentation::model::Role;

#[derive(Debug, PartialEq)]
pub struct SectionSize {
    pub items: u64,
    pub bytes: u64,
}

/// One coherent measurement entry; physical continuation lines share its label.
#[derive(Debug, PartialEq)]
pub struct Sizes {
    lines: Vec<Fields>,
    caption: Option<Fields>,
    breakdown: Option<Breakdown>,
}
#[derive(Debug, PartialEq)]
struct Breakdown {
    caption: Fields,
    rows: Vec<Row>,
    footer: Vec<Fields>,
}
/// A group contributes exactly the sum of its children, once.
pub(super) enum Part<'a> {
    Item(&'a str, i128),
    Group(&'a str, Vec<(&'a str, i128)>),
}

#[derive(Debug, PartialEq)]
struct Row {
    title: String,
    role: Role,
    value: Fields,
}

impl Sizes {
    pub(super) fn breakdown(title: &str, total: u64, parts: Vec<(&str, i128)>) -> Self {
        let parts = parts.into_iter().map(|(name, n)| Part::Item(name, n)).collect();
        Self::grouped(title, total, parts).expect("validated byte breakdown")
    }

    /// Check exact bytes before rounding. Subtotals and totals round independently.
    pub(super) fn grouped(title: &str, total: u64, parts: Vec<Part<'_>>) -> Option<Self> {
        let mut divisor = 1i128;
        while divisor <= i128::from(total) / 1024 { divisor *= 1024; }
        let (value, unit) = byte_parts(total);
        let amount = |bytes: i128| {
            let text = if divisor == 1 { bytes.to_string() } else {
                let n = (bytes.abs() * 10 + divisor / 2) / divisor;
                format!("{}{}.{}", if bytes < 0 && n > 0 { "-" } else { "" }, n/10, n%10)
            };
            Fields::default().value(text).separator(" ").unit(unit)
        };
        let mut rows = Vec::new();
        let mut counted = 0i128;
        for part in parts {
            match part {
                Part::Item(name, n) => {
                    counted += n;
                    rows.push(Row { title: name.into(), role: Role::Description, value: amount(n) });
                }
                Part::Group(name, children) => {
                    let subtotal = children.iter().map(|(_, n)| *n).sum::<i128>();
                    counted += subtotal;
                    rows.push(Row { title: name.into(), role: Role::Label, value: amount(subtotal) });
                    for (child, n) in children {
                        rows.push(Row { title: format!("  {child}"), role: Role::Description, value: amount(n) });
                    }
                }
            }
        }
        if counted != i128::from(total) { return None; }
        Some(Self { lines: Vec::new(), caption: None, breakdown: Some(Breakdown {
            caption: Fields::default().push(Role::Label, title).push(Role::Label, " ")
                    .value(value).push(Role::Label, format!(" {unit}")),
            rows, footer: Vec::new(),
        }) })
    }
    pub(super) fn heading(&mut self, title: &str) {
        if let Some(b) = &mut self.breakdown {
            b.rows.push(Row { title: title.into(), role: Role::Label, value: Fields::default() });
        }
    }
    pub(super) fn stat(&mut self, title: &str, value: Fields) {
        if let Some(b) = &mut self.breakdown {
            b.rows.push(Row { title: title.into(), role: Role::Description, value });
        }
    }
    pub(super) fn footer(&mut self, value: Fields) {
        if let Some(b) = &mut self.breakdown { b.footer.push(value); }
    }
    pub(crate) fn render(&self, label: &str, options: &presentation::Options,
        label_columns: usize, columns: usize) -> presentation::content::Content {
        use presentation::{content::Content, model::{Context,Origin,Purpose,Role}};
        use unicode_width::UnicodeWidthStr;
        let caption = self.breakdown.as_ref().map(|b| &b.caption).or(self.caption.as_ref());
        let Some(caption) = caption else {
            return self.fields().render_for(label, Purpose::Status, options, label_columns, columns);
        };
        let context = Context {origin:Origin::System,purpose:Purpose::Status};
        let mut heading = Content::text(label.strip_suffix(']').unwrap_or(label), options.theme.resolve(context,Role::Label,true));
        heading.extend(&Content::text(": ", options.theme.resolve(context,Role::Label,true)));
        heading.extend(&caption.content_for(Purpose::Status,options));
        heading.extend(&Content::text("]", options.theme.resolve(context,Role::Label,true)));
        let Some(b) = &self.breakdown else {
            return presentation::labelled::entry(&heading,
                &self.fields().content_for(Purpose::Status, options), label_columns, columns,
                options.theme.resolve(context, Role::Separator, true));
        };
        let available = columns.saturating_sub(if columns >= 4 { 2 } else { 0 });
        // Byte fields keep their units in one column, including supplementary
        // measurements such as the window median. Leave textual stats alone.
        let number_width = |value: &Fields| match value.0.as_slice() {
            [(Role::Value, number), (Role::Separator, _), (Role::Unit, _)] =>
                Some(UnicodeWidthStr::width(number.as_str())),
            _ => None,
        };
        let widest_number = b.rows.iter().filter_map(|row| number_width(&row.value)).max().unwrap_or(0);
        let value_padding = |value: &Fields| number_width(value)
            .map_or(0, |width| widest_number.saturating_sub(width));
        let widest_value = b.rows.iter().map(|row|
            value_padding(&row.value) + UnicodeWidthStr::width(row.value.plain().as_str())).max().unwrap_or(0);
        let widest_title = b.rows.iter().map(|row| UnicodeWidthStr::width(row.title.as_str())).max().unwrap_or(0);
        let gap = usize::from(available > widest_value);
        let title_width = widest_title.min(available.saturating_sub(widest_value + gap));
        let mut lines = Vec::new();
        for Row { title, role, value } in &b.rows {
            if value.0.is_empty() {
                lines.push(Fields::default().push(*role, title));
                continue;
            }
            let clipped = clip_title(title,title_width);
            let padding = title_width.saturating_sub(UnicodeWidthStr::width(clipped.as_str())) + gap;
            let mut value = value.clone();
            let trailing_padding = value_padding(&value);
            if let [(Role::Value, _), (Role::Separator, separator), (Role::Unit, _)] = value.0.as_mut_slice() {
                separator.insert_str(0, &" ".repeat(trailing_padding));
            }
            lines.push(Fields::default().push(*role, clipped).description(&" ".repeat(padding)).append(value));
        }
        lines.extend(b.footer.clone());
        let body = Fields::joined(&lines).content_for(Purpose::Status,options);
        presentation::labelled::entry(&heading,&body,label_columns,columns,
            options.theme.resolve(context,Role::Separator,true))
    }
    pub fn model_input(tool_results: Option<SectionSize>) -> Self {
        let mut sizes = Self::from_lines(Vec::new());
        if let Some(section) = tool_results.filter(|s| s.items > 0) {
            sizes.push(
                Fields::from("Retained tool results ")
                    .quantity(section.items)
                    .separator(" / ")
                    .bytes(section.bytes),
            );
        }
        sizes
    }
    pub(super) fn from_lines(lines: Vec<Fields>) -> Self {
        Self { lines, caption: None, breakdown: None }
    }
    pub(super) fn caption(&mut self, caption: Fields) {
        self.caption = Some(caption);
    }
    pub(super) fn is_empty(&self) -> bool {
        self.breakdown.is_none() && self.lines.is_empty()
    }
    pub(super) fn prepend(&mut self, line: Fields) {
        self.lines.insert(0, line);
    }
    pub(super) fn push(&mut self, line: Fields) {
        self.lines.push(line);
    }
    pub(crate) fn fields(&self) -> Fields {
        if let Some(b) = &self.breakdown {
            let mut lines = vec![b.caption.clone()];
            for row in &b.rows {
                let mut line = Fields::default().push(row.role, &row.title);
                if !row.value.0.is_empty() {
                    line = line.description(" ").append(row.value.clone());
                }
                lines.push(line);
            }
            lines.extend(b.footer.clone());
            Fields::joined(&lines)
        } else { Fields::joined(&self.lines) }
    }
    pub fn lines(&self) -> Vec<String> {
        self.fields().plain().lines().map(str::to_owned).collect()
    }
}

// Clip only titles, on grapheme boundaries, without an ellipsis. Numeric values
// are never discarded; at widths too small for a value, ordinary wrapping applies.
fn clip_title(title: &str, columns: usize) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let mut used = 0;
    title.graphemes(true).take_while(|g| {
        used += UnicodeWidthStr::width(*g); used <= columns
    }).collect()
}

/// Binary units, one decimal above bytes. This is display rounding, not a new
/// measurement; the engine record retains the exact integer byte count.
#[cfg(test)]
fn byte_size(bytes: u64) -> String {
    let (value, unit) = byte_parts(bytes);
    format!("{value} {unit}")
}
pub(super) fn byte_parts(bytes: u64) -> (String, &'static str) {
    const UNITS: [&str; 7] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    if bytes < 1024 {
        return (bytes.to_string(), "B");
    }
    let mut unit = 0;
    let mut divisor = 1_u128;
    while unit + 1 < UNITS.len() && u128::from(bytes) >= divisor * 1024 {
        unit += 1;
        divisor *= 1024;
    }
    let tenths = (u128::from(bytes) * 10 + divisor / 2) / divisor;
    (format!("{}.{:01}", tenths / 10, tenths % 10), UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn breakdown_titles_shrink_without_ellipsis_and_values_remain_aligned() {
        let mut sizes = Sizes::breakdown("Run body", 3072, vec![
            ("Older tool-result references",1024),("Tool definitions",2048)]);
        sizes.stat("Window 28/32 median", Fields::default().bytes(1024));
        let options = presentation::Options::default();
        let wide = sizes.render("[run 32]", &options, 8, 80).plain();
        assert!(wide.starts_with("[run 32: Run body 3.0 KiB]\n│ "),"{wide}");
        assert!(wide.contains("Older tool-result references"));
        let narrow = sizes.render("[run 32]", &options, 8, 30).plain();
        assert!(!narrow.contains("Older tool-result references"));
        assert!(!narrow.contains('…'));
        assert!(!narrow.contains("..."));
        assert!(narrow.contains("1.0 KiB"),"{narrow}");
        assert!(wide.contains("Window 28/32 median"),"{wide}");
        let rows: Vec<_> = narrow.lines().filter(|l|l.starts_with("│ ")).collect();
        assert_eq!(rows.len(),3,"{narrow}");
        assert_eq!(rows[0].find("1.0"),rows[1].find("2.0"));
        for width in 4..=120 {
            let output = sizes.render("[run 32]", &options,8,width).plain();
            for line in output.lines() {
                assert!(unicode_width::UnicodeWidthStr::width(line) <= width,"width {width}: {line:?}");
            }
        }
    }
    #[test]
    fn breakdown_byte_numbers_are_left_aligned_and_units_align() {
        let mut sizes = Sizes::breakdown("Run body", 230810, vec![
            ("Full tool results", 230810), ("Steering", 0)]);
        sizes.stat("Window 28/32 median", Fields::default().bytes(1024));
        sizes.stat("Format", Fields::default().metadata("json_schema"));
        let options = presentation::Options::default();
        for label in ["[run 32]", "[turn 32]"] {
            let output = sizes.render(label, &options, 9, 80).plain();
            for (title, number) in [("Full tool results", "225.4"),
                ("Steering", "0.0"), ("Window 28/32 median", "1.0")] {
                assert!(output.contains(&format!("{title:<19} {number:<5} KiB")), "{output}");
            }
            assert!(output.contains(&format!("{:<19} json_schema", "Format")), "{output}");
            let units: Vec<_> = output.lines().filter(|l| l.starts_with("│ "))
                .filter_map(|l| l.find("KiB")).collect();
            assert_eq!(units.len(), 3);
            assert!(units.iter().all(|column| *column == units[0]), "{output}");
        }
        for width in 4..=80 {
            let output = sizes.render("[run 32]", &options, 8, width).plain();
            for line in output.lines() {
                assert!(unicode_width::UnicodeWidthStr::width(line) <= width,
                    "width {width}: {line:?}");
            }
        }
    }
    #[test]
    fn breakdown_caption_uses_tag_style_except_for_size_number() {
        use presentation::{model::{Context, Origin, Purpose, Role},
            style::{Color, Style}, theme::Rule};
        let mut options = presentation::Options::default();
        for (role, color) in [(Role::Label, 12), (Role::Value, 14)] {
            options.theme.rules.push(Rule {
                origin: Some(Origin::System), purpose: Some(Purpose::Status),
                role: Some(role), ready: None,
                style: Style { foreground_color: Some(Color::AnsiValue(color)), ..Style::default() },
            });
        }
        let context = Context { origin: Origin::System, purpose: Purpose::Status };
        for (label, title) in [("[run 4]", "Run body"), ("[turn 4]", "Request body"),
            ("[run]", "Run body"), ("[turn]", "Request body")] {
            let sizes = Sizes::breakdown(title, 3072, vec![("First", 1024), ("Second", 2048)]);
            let output = sizes.render(label, &options, 9, 100);
            assert_eq!(output.lines[0].iter().map(|s| s.text.as_str()).collect::<String>(),
                format!("{}: {title} 3.0 KiB]", label.trim_end_matches(']')));
            let mut number_seen = false;
            for span in &output.lines[0] {
                let role = if span.text == "3.0" { number_seen = true; Role::Value } else { Role::Label };
                assert_eq!(span.style, options.theme.resolve(context, role, true), "{:?}", span.text);
            }
            assert!(number_seen);
        }
    }
    #[test]
    fn clipping_preserves_unicode_graphemes() {
        assert_eq!(clip_title("界e\u{301}abc",3),"界e\u{301}");
        assert_eq!(clip_title("界abc",1),"");
        assert_eq!(clip_title("abc",0),"");
    }
    #[test]
    fn rounded_rows_do_not_invent_transmitted_bytes() {
        let sizes = Sizes::breakdown("Request body", 1060,
            vec![("Initial",560),("Run",600),("Provider conversion",-100)]);
        assert_eq!(sizes.lines(),["Request body 1.0 KiB","Initial 0.5 KiB","Run 0.6 KiB",
            "Provider conversion -0.1 KiB"]);
        let sizes = Sizes::breakdown("Run body", 1126,vec![("A",563),("B",563)]);
        assert_eq!(sizes.lines(), ["Run body 1.1 KiB", "A 0.5 KiB", "B 0.5 KiB"]);
        let sizes = Sizes::breakdown("Run body", 1128,vec![("A",564),("B",564)]);
        assert_eq!(sizes.lines(), ["Run body 1.1 KiB", "A 0.6 KiB", "B 0.6 KiB"]);
    }
    #[test]
    fn model_is_last_and_retains_semantic_styling() {
        let mut sizes=Sizes::breakdown("Request body",10,vec![("Initial",4),("Run",6)]);
        sizes.footer(Fields::default().value("model").description(" · reasoning high"));
        let output=sizes.render("[turn 2]",&presentation::Options::default(),8,80);
        assert!(output.plain().starts_with("[turn 2: Request body 10 B]\n│ "));
        assert!(output.plain().ends_with("│ model · reasoning high\n"));
        assert!(output.lines.iter().flatten().any(|s| s.text.contains("model")));
    }
    #[test]
    fn byte_units_and_rounding_are_bounded() {
        for (bytes, expected) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1024, "1.0 KiB"),
            (1536, "1.5 KiB"),
            (1_048_576, "1.0 MiB"),
            (u64::MAX, "16.0 EiB"),
        ] {
            assert_eq!(byte_size(bytes), expected);
        }
    }
    #[test]
    fn missing_tool_measurement_is_not_zero() {
        let s = Sizes::model_input(None);
        assert_eq!(s.lines(), Vec::<String>::new());
        let s = Sizes::model_input(Some(SectionSize {
            items: 18,
            bytes: 1536,
        }));
        assert_eq!(s.lines()[0], "Retained tool results 18 / 1.5 KiB");
        assert_eq!(s.fields().plain(), s.lines().join("\n"));
    }
}
