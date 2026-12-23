use crate::args::EcArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::format_ec_grid;
use serde_json::{json, Value};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EcOp {
    Read { reg: u8, word: bool },
    WriteByte { reg: u8, val: u8 },
    WriteWord { reg: u8, val: u16 },
}

pub fn execute_ec_command(ctx: &mut CliContext, args: &EcArgs) -> CliResult<Value> {
    // Parse and strictly validate ALL register/value bounds BEFORE opening EC hardware.
    let parsed_ops = parse_ec_ops(&args.ops, args.word)?;

    let ec = ctx.ec().ok_or_else(|| {
        CliError::Ec(
            "Error opening Embedded Controller interface. Ensure PawnIO is installed (https://pawnio.eu/) and run with Administrator privileges.".into(),
        )
    })?;

    if parsed_ops.is_empty() {
        let dump = ec.dump()?;
        if !ctx.json {
            writeln!(ctx.out, "\n=== Embedded Controller Register Dump (256 Bytes) ===\n")?;
            writeln!(ctx.out, "{}", format_ec_grid(&dump, None))?;
        }
        let hex: Vec<String> = dump.iter().map(|b| format!("{:02X}", b)).collect();
        return Ok(json!({
            "dump": dump.to_vec(),
            "hex": hex,
        }));
    }

    let mut results = Vec::with_capacity(parsed_ops.len());
    for op in parsed_ops {
        match op {
            EcOp::Read { reg, word: true } => {
                let val = ec.read_word(reg)?;
                if !ctx.json {
                    writeln!(
                        ctx.out,
                        "EC Register [0x{:02X}]: 0x{:04X} ({} dec)",
                        reg, val, val
                    )?;
                }
                results.push(json!({
                    "op": "read",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "word": true,
                    "value": val,
                    "value_hex": format!("0x{:04X}", val),
                }));
            }
            EcOp::Read { reg, word: false } => {
                let val = ec.read_byte(reg)?;
                if !ctx.json {
                    writeln!(
                        ctx.out,
                        "EC Register [0x{:02X}]: 0x{:02X} ({} dec)",
                        reg, val, val
                    )?;
                }
                results.push(json!({
                    "op": "read",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "word": false,
                    "value": val,
                    "value_hex": format!("0x{:02X}", val),
                }));
            }
            EcOp::WriteByte { reg, val } => {
                ec.write_byte(reg, val)?;
                if !ctx.json {
                    writeln!(
                        ctx.out,
                        "Wrote byte 0x{:02X} ({}) to EC register 0x{:02X}.",
                        val, val, reg
                    )?;
                }
                results.push(json!({
                    "op": "write",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "word": false,
                    "value": val,
                    "value_hex": format!("0x{:02X}", val),
                }));
            }
            EcOp::WriteWord { reg, val } => {
                ec.write_word(reg, val)?;
                if !ctx.json {
                    writeln!(
                        ctx.out,
                        "Wrote 16-bit word 0x{:04X} ({}) to EC register 0x{:02X}.",
                        val, val, reg
                    )?;
                }
                results.push(json!({
                    "op": "write",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "word": true,
                    "value": val,
                    "value_hex": format!("0x{:04X}", val),
                }));
            }
        }
    }

    Ok(json!({ "operations": results }))
}

fn parse_ec_ops(raw_ops: &[String], default_word: bool) -> CliResult<Vec<EcOp>> {
    let mut out = Vec::with_capacity(raw_ops.len());
    for raw in raw_ops {
        if let Some((lhs, rhs)) = raw.split_once('=') {
            if rhs.contains('=') {
                return Err(CliError::Ec(format!(
                    "Invalid EC write syntax '{}'. Expected 'reg=val' (e.g. '0x62=0x06')",
                    raw
                )));
            }
            let (reg_str, word) = split_word_suffix(lhs, default_word);
            let reg = parse_register(reg_str, word)?;
            let raw_val = parse_u64_hex_or_dec(rhs)?;
            if word {
                let val = u16::try_from(raw_val).map_err(|_| {
                    CliError::Ec(format!(
                        "EC 16-bit value {} (0x{:X}) out of range (0x0000..=0xFFFF)",
                        raw_val, raw_val
                    ))
                })?;
                out.push(EcOp::WriteWord { reg, val });
            } else {
                let val = u8::try_from(raw_val).map_err(|_| {
                    CliError::Ec(format!(
                        "EC byte value {} (0x{:X}) out of range (0x00..=0xFF)",
                        raw_val, raw_val
                    ))
                })?;
                out.push(EcOp::WriteByte { reg, val });
            }
        } else {
            let (reg_str, word) = split_word_suffix(raw, default_word);
            let reg = parse_register(reg_str, word)?;
            out.push(EcOp::Read { reg, word });
        }
    }
    Ok(out)
}

fn split_word_suffix(s: &str, default_word: bool) -> (&str, bool) {
    let trimmed = s.trim();
    if let Some(base) = trimmed
        .strip_suffix(":w")
        .or_else(|| trimmed.strip_suffix(":W"))
        .or_else(|| trimmed.strip_suffix(":word"))
    {
        (base.trim(), true)
    } else if let Some(base) = trimmed
        .strip_suffix(":b")
        .or_else(|| trimmed.strip_suffix(":B"))
    {
        (base.trim(), false)
    } else {
        (trimmed, default_word)
    }
}

fn parse_register(s: &str, word: bool) -> CliResult<u8> {
    let raw = parse_u64_hex_or_dec(s)?;
    let max_reg = if word { 0xFE } else { 0xFF };
    if raw > max_reg {
        return Err(CliError::Ec(format!(
            "EC register {} (0x{:X}) out of range (0x00..=0x{:02X})",
            raw, raw, max_reg
        )));
    }
    Ok(raw as u8)
}

fn parse_u64_hex_or_dec(s: &str) -> CliResult<u64> {
    let s = s.trim();
    if s.is_empty() {
        return Err(CliError::Ec("Empty EC register or value".into()));
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
            .map_err(|e| CliError::Ec(format!("Invalid hex value '{}': {}", s, e)))
    } else {
        s.parse::<u64>()
            .map_err(|e| CliError::Ec(format!("Invalid decimal value '{}': {}", s, e)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockEc, MockTaskBackend, SharedBuffer};

    #[test]
    fn test_ec_rejects_out_of_range_registers_and_values() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(MockEc::new([0u8; 256])));

        // Register > 0xFF
        let e1 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0x100".into()],
                word: false,
            },
        )
        .unwrap_err();
        assert_eq!(e1.exit_code(), 2);

        // Byte write value > 0xFF (no silent `as u8` truncation!)
        let e2 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0x62=0x100".into()],
                word: false,
            },
        )
        .unwrap_err();
        assert_eq!(e2.exit_code(), 2);

        // Word read at 0xFF would overflow 256-byte EC address space
        let e3 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0xFF".into()],
                word: true,
            },
        )
        .unwrap_err();
        assert_eq!(e3.exit_code(), 2);

        // Word write value > 0xFFFF
        let e4 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0xB0=0x10000".into()],
                word: true,
            },
        )
        .unwrap_err();
        assert_eq!(e4.exit_code(), 2);
    }

    #[test]
    fn test_ec_multi_register_ops_and_json() {
        let mut regs = [0u8; 256];
        regs[0x57] = 58;
        regs[0xB0] = 0xB8;
        regs[0xB1] = 0x0B; // 3000 LE16
        let ec = MockEc::new(regs);
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec.clone()))
        .with_json(true);

        let val = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0x57".into(), "0xB0:w".into(), "0x62=0x06".into()],
                word: false,
            },
        )
        .unwrap();

        let ops = val["operations"].as_array().unwrap();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[0]["value"], 58);
        assert_eq!(ops[1]["value"], 3000);
        assert_eq!(ops[1]["word"], true);
        assert_eq!(ops[2]["op"], "write");
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x06);
    }
}
