use crate::args::EcArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::format_ec_grid_with_color;
use serde_json::{Value, json};
use std::io::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EcOp {
    Read { reg: u8, word: bool },
    WriteByte { reg: u8, val: u8 },
    WriteWord { reg: u8, val: u16 },
}

/// Known HP Omen / Victus EC register names matching C# `EmbeddedControllerData.Register`.
const NAMED_EC_REGISTERS: &[(&str, u8)] = &[
    // Identified registers
    ("XSS1", 0x2C),
    ("XSS2", 0x2D),
    ("XGS1", 0x2E),
    ("XGS2", 0x2F),
    ("SRP1", 0x34),
    ("SRP2", 0x35),
    ("TNT2", 0x47),
    ("TNT3", 0x48),
    ("TNT4", 0x49),
    ("IRSN", 0x4A),
    ("TNT5", 0x4B),
    ("CPUT", 0x57),
    ("RTMP", 0x58),
    ("TMP1", 0x59),
    ("XHID", 0x5F),
    ("OMCC", 0x62),
    ("XFCD", 0x63),
    ("HPCM", 0x95),
    ("XBCH", 0x96),
    ("QBHK", 0xA0),
    ("QBBB", 0xA2),
    ("RPM1", 0xB0),
    ("RPM2", 0xB1),
    ("RPM3", 0xB2),
    ("RPM4", 0xB3),
    ("GPTM", 0xB7),
    ("CLOW", 0xBA),
    ("CMAX", 0xBB),
    ("FFFF", 0xEC),
    ("SFAN", 0xF4),
    ("FTHM", 0xF9),
    // DSDT SMBus / scratch registers (32-byte SMBus data buffer SMD0..SMEF = 0x04..=0x23)
    ("SMPR", 0x00),
    ("SMST", 0x01),
    ("SMAD", 0x02),
    ("SMCM", 0x03),
    ("SMD0", 0x04),
    ("SMD1", 0x05),
    ("SMD2", 0x06),
    ("SMD3", 0x07),
    ("SMD4", 0x08),
    ("SMD5", 0x09),
    ("SMD6", 0x0A),
    ("SMD7", 0x0B),
    ("SMD8", 0x0C),
    ("SMD9", 0x0D),
    ("SMDA", 0x0E),
    ("SMDB", 0x0F),
    ("SMDC", 0x10),
    ("SMDD", 0x11),
    ("SMDE", 0x12),
    ("SMDF", 0x13),
    ("SME0", 0x14),
    ("SME1", 0x15),
    ("SME2", 0x16),
    ("SME3", 0x17),
    ("SME4", 0x18),
    ("SME5", 0x19),
    ("SME6", 0x1A),
    ("SME7", 0x1B),
    ("SME8", 0x1C),
    ("SME9", 0x1D),
    ("SMEA", 0x1E),
    ("SMEB", 0x1F),
    ("SMEC", 0x20),
    ("SMED", 0x21),
    ("SMEE", 0x22),
    ("SMEF", 0x23),
];

pub fn resolve_named_ec_register(name: &str) -> Option<u8> {
    let trimmed = name.trim();
    NAMED_EC_REGISTERS
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(trimmed))
        .map(|(_, reg)| *reg)
}

pub fn ec_register_name(reg: u8) -> Option<&'static str> {
    NAMED_EC_REGISTERS
        .iter()
        .find(|(_, r)| *r == reg)
        .map(|(k, _)| *k)
}

pub fn execute_ec_command(ctx: &mut CliContext, args: &EcArgs) -> CliResult<Value> {
    // Parse and strictly validate ALL register/value bounds BEFORE opening EC hardware.
    let parsed_ops = parse_ec_ops(&args.ops, args.word)?;

    let ec = ctx.ec().ok_or_else(|| {
        let detail = ctx
            .ec_init_error()
            .map(|e| format!(" ({})", e))
            .unwrap_or_default();
        CliError::Ec(format!(
            "Error opening Embedded Controller interface{}. Ensure PawnIO is installed (https://pawnio.eu/) and run with Administrator privileges.",
            detail
        ))
    })?;

    if parsed_ops.is_empty() {
        let dump = ec.dump()?;
        if !ctx.json {
            writeln!(
                ctx.out,
                "\n=== Embedded Controller Register Dump (256 Bytes) ===\n"
            )?;
            writeln!(
                ctx.out,
                "{}",
                format_ec_grid_with_color(&dump, None, ctx.color)
            )?;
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
                let name = ec_register_name(reg);
                if !ctx.json {
                    let name_tag = name.map(|n| format!(" [{}]", n)).unwrap_or_default();
                    writeln!(
                        ctx.out,
                        "EC Register [0x{:02X}]{}: 0x{:04X} ({} dec, 0b{:016b}) (Little-Endian)",
                        reg, name_tag, val, val, val
                    )?;
                }
                results.push(json!({
                    "op": "read",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "register_name": name,
                    "word": true,
                    "value": val,
                    "value_hex": format!("0x{:04X}", val),
                }));
            }
            EcOp::Read { reg, word: false } => {
                let val = ec.read_byte(reg)?;
                let name = ec_register_name(reg);
                if !ctx.json {
                    let name_tag = name.map(|n| format!(" [{}]", n)).unwrap_or_default();
                    writeln!(
                        ctx.out,
                        "EC Register [0x{:02X}]{}: 0x{:02X} ({} dec, 0b{:08b})",
                        reg, name_tag, val, val, val
                    )?;
                }
                results.push(json!({
                    "op": "read",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "register_name": name,
                    "word": false,
                    "value": val,
                    "value_hex": format!("0x{:02X}", val),
                }));
            }
            EcOp::WriteByte { reg, val } => {
                ec.write_byte(reg, val)?;
                let name = ec_register_name(reg);
                if !ctx.json {
                    let name_tag = name.map(|n| format!(" [{}]", n)).unwrap_or_default();
                    writeln!(
                        ctx.out,
                        "Wrote byte 0x{:02X} ({}, 0b{:08b}) to EC register 0x{:02X}{}.",
                        val, val, val, reg, name_tag
                    )?;
                }
                results.push(json!({
                    "op": "write",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "register_name": name,
                    "word": false,
                    "value": val,
                    "value_hex": format!("0x{:02X}", val),
                }));
            }
            EcOp::WriteWord { reg, val } => {
                ec.write_word(reg, val)?;
                let name = ec_register_name(reg);
                if !ctx.json {
                    let name_tag = name.map(|n| format!(" [{}]", n)).unwrap_or_default();
                    writeln!(
                        ctx.out,
                        "Wrote 16-bit word 0x{:04X} ({}, 0b{:016b}) to EC register 0x{:02X}{}.",
                        val, val, val, reg, name_tag
                    )?;
                }
                results.push(json!({
                    "op": "write",
                    "register": reg,
                    "register_hex": format!("0x{:02X}", reg),
                    "register_name": name,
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
            let raw_val = parse_u64_literal(rhs)?;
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
    if let Some(base) = trimmed.strip_suffix("(2)") {
        (base.trim(), true)
    } else if let Some(base) = trimmed
        .strip_suffix(":w")
        .or_else(|| trimmed.strip_suffix(":W"))
        .or_else(|| trimmed.strip_suffix(":word"))
        .or_else(|| trimmed.strip_suffix(":WORD"))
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
    let raw = if let Some(named) = resolve_named_ec_register(s) {
        u64::from(named)
    } else {
        parse_u64_literal(s)?
    };
    let max_reg = if word { 0xFE } else { 0xFF };
    if raw > max_reg {
        return Err(CliError::Ec(format!(
            "EC register {} (0x{:X}) out of range (0x00..=0x{:02X})",
            raw, raw, max_reg
        )));
    }
    Ok(raw as u8)
}

/// Parses hexadecimal (`0x`/`0X`), binary (`0b`/`0B`), or decimal unsigned 64-bit literals.
pub(crate) fn parse_u64_literal(s: &str) -> CliResult<u64> {
    let s = s.trim();
    if s.is_empty() {
        return Err(CliError::Ec("Empty EC register or value".into()));
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16)
            .map_err(|e| CliError::Ec(format!("Invalid hex value '{}': {}", s, e)))
    } else if let Some(bin) = s.strip_prefix("0b").or_else(|| s.strip_prefix("0B")) {
        u64::from_str_radix(bin, 2)
            .map_err(|e| CliError::Ec(format!("Invalid binary value '{}': {}", s, e)))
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

        // Word read at 0xFF would overflow 256-byte EC address space (both --word and (2) syntax)
        let e3 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0xFF".into()],
                word: true,
            },
        )
        .unwrap_err();
        assert_eq!(e3.exit_code(), 2);

        let e3b = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["0xFF(2)".into()],
                word: false,
            },
        )
        .unwrap_err();
        assert_eq!(e3b.exit_code(), 2);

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

        // Binary byte overflow (> 0b11111111)
        let e5 = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec!["OMCC=0b100000000".into()],
                word: false,
            },
        )
        .unwrap_err();
        assert_eq!(e5.exit_code(), 2);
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
        assert_eq!(ops[0]["register_name"], "CPUT");
        assert_eq!(ops[1]["value"], 3000);
        assert_eq!(ops[1]["word"], true);
        assert_eq!(ops[2]["op"], "write");
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x06);
    }

    #[test]
    fn test_ec_named_registers_paren2_word_and_binary_literals() {
        let mut regs = [0u8; 256];
        regs[0x57] = 63; // CPUT
        regs[0xB0] = 0xD0;
        regs[0xB1] = 0x07; // RPM1(2) = 2000 LE16
        regs[0xB7] = 51; // GPTM
        let ec = MockEc::new(regs);
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out.clone()),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec.clone()));

        let val = execute_ec_command(
            &mut ctx,
            &EcArgs {
                ops: vec![
                    "CPUT".into(),
                    "rpm1(2)".into(),
                    "0b10110111".into(), // 0xB7 = GPTM
                    "OMCC=0b00000110".into(),
                    "0x34(2)=0b0000000100101100".into(), // 300 LE16 -> 0x2C at 0x34, 0x01 at 0x35
                ],
                word: false,
            },
        )
        .unwrap();

        let ops = val["operations"].as_array().unwrap();
        assert_eq!(ops.len(), 5);
        assert_eq!(ops[0]["register"], 0x57);
        assert_eq!(ops[0]["value"], 63);
        assert_eq!(ops[1]["register"], 0xB0);
        assert_eq!(ops[1]["word"], true);
        assert_eq!(ops[1]["value"], 2000);
        assert_eq!(ops[2]["register"], 0xB7);
        assert_eq!(ops[2]["value"], 51);
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x06);
        assert_eq!(ec.regs.lock().unwrap()[0x34], 0x2C);
        assert_eq!(ec.regs.lock().unwrap()[0x35], 0x01);

        let text = out.as_string();
        assert!(text.contains("[CPUT]"));
        assert!(text.contains("[RPM1]"));
        assert!(text.contains("(Little-Endian)"));
        assert!(text.contains("[OMCC]"));
    }

    #[test]
    fn test_ec_named_registers_have_no_duplicates_and_smd0_smef_are_contiguous() {
        use std::collections::HashSet;
        let mut seen_names = HashSet::new();
        let mut seen_offsets = HashSet::new();
        for &(name, offset) in NAMED_EC_REGISTERS {
            assert!(
                seen_names.insert(name),
                "duplicate EC register name '{}'",
                name
            );
            assert!(
                seen_offsets.insert(offset),
                "duplicate EC register offset 0x{:02X} for '{}'",
                offset,
                name
            );
        }

        // Verify full 32-byte SMBus buffer SMD0..SMEF maps uniquely to 0x04..=0x23
        let hex_digits = "0123456789ABCDEF";
        for (i, ch) in hex_digits.chars().enumerate() {
            let smd = format!("SMD{}", ch);
            assert_eq!(resolve_named_ec_register(&smd), Some(0x04 + i as u8));
            let sme = format!("SME{}", ch);
            assert_eq!(resolve_named_ec_register(&sme), Some(0x14 + i as u8));
        }
        assert_eq!(resolve_named_ec_register("SMD0"), Some(0x04));
        assert_eq!(resolve_named_ec_register("SMD1"), Some(0x05));
        assert_eq!(resolve_named_ec_register("SME9"), Some(0x1D));
        assert_eq!(resolve_named_ec_register("SMEF"), Some(0x23));
    }
}
