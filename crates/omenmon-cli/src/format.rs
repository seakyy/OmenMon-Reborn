use comfy_table::{Cell, Color, ContentArrangement, Table};
use std::io::IsTerminal;

/// Determines whether ANSI colors should be emitted to stdout, honoring `--no-color`,
/// the standard `NO_COLOR` environment variable (https://no-color.org/), and TTY detection.
pub fn should_use_color(no_color_flag: bool) -> bool {
    let env_val = std::env::var("NO_COLOR").ok();
    should_use_color_with(
        no_color_flag,
        env_val.as_deref(),
        std::io::stdout().is_terminal(),
    )
}

/// Pure, testable color-enable decision helper.
pub fn should_use_color_with(
    no_color_flag: bool,
    no_color_env: Option<&str>,
    is_terminal: bool,
) -> bool {
    if no_color_flag {
        return false;
    }
    if no_color_env.is_some_and(|v| !v.is_empty()) {
        return false;
    }
    is_terminal
}

pub fn create_styled_table_with_color(headers: &[&str], color: bool) -> Table {
    let mut table = Table::new();
    table.set_content_arrangement(ContentArrangement::Dynamic);

    let header_cells: Vec<Cell> = headers
        .iter()
        .map(|h| {
            let cell = Cell::new(h);
            if color { cell.fg(Color::Cyan) } else { cell }
        })
        .collect();
    table.set_header(header_cells);
    table
}

pub fn format_ec_grid_with_color(ec: &[u8; 256], diff: Option<&[u8; 256]>, color: bool) -> String {
    let mut table = Table::new();
    table.set_content_arrangement(ContentArrangement::Disabled);

    let mut headers = vec![if color {
        Cell::new("Offset").fg(Color::Yellow)
    } else {
        Cell::new("Offset")
    }];
    for col in 0..16 {
        let cell = Cell::new(format!("{:02X}", col));
        headers.push(if color { cell.fg(Color::Cyan) } else { cell });
    }
    table.set_header(headers);

    for row in 0..16 {
        let base = row * 16;
        let mut row_cells = vec![if color {
            Cell::new(format!("{:02X}", base)).fg(Color::Yellow)
        } else {
            Cell::new(format!("{:02X}", base))
        }];

        for col in 0..16 {
            let idx = base + col;
            let val = ec[idx];
            let changed = diff.map(|d| d[idx] != val).unwrap_or(false);

            let mut cell = Cell::new(format!("{:02X}", val));
            if color {
                if changed {
                    cell = cell.fg(Color::Red);
                } else if val == 0 {
                    cell = cell.fg(Color::DarkGrey);
                } else {
                    cell = cell.fg(Color::White);
                }
            }
            row_cells.push(cell);
        }
        table.add_row(row_cells);
    }

    table.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_use_color_respects_flag_env_and_tty() {
        assert!(should_use_color_with(false, None, true));
        assert!(should_use_color_with(false, Some(""), true));
        assert!(!should_use_color_with(true, None, true));
        assert!(!should_use_color_with(false, Some("1"), true));
        assert!(!should_use_color_with(false, None, false));
    }

    #[test]
    fn test_create_styled_table() {
        let table = create_styled_table_with_color(&["Property", "Value", "Unit"], true);
        let s = table.to_string();
        assert!(s.contains("Property"));
        assert!(s.contains("Value"));
        assert!(s.contains("Unit"));

        let plain = create_styled_table_with_color(&["Property", "Value"], false).to_string();
        assert!(
            !plain.contains('\x1b'),
            "Plain table must not emit ANSI escapes: {:?}",
            plain
        );
    }

    #[test]
    fn test_format_ec_grid_dimensions() {
        let dump = [0x55u8; 256];
        let grid_str = format_ec_grid_with_color(&dump, None, true);

        // Should contain all column headers
        assert!(grid_str.contains("Offset"));
        assert!(grid_str.contains("00"));
        assert!(grid_str.contains("0F"));

        // Should contain row offsets
        assert!(grid_str.contains("00"));
        assert!(grid_str.contains("F0"));
        assert!(grid_str.contains("55"));
    }

    #[test]
    fn test_format_ec_grid_with_diff_and_no_color() {
        let d1 = [0x00u8; 256];
        let mut d2 = [0x00u8; 256];
        d2[0x57] = 0x34; // register 0x57 changed

        let grid_str = format_ec_grid_with_color(&d2, Some(&d1), true);
        assert!(grid_str.contains("34"));

        let plain_grid = format_ec_grid_with_color(&d2, Some(&d1), false);
        assert!(plain_grid.contains("34"));
        assert!(
            !plain_grid.contains('\x1b'),
            "No-color EC grid must not emit ANSI escapes"
        );
    }
}
