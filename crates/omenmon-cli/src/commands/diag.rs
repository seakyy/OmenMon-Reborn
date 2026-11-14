use crate::commands::probe::execute_probe_command;

pub fn execute_diag_command() -> anyhow::Result<()> {
    println!("# OmenMon Diagnostic Bundle\n");
    println!("- **OmenMon Reborn Version:** v{}", omenmon_core::version());
    println!("- **OS:** Windows");

    execute_probe_command()?;

    Ok(())
}
