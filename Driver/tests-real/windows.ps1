# Reads a volume made by Windows and compares every file. Uses a scratch virtual disk only.
param([string]$Bin)
$ErrorActionPreference = 'Stop'
$t = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
New-Item -ItemType Directory $t | Out-Null
$vhd = "$t\disk.vhd"
function Invoke-DiskPart([string[]]$lines) {
    $lines | Set-Content "$t\dp.txt" -Encoding ascii
    diskpart /s "$t\dp.txt" | Out-Host
    if ($LASTEXITCODE) { throw "diskpart failed" }
}
Invoke-DiskPart "create vdisk file=`"$vhd`" maximum=400 type=fixed", "attach vdisk", "create partition primary",
    "format fs=ntfs label=Pancake quick", "assign letter=P"
$offset = (Get-Partition -DriveLetter P).Offset
$p = 'P:'
$rng = [Random]::new(7)
function New-Bytes([int]$n) { $b = [byte[]]::new($n); $rng.NextBytes($b); , $b }
[IO.File]::WriteAllText("$p\small.txt", 'small')
[IO.File]::WriteAllBytes("$p\empty", [byte[]]::new(0))
[IO.File]::WriteAllBytes("$p\large.bin", (New-Bytes 20000000))
New-Item -ItemType Directory "$p\many", "$p\packed", "$p\a\b" | Out-Null
1..3000 | ForEach-Object { [IO.File]::WriteAllText("$p\many\file with a long name $_.txt", "file $_") }
New-Item -ItemType HardLink -Path "$p\a\b\link.txt" -Target "$p\small.txt" | Out-Null
compact /c "$p\packed" | Out-Null
[IO.File]::WriteAllText("$p\packed\numbers.txt", ((1..300000) -join "`n"))
[IO.File]::WriteAllBytes("$p\packed\random.bin", (New-Bytes 3000000))
[IO.File]::WriteAllBytes("$p\packed\mixed.bin", [byte[]]((New-Bytes 100000) + [byte[]]::new(900000) + (New-Bytes 70000)))
$f = [IO.File]::Create("$p\sparse.bin"); fsutil sparse setflag "$p\sparse.bin"
$f.Position = 30000000; $f.WriteByte(9); $f.Close()
$a = [IO.File]::Create("$p\pieces1"); $b = [IO.File]::Create("$p\pieces2")
1..400 | ForEach-Object { $x = New-Bytes 9000; $a.Write($x, 0, 9000); $a.Flush($true); $b.Write($x, 0, 5000); $b.Flush($true) }
$a.Close(); $b.Close()

function Get-Hashes([string]$root) {
    Get-ChildItem $root -Recurse -File | Where-Object FullName -NotMatch 'System Volume Information|RECYCLE' |
        ForEach-Object { $_.FullName.Substring($root.Length).TrimStart('\') + ' ' + (Get-FileHash $_.FullName).Hash } | Sort-Object
}
$want = Get-Hashes "$p\"
Invoke-DiskPart "select vdisk file=`"$vhd`"", "detach vdisk"
& $Bin info "$vhd@$offset"; if ($LASTEXITCODE) { throw 'info failed' }
& $Bin extract "$vhd@$offset" "$t\out"; if ($LASTEXITCODE) { throw 'extract failed' }
$got = Get-Hashes "$t\out"
if ($want.Count -lt 3009) { throw "only $($want.Count) test files" }
$diff = Compare-Object $want $got
if ($diff) { $diff | Select-Object -First 20 | Out-Host; throw 'files differ' }
"ok   $($want.Count) files from a Windows volume are identical"
