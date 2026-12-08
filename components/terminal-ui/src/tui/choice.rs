//! Renderer-independent boxed single-choice grid.
use unicode_width::UnicodeWidthStr;
#[derive(Debug)]
pub struct Cell { pub index: usize, pub lines: [String; 3] }
#[derive(Debug)]
pub struct Grid { pub columns: usize, pub width: usize, pub cells: Vec<Cell> }
impl Grid {
    pub fn new(labels: &[&str], available: usize) -> Self {
        let natural = labels.iter().map(|s| s.width() + 4).max().unwrap_or(4);
        let width = natural.min(available).max(2);
        let columns = ((available + 1) / (width + 1)).max(1).min(labels.len().max(1));
        let cells = labels.iter().enumerate().map(|(index, label)| {
            let inside = width - 2;
            let mut text = String::new();
            for ch in label.chars() {
                if text.width() + unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0) > inside { break; }
                text.push(ch);
            }
            let spare = inside - text.width();
            Cell { index, lines: [format!("┌{}┐", "─".repeat(inside)),
                format!("│{}{}{}│", " ".repeat(spare / 2), text, " ".repeat(spare - spare / 2)),
                format!("└{}┘", "─".repeat(inside))] }
        }).collect();
        Self { columns, width, cells }
    }
}
#[cfg(test)] mod tests {
    use super::*;
    #[test] fn unicode_box_borders() {
        let grid = Grid::new(&["Hidden"], 20);
        assert_eq!(grid.cells[0].lines, [
            "┌────────┐", "│ Hidden │", "└────────┘"
        ]);
    }
    #[test] fn responsive_grid() {
        for (width, columns) in [(60,3), (25,2), (15,1)] {
            let grid = Grid::new(&["Hidden", "Brief", "Detailed"], width);
            assert_eq!(grid.columns, columns);
            assert!(grid.columns * grid.width + grid.columns - 1 <= width);
            assert!(grid.cells.iter().all(|c| c.lines.iter().all(|s| s.width() == grid.width)));
        }
    }
}
