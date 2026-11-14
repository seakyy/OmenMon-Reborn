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
