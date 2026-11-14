use comfy_table::{Cell, Color, ContentArrangement, Table};

pub fn create_styled_table(headers: &[&str]) -> Table {
    let mut table = Table::new();
    table.set_content_arrangement(ContentArrangement::Dynamic);

    let header_cells: Vec<Cell> = headers
        .iter()
        .map(|h| Cell::new(h).fg(Color::Cyan))
        .collect();
    table.set_header(header_cells);
    table
}

pub fn format_ec_grid(ec: &[u8; 256], diff: Option<&[u8; 256]>) -> String {
    let mut table = Table::new();
    table.set_content_arrangement(ContentArrangement::Disabled);

    let mut headers = vec![Cell::new("Offset").fg(Color::Yellow)];
    for col in 0..16 {
        headers.push(Cell::new(format!("{:02X}", col)).fg(Color::Cyan));
    }
    table.set_header(headers);

    for row in 0..16 {
        let base = row * 16;
        let mut row_cells = vec![Cell::new(format!("{:02X}", base)).fg(Color::Yellow)];

        for col in 0..16 {
            let idx = base + col;
            let val = ec[idx];
            let changed = diff.map(|d| d[idx] != val).unwrap_or(false);

            let mut cell = Cell::new(format!("{:02X}", val));
            if changed {
                cell = cell.fg(Color::Red);
            } else if val == 0 {
                cell = cell.fg(Color::DarkGrey);
            } else {
                cell = cell.fg(Color::White);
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
    fn test_create_styled_table() {
        let table = create_styled_table(&["Property", "Value", "Unit"]);
        let s = table.to_string();
        assert!(s.contains("Property"));
        assert!(s.contains("Value"));
        assert!(s.contains("Unit"));
    }

    #[test]
    fn test_format_ec_grid_dimensions() {
        let dump = [0x55u8; 256];
        let grid_str = format_ec_grid(&dump, None);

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
    fn test_format_ec_grid_with_diff() {
        let d1 = [0x00u8; 256];
        let mut d2 = [0x00u8; 256];
        d2[0x57] = 0x34; // register 0x57 changed

        let grid_str = format_ec_grid(&d2, Some(&d1));
        assert!(grid_str.contains("34"));
    }
}
