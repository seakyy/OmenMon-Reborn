use crate::args::EcmonArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use crate::format::format_ec_grid;
use serde_json::{json, Value};
use std::io::Write;
use std::time::Duration;

pub fn execute_ecmon_command(ctx: &mut CliContext, args: &EcmonArgs) -> CliResult<Value> {
    if args.interval == 0 {
        return Err(CliError::Usage(
            "EC monitor interval must be greater than 0 ms".into(),
        ));
    }

    let ec = ctx.ec().ok_or_else(|| {
        CliError::Ec(
            "Error opening Embedded Controller interface. Ensure PawnIO is installed and run with Administrator privileges.".into(),
        )
    })?;

    if !ctx.json {
        writeln!(
            ctx.out,
            "Starting live Embedded Controller monitor (interval: {} ms). Press Ctrl+C to exit.\n",
            args.interval
        )?;
    }

    let mut previous_dump: Option<[u8; 256]> = None;
    let mut samples = Vec::new();
    let mut iteration: u64 = 0;

    loop {
        if let Some(limit) = args.count
            && iteration >= limit
        {
            break;
        }
        iteration += 1;

        match ec.dump() {
            Ok(current_dump) => {
                let mut changed = Vec::new();
                if let Some(prev) = previous_dump {
                    for idx in 0..256 {
                        if prev[idx] != current_dump[idx] {
                            changed.push(json!({
                                "register": idx,
                                "register_hex": format!("0x{:02X}", idx),
                                "before": prev[idx],
                                "after": current_dump[idx],
                            }));
                        }
                    }
                }

                if ctx.json {
                    let sample = json!({
                        "iteration": iteration,
                        "changed": changed,
                        "dump": current_dump.to_vec(),
                    });
                    if args.count.is_some() {
                        samples.push(sample);
                    } else {
                        writeln!(ctx.out, "{}", serde_json::to_string(&sample)?)?;
                        let _ = ctx.out.flush();
                    }
                } else {
                    write!(ctx.out, "\x1B[2J\x1B[1;1H")?;
                    writeln!(
                        ctx.out,
                        "=== Embedded Controller Live Monitor === (Updated every {} ms)\n",
                        args.interval
                    )?;
                    writeln!(
                        ctx.out,
                        "{}",
                        format_ec_grid(&current_dump, previous_dump.as_ref())
                    )?;
                    let _ = ctx.out.flush();
                }

                previous_dump = Some(current_dump);
            }
            Err(e) => {
                if args.count.is_some() {
                    return Err(CliError::from(e));
                }
                writeln!(ctx.err, "Error reading EC: {}", e)?;
            }
        }

        if let Some(limit) = args.count
            && iteration >= limit
        {
            break;
        }

        ctx.clock.sleep(Duration::from_millis(args.interval));
    }

    Ok(json!({
        "interval_ms": args.interval,
        "iterations": iteration,
        "samples": samples,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{InstantClock, MockEc, MockTaskBackend, SharedBuffer};

    #[test]
    fn test_ecmon_bounded_iterations_and_json() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        let ec = MockEc::new(regs);
        let out = SharedBuffer::new();
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(out),
            Box::new(SharedBuffer::new()),
        )
        .with_ec(Some(ec))
        .with_clock(InstantClock::new())
        .with_json(true);

        let val = execute_ecmon_command(
            &mut ctx,
            &EcmonArgs {
                interval: 250,
                count: Some(2),
            },
        )
        .unwrap();

        assert_eq!(val["iterations"], 2);
        assert_eq!(val["samples"].as_array().unwrap().len(), 2);
    }
}
