<#
.SYNOPSIS
    Elevated MSI uninstall cleanup helper for OmenMon Reborn.
.DESCRIPTION
    Invoked by the WiX v4 MSI installer on full uninstall (REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE)
    before RemoveFiles. Cleanly stops a running GUI instance, removes OmenMon Windows Scheduled Tasks
    (OmenMon, OmenMon Key, OmenMon Mux), and removes OmenMon permanent WMI root\subscription event
    bindings, consumers, and filters without failing uninstall if any item is already absent.
#>
[CmdletBinding()]
param()

$ErrorActionPreference = "SilentlyContinue"
$ProgressPreference = "SilentlyContinue"

# 1. Gracefully request a running OmenMon GUI instance to restore fans and exit.
try {
    $scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
    $cliExe = Join-Path $scriptDir "omenmon.exe"
    if (Test-Path -LiteralPath $cliExe) {
        $proc = Start-Process -FilePath $cliExe -ArgumentList @("gui", "--quit") -WindowStyle Hidden -PassThru
        if ($proc) {
            $null = $proc.WaitForExit(3000)
        }
    }
} catch {
    # Best-effort only; never fail uninstall.
}

# 2. Remove elevated Windows Task Scheduler tasks registered by OmenMon.
$schtasks = Join-Path $env:SystemRoot "System32\schtasks.exe"
if (Test-Path -LiteralPath $schtasks) {
    foreach ($taskName in @("OmenMon", "OmenMon Key", "OmenMon Mux")) {
        try {
            & $schtasks /Delete /TN $taskName /F 2>$null | Out-Null
        } catch {
            # Task may not exist; ignore.
        }
    }
}

# 3. Remove permanent WMI event subscriptions under root\subscription created for OmenMon Key/Mux.
try {
    $bindings = Get-CimInstance -Namespace "root\subscription" -ClassName "__FilterToConsumerBinding" -ErrorAction SilentlyContinue |
        Where-Object {
            ($_.Filter -and $_.Filter.ToString() -match "OmenMon") -or
            ($_.Consumer -and $_.Consumer.ToString() -match "OmenMon")
        }
    foreach ($binding in $bindings) {
        Remove-CimInstance -InputObject $binding -ErrorAction SilentlyContinue
    }

    $consumers = Get-CimInstance -Namespace "root\subscription" -ClassName "CommandLineEventConsumer" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like "OmenMon*" }
    foreach ($consumer in $consumers) {
        Remove-CimInstance -InputObject $consumer -ErrorAction SilentlyContinue
    }

    $filters = Get-CimInstance -Namespace "root\subscription" -ClassName "__EventFilter" -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -like "OmenMon*" }
    foreach ($filter in $filters) {
        Remove-CimInstance -InputObject $filter -ErrorAction SilentlyContinue
    }
} catch {
    # Fallback to WMI cmdlets if CIM is unavailable.
    try {
        Get-WmiObject -Namespace "root\subscription" -Class "__FilterToConsumerBinding" -ErrorAction SilentlyContinue |
            Where-Object { $_.Filter -match "OmenMon" -or $_.Consumer -match "OmenMon" } |
            ForEach-Object { $_.Delete() }
        Get-WmiObject -Namespace "root\subscription" -Class "CommandLineEventConsumer" -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -like "OmenMon*" } |
            ForEach-Object { $_.Delete() }
        Get-WmiObject -Namespace "root\subscription" -Class "__EventFilter" -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -like "OmenMon*" } |
            ForEach-Object { $_.Delete() }
    } catch {
        # Best-effort only.
    }
}

exit 0
