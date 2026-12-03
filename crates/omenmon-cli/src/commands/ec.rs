use omenmon_core::hw::ec::EmbeddedController;
use crate::format::format_ec_grid;

pub fn execute_ec_command(
    register: Option<String>,
    word: bool,
) -> anyhow::Result<()> {
    let ec = match EmbeddedController::open() {
        Ok(e) => e,
        Err(err) => {
            eprintln!("Error opening Embedded Controller interface: {}", err);
            eprintln!("Ensure PawnIO is installed (https://pawnio.eu/) and run with Administrator privileges.");
            return Ok(());
        }
    };

    if let Some(reg_str) = register {
        if reg_str.contains('=') {
            // Write operation: reg=val
            let parts: Vec<&str> = reg_str.split('=').collect();
            if parts.len() == 2 {
                let reg = parse_hex_or_dec(parts[0])?;
                let val = parse_hex_or_dec(parts[1])?;

                if word {
                    println!("Writing 16-bit word 0x{:04X} ({}) to EC register 0x{:02X}...", val, val, reg);
                    ec.write_word(reg as u8, val as u16)?;
                } else {
                    println!("Writing byte 0x{:02X} ({}) to EC register 0x{:02X}...", val, val, reg);
                    ec.write_byte(reg as u8, val as u8)?;
                }
                println!("Write successful.");
            } else {
                eprintln!("Invalid write syntax. Expected 'reg=val', e.g. '0x62=0x06'");
            }
        } else {
            // Read operation
            let reg = parse_hex_or_dec(&reg_str)?;
            if word {
                let val = ec.read_word(reg as u8)?;
                println!("EC Register [0x{:02X}]: 0x{:04X} ({} dec)", reg, val, val);
            } else {
                let val = ec.read_byte(reg as u8)?;
                println!("EC Register [0x{:02X}]: 0x{:02X} ({} dec)", reg, val, val);
            }
        }
    } else {
        // Full 256-byte dump
        println!("\n=== Embedded Controller Register Dump (256 Bytes) ===\n");
        let dump = ec.dump()?;
        println!("{}", format_ec_grid(&dump, None));
    }

    Ok(())
}

fn parse_hex_or_dec(s: &str) -> anyhow::Result<u32> {
    let s = s.trim();
    if s.starts_with("0x") || s.starts_with("0X") {
        u32::from_str_radix(&s[2..], 16).map_err(|e| anyhow::anyhow!("Invalid hex: {}", e))
    } else {
        s.parse::<u32>().map_err(|e| anyhow::anyhow!("Invalid number: {}", e))
    }
}
