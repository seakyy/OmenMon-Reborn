use crate::args::CompletionsArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use serde_json::{Value, json};
use std::io::Write;

const SUBCOMMANDS: &[(&str, &str)] = &[
    ("bios", "Inspect or modify BIOS hardware settings"),
    ("ec", "Read, write, or dump Embedded Controller registers"),
    ("ecmon", "Live real-time terminal monitor of EC registers"),
    ("fan", "Cooling fan monitoring and manual setpoint controls"),
    ("probe", "Run full hardware probe report"),
    ("diag", "Generate comprehensive diagnostic bundle"),
    ("prog", "List, activate, import, or export fan programs"),
    ("task", "Manage Windows Scheduled Tasks (Gui, Key, Mux)"),
    ("run", "Run a headless background or scheduled task"),
    (
        "cal",
        "Run freeze-safe EC tachometer auto-calibration sweep",
    ),
    ("batcare", "Query or configure HP Battery Care charge limit"),
    ("gui", "Launch or control the OmenMon graphical interface"),
    ("man", "Read the embedded offline reference manual"),
    ("update", "Check for or install SHA-256 verified updates"),
    ("config", "Inspect or modify OmenMon.xml configuration"),
    ("display", "Control display refresh rate, standby, or color"),
    ("completions", "Generate shell completion scripts"),
];

const GLOBAL_FLAGS: &[&str] = &[
    "--json",
    "-j",
    "--verbose",
    "-v",
    "--no-color",
    "--config",
    "--help",
    "-h",
    "--version",
    "-V",
];

fn generate_powershell_completions() -> String {
    let mut out = String::new();
    out.push_str("# PowerShell argument completer for OmenMon Reborn CLI\n");
    out.push_str("# Usage: omenmon completions powershell | Out-String | Invoke-Expression\n");
    out.push_str("Register-ArgumentCompleter -Native -CommandName @('omenmon', 'omenmon.exe') -ScriptBlock {\n");
    out.push_str("    param($wordToComplete, $commandAst, $cursorPosition)\n");
    out.push_str("    $tokens = $commandAst.CommandElements | ForEach-Object { $_.Extent.Text }\n");
    out.push_str("    $subcommands = @(\n");
    for (name, desc) in SUBCOMMANDS {
        out.push_str(&format!(
            "        @{{ Name = '{}'; Desc = '{}' }}\n",
            name, desc
        ));
    }
    out.push_str("    )\n");
    out.push_str("    $globalFlags = @('--json', '-j', '--verbose', '-v', '--no-color', '--config', '--help', '-h', '--version', '-V')\n");
    out.push_str("    $subFlags = @{\n");
    out.push_str("        'bios' = @('--fanmode', '--fanmax', '--force', '--fanlevel', '--fantable', '--gpumode', '--gpupower', '--backlight', '--color', '--anim', '--pl1', '--pl4', '--plgpu', '--xmp', '--idle', '--with-serial')\n");
    out.push_str("        'ec' = @('--word', '-w', 'CPUT', 'GPTM', 'OMCC', 'XFCD', 'HPCM', 'RPM1', 'RPM3', 'SFAN')\n");
    out.push_str("        'ecmon' = @('--interval', '-i', '--count', '-c', '--timeout', '-t', '--save', '-s')\n");
    out.push_str("        'fan' = @('--mode', '-m', '--max', '--force', '--off', '--manual', '--countdown', '--level', '-l')\n");
    out.push_str("        'probe' = @('--with-serial', '--ec-diff', '--diff-ms', '--save')\n");
    out.push_str("        'diag' = @('--with-serial', '--ec-diff', '--diff-ms', '--save')\n");
    out.push_str("        'prog' = @('list', 'activate', 'import', 'export', '--once')\n");
    out.push_str("        'task' = @('list', 'add', 'remove', 'Gui', 'Key', 'Mux')\n");
    out.push_str("        'run' = @('Gui', 'Key', 'Mux', 'Prog')\n");
    out.push_str("        'cal' = @('--save', '--no-save', '--settle-ms')\n");
    out.push_str("        'batcare' = @('50%', '80%', '100%', 'on', 'off', '--password', '--password-stdin', '--legacy', '--list')\n");
    out.push_str("        'gui' = @('--show', '--hide', '--toggle', '--minimize', '--quit', '--key', '--fanmode', '--fanmax', 'show', 'hide', 'toggle', 'minimize', 'quit', 'key')\n");
    out.push_str("        'man' = @('--list', '--search', '--all', 'overview', 'bios', 'fan', 'ec', 'ecmon', 'prog', 'probe', 'diag', 'cal', 'batcare', 'task', 'run', 'gui', 'man', 'safety', 'exit-status', 'files', 'troubleshooting')\n");
    out.push_str("        'update' = @('check', 'install', '--prerelease', '--yes', '-y')\n");
    out.push_str("        'config' = @('path', 'get', 'set', 'reset', '--yes', '-y', 'offline-mode', 'auto-startup', 'temperature-unit', 'fan-mode', 'ec-fail-limit')\n");
    out.push_str("        'display' = @('status', 'refresh', 'off', 'reload-color', 'high', 'low', 'toggle', '--keep-awake')\n");
    out.push_str("        'completions' = @('powershell', 'bash', 'zsh')\n");
    out.push_str("    }\n");
    out.push_str("    $activeSub = $null\n");
    out.push_str("    for ($i = 1; $i -lt $tokens.Count; $i++) {\n");
    out.push_str("        $t = $tokens[$i].ToLowerInvariant()\n");
    out.push_str("        if ($subFlags.ContainsKey($t)) { $activeSub = $t; break }\n");
    out.push_str("    }\n");
    out.push_str("    if ($null -eq $activeSub) {\n");
    out.push_str("        foreach ($sc in $subcommands) {\n");
    out.push_str("            if ($sc.Name -like \"$wordToComplete*\") {\n");
    out.push_str("                [System.Management.Automation.CompletionResult]::new($sc.Name, $sc.Name, 'ParameterValue', $sc.Desc)\n");
    out.push_str("            }\n");
    out.push_str("        }\n");
    out.push_str("        foreach ($fl in $globalFlags) {\n");
    out.push_str("            if ($fl -like \"$wordToComplete*\") {\n");
    out.push_str("                [System.Management.Automation.CompletionResult]::new($fl, $fl, 'ParameterName', $fl)\n");
    out.push_str("            }\n");
    out.push_str("        }\n");
    out.push_str("    } else {\n");
    out.push_str("        $pool = $subFlags[$activeSub] + $globalFlags\n");
    out.push_str("        foreach ($item in $pool) {\n");
    out.push_str("            if ($item -like \"$wordToComplete*\") {\n");
    out.push_str("                [System.Management.Automation.CompletionResult]::new($item, $item, 'ParameterValue', $item)\n");
    out.push_str("            }\n");
    out.push_str("        }\n");
    out.push_str("    }\n");
    out.push_str("}\n");
    out
}

fn generate_bash_completions() -> String {
    let sub_list: Vec<&str> = SUBCOMMANDS.iter().map(|(n, _)| *n).collect();
    let global_list = GLOBAL_FLAGS.join(" ");
    format!(
        r#"# Bash completion for OmenMon Reborn CLI
# Usage: source <(omenmon completions bash)
_omenmon_completions() {{
    local cur prev cmd
    COMPREPLY=()
    cur="${{COMP_WORDS[COMP_CWORD]}}"
    prev="${{COMP_WORDS[COMP_CWORD-1]}}"
    cmd=""
    for ((i=1; i<COMP_CWORD; i++)); do
        case "${{COMP_WORDS[i]}}" in
            -*) ;;
            *) cmd="${{COMP_WORDS[i]}}"; break ;;
        esac
    done

    local global_flags="{global_list}"
    if [[ -z "$cmd" ]]; then
        COMPREPLY=( $(compgen -W "{subs} $global_flags" -- "$cur") )
        return 0
    fi

    case "$cmd" in
        bios) COMPREPLY=( $(compgen -W "--fanmode --fanmax --force --fanlevel --fantable --gpumode --gpupower --backlight --color --anim --pl1 --pl4 --plgpu --xmp --idle --with-serial $global_flags" -- "$cur") ) ;;
        ec) COMPREPLY=( $(compgen -W "--word -w CPUT GPTM OMCC XFCD HPCM RPM1 RPM3 SFAN $global_flags" -- "$cur") ) ;;
        ecmon) COMPREPLY=( $(compgen -W "--interval -i --count -c --timeout -t --save -s $global_flags" -- "$cur") ) ;;
        fan) COMPREPLY=( $(compgen -W "--mode -m --max --force --off --manual --countdown --level -l $global_flags" -- "$cur") ) ;;
        probe|diag) COMPREPLY=( $(compgen -W "--with-serial --ec-diff --diff-ms --save $global_flags" -- "$cur") ) ;;
        prog) COMPREPLY=( $(compgen -W "list activate import export --once $global_flags" -- "$cur") ) ;;
        task) COMPREPLY=( $(compgen -W "list add remove Gui Key Mux $global_flags" -- "$cur") ) ;;
        run) COMPREPLY=( $(compgen -W "Gui Key Mux Prog $global_flags" -- "$cur") ) ;;
        cal) COMPREPLY=( $(compgen -W "--save --no-save --settle-ms $global_flags" -- "$cur") ) ;;
        batcare) COMPREPLY=( $(compgen -W "50% 80% 100% on off --password --password-stdin --legacy --list $global_flags" -- "$cur") ) ;;
        gui) COMPREPLY=( $(compgen -W "--show --hide --toggle --minimize --quit --key --fanmode --fanmax show hide toggle minimize quit key $global_flags" -- "$cur") ) ;;
        man) COMPREPLY=( $(compgen -W "--list --search --all overview bios fan ec ecmon prog probe diag cal batcare task run gui man safety exit-status files troubleshooting $global_flags" -- "$cur") ) ;;
        update) COMPREPLY=( $(compgen -W "check install --prerelease --yes -y $global_flags" -- "$cur") ) ;;
        config) COMPREPLY=( $(compgen -W "path get set reset --yes -y offline-mode auto-startup temperature-unit fan-mode ec-fail-limit $global_flags" -- "$cur") ) ;;
        display) COMPREPLY=( $(compgen -W "status refresh off reload-color high low toggle --keep-awake $global_flags" -- "$cur") ) ;;
        completions) COMPREPLY=( $(compgen -W "powershell bash zsh" -- "$cur") ) ;;
        *) COMPREPLY=( $(compgen -W "$global_flags" -- "$cur") ) ;;
    esac
}}
complete -F _omenmon_completions omenmon omenmon.exe
"#,
        subs = sub_list.join(" "),
        global_list = global_list,
    )
}

fn generate_zsh_completions() -> String {
    let mut out = String::new();
    out.push_str("#compdef omenmon omenmon.exe\n");
    out.push_str("# Zsh completion for OmenMon Reborn CLI\n");
    out.push_str("_omenmon() {\n");
    out.push_str("    local -a commands\n");
    out.push_str("    commands=(\n");
    for (name, desc) in SUBCOMMANDS {
        out.push_str(&format!("        '{}:{}'\n", name, desc));
    }
    out.push_str("    )\n");
    out.push_str("    _arguments -C \\\n");
    out.push_str("        '(-j --json)'{-j,--json}'[Output JSON]' \\\n");
    out.push_str("        '(-v --verbose)'{-v,--verbose}'[Verbose logging]' \\\n");
    out.push_str("        '--no-color[Disable ANSI colors]' \\\n");
    out.push_str("        '--config[Override config path]:file:_files' \\\n");
    out.push_str("        '1: :->cmds' \\\n");
    out.push_str("        '*::arg:->args'\n");
    out.push_str("    case \"$state\" in\n");
    out.push_str("        cmds) _describe -t commands 'omenmon command' commands ;;\n");
    out.push_str("        args)\n");
    out.push_str("            case \"$line[1]\" in\n");
    out.push_str("                update) _values 'action' check install --prerelease --yes ;;\n");
    out.push_str("                config) _values 'action' path get set reset --yes ;;\n");
    out.push_str(
        "                display) _values 'action' status refresh off reload-color high low toggle ;;\n",
    );
    out.push_str("                completions) _values 'shell' powershell bash zsh ;;\n");
    out.push_str(
        "                gui) _values 'action' show hide toggle minimize quit key --show --hide --toggle --minimize --quit --key ;;\n",
    );
    out.push_str("                task) _values 'action' list add remove Gui Key Mux ;;\n");
    out.push_str("                run) _values 'task' Gui Key Mux Prog ;;\n");
    out.push_str("            esac\n");
    out.push_str("            ;;\n");
    out.push_str("    esac\n");
    out.push_str("}\n");
    out.push_str("compdef _omenmon omenmon omenmon.exe\n");
    out
}

pub fn execute_completions_command(
    ctx: &mut CliContext,
    args: &CompletionsArgs,
) -> CliResult<Value> {
    let (shell, script) = match args.shell.trim().to_ascii_lowercase().as_str() {
        "powershell" | "pwsh" | "ps" => ("powershell", generate_powershell_completions()),
        "bash" => ("bash", generate_bash_completions()),
        "zsh" => ("zsh", generate_zsh_completions()),
        other => {
            return Err(CliError::Usage(format!(
                "Unsupported shell '{}'. Supported shells: powershell, bash, zsh",
                other
            )));
        }
    };

    if !ctx.json {
        write!(ctx.out, "{}", script)?;
    }

    Ok(json!({
        "shell": shell,
        "script": script,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};

    #[test]
    fn test_completions_generates_powershell_bash_and_zsh_scripts() {
        for (shell, marker) in [
            ("powershell", "Register-ArgumentCompleter"),
            ("bash", "_omenmon_completions"),
            ("zsh", "#compdef omenmon"),
        ] {
            let out = SharedBuffer::new();
            let mut ctx = CliContext::mock(
                MockTaskBackend::new(),
                Box::new(out.clone()),
                Box::new(SharedBuffer::new()),
            );
            let val = execute_completions_command(
                &mut ctx,
                &CompletionsArgs {
                    shell: shell.into(),
                },
            )
            .unwrap();
            let text = out.as_string();
            assert!(text.len() > 200, "shell={} too short", shell);
            assert!(text.contains(marker), "shell={} missing marker", shell);
            assert!(text.contains("config"), "shell={} missing config", shell);
            assert!(text.contains("update"), "shell={} missing update", shell);
            assert!(text.contains("display"), "shell={} missing display", shell);
            assert_eq!(val["shell"], shell);
        }
    }

    #[test]
    fn test_completions_rejects_unknown_shell_with_exit_2() {
        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        );
        let err = execute_completions_command(
            &mut ctx,
            &CompletionsArgs {
                shell: "fish".into(),
            },
        )
        .unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }
}
