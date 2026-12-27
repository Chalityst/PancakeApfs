# More checks by Windows, on scratch virtual disks only.
#   power   Repairs volumes on which the power failed while the driver was changing them.
#   large   Changes files behind the first 700 GB of a 1 TB volume.
#   make    Makes a volume for macOS to change (OUT\disk.vhd, OUT\offset).
#   check   Checks what macOS made of it (the same files, and OUT\sums with what should be in `test`).
# BIN must be built with `--features record`.
param([string]$Mode, [string]$Bin, [string]$Out)
$ErrorActionPreference = 'Stop'
$t = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $t | Out-Null
if ($Out) { $Out = [IO.Path]::GetFullPath($Out) }
$replay = "$PSScriptRoot\replay.py"
$p = 'P:'
function Invoke-DiskPart([string[]]$lines) {
    $lines | Set-Content "$t\dp.txt" -Encoding ascii
    $text = diskpart /s "$t\dp.txt"
    if ($LASTEXITCODE) { $text | Out-Host; throw 'diskpart failed' }
}
function New-Disk([string]$file, [int]$megabytes, [string]$type) {
    Invoke-DiskPart "create vdisk file=`"$file`" maximum=$megabytes type=$type", 'attach vdisk', 'create partition primary',
        'format fs=ntfs label=Pancake quick', 'assign letter=P'
}
function Mount-Disk([string]$file) {
    Invoke-DiskPart "select vdisk file=`"$file`"", 'attach vdisk'
    for ($i = 0; $i -lt 20 -and -not (Test-Path "$p\"); $i++) { Start-Sleep -Milliseconds 250 }
    if (-not (Test-Path "$p\")) { Invoke-DiskPart "select vdisk file=`"$file`"", 'select partition 1', 'assign letter=P' }
}
function Dismount-Disk([string]$file) { Invoke-DiskPart "select vdisk file=`"$file`"", 'detach vdisk' }
function Test-Dirty { (fsutil dirty query $p) -notmatch 'NOT Dirty' }
function Test-Volume([string]$when) {
    $text = chkdsk $p
    if ($LASTEXITCODE) { $text | Out-Host; throw "chkdsk found problems $when ($LASTEXITCODE)" }
}
function Get-Sums([string]$root) {
    $sums = @{}
    Get-ChildItem -LiteralPath $root -Recurse -File | Where-Object FullName -NotMatch 'System Volume Information|RECYCLE' |
        ForEach-Object { $sums[$_.FullName.Substring($root.Length).TrimStart('\').Replace('\', '/')] = (Get-FileHash -LiteralPath $_.FullName).Hash }
    $sums
}
function Compare-Sums($want, $got) {
    foreach ($name in $want.Keys) { if ($got[$name] -ne $want[$name]) { throw "$name is missing or wrong" } }
}
$rng = [Random]::new(3)
function New-Bytes([int]$n) { $b = [byte[]]::new($n); $rng.NextBytes($b); , $b }
function Invoke-Edit([string]$raw, [string[]]$lines) {
    [IO.File]::WriteAllLines("$t\commands", $lines, [Text.UTF8Encoding]::new($false))
    cmd /c "`"$Bin`" edit `"$raw`" < `"$t\commands`""
    if ($LASTEXITCODE) { throw 'editing failed' }
}
function New-Raw([string]$vhd, [string]$raw) {
    [IO.File]::WriteAllBytes($raw, [byte[]]::new(0)); fsutil sparse setflag $raw
    if ($LASTEXITCODE) { throw 'no sparse files here' }
    python $replay unpack $vhd $raw
    if ($LASTEXITCODE) { throw 'unpacking failed' }
}
function Add-Folders([bool]$journal = $true) {
    New-Item -ItemType Directory "$p\many", "$p\quiet" | Out-Null
    1..1500 | ForEach-Object { [IO.File]::WriteAllText("$p\many\file with a long name $_.txt", "file $_") }
    1..100 | ForEach-Object { [IO.File]::WriteAllBytes("$p\quiet\$_", (New-Bytes 9000)) }
    [IO.File]::WriteAllBytes("$p\large.bin", (New-Bytes 5000000))
    if (-not $journal) { return }
    # The list of changes that Windows keeps on most real drives.
    fsutil usn createjournal m=33554432 a=4194304 $p | Out-Null
    if ($LASTEXITCODE) { throw 'no change journal' }
    [IO.File]::WriteAllText("$p\listed.txt", 'listed')
}
function Get-Journal {
    $text = fsutil usn queryjournal $p
    if ($LASTEXITCODE) { $text | Out-Host; throw 'the change journal is gone' }
    $numbers = @($text | Select-String '0x([0-9a-f]+)' | ForEach-Object { [Convert]::ToUInt64($_.Matches[0].Groups[1].Value, 16) })
    # The first four: identity, first position, next position, lowest valid position.
    [pscustomobject]@{ Id = $numbers[0]; First = $numbers[1]; Next = $numbers[2]; Lowest = $numbers[3]; Text = $text }
}

if ($Mode -eq 'power') {
    New-Disk "$t\base.vhd" 200 'expandable'
    Add-Folders
    $offset = (Get-Partition -DriveLetter P).Offset
    $before = Get-Sums "$p\"
    Dismount-Disk "$t\base.vhd"
    New-Raw "$t\base.vhd" "$t\raw"
    $lines = [Collections.Generic.List[string]]::new(); $touched = @{}
    $lines.Add('folder new')
    1..300 | ForEach-Object {
        $lines.Add("create new/$_ a new file with a long name")
        $name = "many/file with a long name $($_ * 3).txt"; $touched[$name] = 1; $lines.Add("delete $name")
        if ($_ % 3 -eq 0) { $name = "many/file with a long name $($_ * 3 + 1).txt"; $touched[$name] = 1; $lines.Add("rename $name|new/moved $_") }
        if ($_ % 5 -eq 0) { $lines.Add("resize $($_ * 900) new/$_ a new file with a long name") }
    }
    $env:PANCAKE_RECORD = "$t\record"
    Invoke-Edit "$t\raw@$offset" $lines
    $env:PANCAKE_RECORD = $null
    $untouched = @{}; $before.Keys | Where-Object { -not $touched[$_] } | ForEach-Object { $untouched[$_] = $before[$_] }
    $damaged = 0
    foreach ($seed in 1..16) {
        $env:TEAR = if ($seed % 2) { 4096 } else { 512 }
        Copy-Item "$t\base.vhd" "$t\crash.vhd"
        $what = python $replay apply "$t\crash.vhd" "$t\record" $seed
        if ($LASTEXITCODE) { throw 'replay failed' }
        Mount-Disk "$t\crash.vhd"
        $dirty = Test-Dirty
        chkdsk $p | Out-Null
        $problems = $LASTEXITCODE -ne 0
        if ($problems) { $damaged++ }
        if ($problems -and -not $dirty) { throw "seed ${seed}: problems, but Windows was not told to check" }
        $text = chkdsk $p /f /x
        if ($LASTEXITCODE -gt 2) { $text | Out-Host; throw "seed ${seed}: chkdsk could not repair ($LASTEXITCODE)" }
        Test-Volume "after its own repair, seed $seed"
        if (Test-Dirty) { throw "seed ${seed}: still dirty after the repair" }
        $after = Get-Sums "$p\"
        Compare-Sums $untouched $after
        # A file that was being moved must be in one of the two places.
        3..300 | Where-Object { $_ % 3 -eq 0 } | ForEach-Object {
            $old = "many/file with a long name $($_ * 3 + 1).txt"
            if ($after[$old] -ne $before[$old] -and $after["new/moved $_"] -ne $before[$old]) { throw "seed ${seed}: $old got lost" }
        }
        $lost = @(Get-ChildItem "$p\found.*" -Force -Directory | Get-ChildItem -Force -Recurse).Count
        "ok   seed ${seed}, pages of $($env:TEAR): $what; marked: $dirty, problems: $problems, in lost and found: $lost"
        Dismount-Disk "$t\crash.vhd"; Remove-Item "$t\crash.vhd"
    }
    if (-not $damaged) { throw 'no power failure left any problem, so this did not test repairs' }
    "ok   Windows repaired every volume and all $($untouched.Count) other files are right"
}

if ($Mode -eq 'large') {
    New-Disk "$t\large.vhd" 1000000 'expandable'
    Add-Folders $false # its journal would leave free space near the start
    # Fill the volume, without writing anything, and then free only space that is far into it.
    New-Item -ItemType Directory "$p\filler" | Out-Null
    foreach ($size in 700e9, 50e9, 10e9, 1e9, 100e6, 10e6) {
        for ($i = 0; $i -lt 40; $i++) {
            fsutil file createnew "$p\filler\$size-$i" ([long]$size) | Out-Null
            if ($LASTEXITCODE) { break }
        }
    }
    $global:LASTEXITCODE = 0
    $far = Get-ChildItem "$p\filler" | Where-Object Length -EQ 10000000000 | Where-Object {
        $all = [regex]::Matches((fsutil file queryextents $_.FullName | Out-String), 'LCN:\s*0x([0-9a-f]+)')
        $all.Count -and -not ($all | Where-Object { [Convert]::ToInt64($_.Groups[1].Value, 16) * 4096 -lt 700000000000 })
    } | Select-Object -First 1
    if (-not $far) { throw 'no filler is far into the volume' }
    Remove-Item $far.FullName
    $offset = (Get-Partition -DriveLetter P).Offset
    $want = @{}; 'many', 'quiet' | ForEach-Object { $d = $_; (Get-Sums "$p\$d").GetEnumerator() | ForEach-Object { $want["$d/$($_.Key)"] = $_.Value } }
    Dismount-Disk "$t\large.vhd"
    New-Raw "$t\large.vhd" "$t\raw"
    & $Bin info "$t\raw@$offset"
    $data = New-Bytes 40000000; [IO.File]::WriteAllBytes("$t\data", $data)
    $lines = @('folder new') + (1..1500 | ForEach-Object { "create new/$_ a new file with a long name" }) +
        (1..700 | ForEach-Object { "delete many/file with a long name $($_ * 2).txt" })
    1..700 | ForEach-Object { $want.Remove("many/file with a long name $($_ * 2).txt") }
    $env:PANCAKE_RECORD = "$t\record1"; Invoke-Edit "$t\raw@$offset" $lines
    $env:PANCAKE_RECORD = "$t\record2"; cmd /c "`"$Bin`" write `"$t\raw@$offset`" `"new/2 a new file with a long name`" 0 < `"$t\data`""
    if ($LASTEXITCODE) { throw 'writing failed' }
    $env:PANCAKE_RECORD = $null
    foreach ($n in 1, 2) { python $replay apply "$t\large.vhd" "$t\record$n"; if ($LASTEXITCODE) { throw 'replay failed' } }
    Mount-Disk "$t\large.vhd"
    if (Test-Dirty) { throw 'dirty' }
    Test-Volume 'on the large volume'
    $where = fsutil file queryextents "$p\new\2 a new file with a long name" | Out-String
    $where
    if ($where -notmatch 'LCN:\s*0x([0-9a-f]+)' -or [Convert]::ToInt64($Matches[1], 16) * 4096 -lt 700000000000) { throw 'the new data is not far into the volume' }
    if ((Get-FileHash "$p\new\2 a new file with a long name").Hash -ne (Get-FileHash "$t\data").Hash) { throw 'the data is wrong' }
    if ((Get-ChildItem "$p\new").Count -ne 1500) { throw 'wrong number of new files' }
    $got = @{}; 'many', 'quiet' | ForEach-Object { $d = $_; (Get-Sums "$p\$d").GetEnumerator() | ForEach-Object { $got["$d/$($_.Key)"] = $_.Value } }
    if ($got.Count -ne $want.Count) { throw 'wrong number of old files' }
    Compare-Sums $want $got
    Dismount-Disk "$t\large.vhd"
    'ok   chkdsk accepts the 1 TB volume and every file is right'
}

if ($Mode -eq 'make') {
    New-Item -ItemType Directory $Out -Force | Out-Null
    New-Disk "$Out\disk.vhd" 300 'fixed'
    Add-Folders
    [IO.File]::WriteAllText("$Out\journal", (Get-Journal).Id)
    (Get-Journal).Text
    [IO.File]::WriteAllText("$Out\offset", (Get-Partition -DriveLetter P).Offset)
    Dismount-Disk "$Out\disk.vhd"
}

if ($Mode -eq 'check') {
    Mount-Disk "$Out\disk.vhd"
    if (Test-Dirty) { throw 'dirty' }
    Test-Volume 'after macOS changed it'
    $got = Get-Sums "$p\test"
    $want = @{}
    [IO.File]::ReadAllLines("$Out\sums") | ForEach-Object { $want[$_.Substring(66)] = $_.Substring(0, 64) }
    if ($want.Count -lt 700 -or $got.Count -ne $want.Count) { throw "$($got.Count) files, not $($want.Count)" }
    Compare-Sums $want $got
    if (@(Get-ChildItem "$p\many").Count -ne 1500) { throw 'files are missing in the other folder' }
    $journal = Get-Journal; $journal.Text
    if ($journal.Id -eq [uint64][IO.File]::ReadAllText("$Out\journal")) { throw 'the change journal does not show that changes are missing' }
    if ($journal.Lowest -gt $journal.Next) { throw 'the change journal is wrong' }
    [IO.File]::WriteAllText("$p\made by Windows.txt", 'x')
    $read = fsutil usn readjournal $p startusn=$($journal.Lowest) | Out-String
    if ($LASTEXITCODE -or $read -notmatch 'made by Windows') { throw 'Windows does not continue the change journal' }
    Test-Volume 'after Windows went on'
    'ok   the change journal has a new identity and Windows continues it'
    Dismount-Disk "$Out\disk.vhd"
    "ok   chkdsk accepts what macOS changed through a mount, and all $($want.Count) files are right"
}
