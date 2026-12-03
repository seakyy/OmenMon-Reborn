use omenmon_core::hw::ec::EmbeddedController;
use crate::format::format_ec_grid;
use std::time::Duration;

pub fn execute_ecmon_command(interval_ms: u64) -> anyhow::Result<()> {
    let ec = match EmbeddedController::open() {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Error opening Embedded Controller interface: {}", err);
            eprintln!("Ensure PawnIO is installed and run with Administrator privileges.");
            return Ok(());
        }
    };

    println!("Starting live Embedded Controller monitor (interval: {} ms). Press Ctrl+C to exit.\n", interval_ms);

    let mut previous_dump: Option<[u8; 256]> = None;

    loop {
        match ec.dump() {
            Ok(current_dump) => {
                // Clear console screen (ANSI escape code)
                print!("\x1B[2J\x1B[1;1H");

                println!("=== Embedded Controller Live Monitor === (Updated every {} ms)\n", interval_ms);
                println!("{}", format_ec_grid(&current_dump, previous_dump.as_ref()));

                previous_dump = Some(current_dump);
            }
            Err(e) => {
                eprintln!("Error reading EC: {}", e);
            }
        }

        std::thread::sleep(Duration::from_millis(interval_ms));
    }
}
