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
[IO.File]::WriteAllBytes("$p\sparse.bin", [byte[]]::new(0)); fsutil sparse setflag "$p\sparse.bin"
if ($LASTEXITCODE) { throw 'could not make a sparse file' }
$f = [IO.File]::OpenWrite("$p\sparse.bin")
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

# Change files, then let Windows check the volume and read them back.
function Set-Part([string]$name, [int]$at, [byte[]]$data) {
    [IO.File]::WriteAllBytes("$t\part", $data)
    cmd /c "`"$Bin`" write `"$vhd@$offset`" `"$($name.Replace('\', '/'))`" $at < `"$t\part`""
    if ($LASTEXITCODE) { throw "writing to $name failed" }
    $copy = "$t\out\$name"
    $all = [IO.File]::ReadAllBytes($copy)
    if ($at + $data.Length -gt $all.Length) { [Array]::Resize([ref]$all, $at + $data.Length) }
    $data.CopyTo($all, $at); [IO.File]::WriteAllBytes($copy, $all)
}
Set-Part 'small.txt' 1 ([byte[]](77, 65))
Set-Part 'large.bin' 5000001 (New-Bytes 300000)
Set-Part 'pieces1' 4000 (New-Bytes 1000000)
# Make files larger: out of an empty one, out of a small one, after a gap, and in a large folder.
Set-Part 'empty' 0 (New-Bytes 3)
Set-Part 'empty' 3 (New-Bytes 70000)
Set-Part 'small.txt' 5 (New-Bytes 400)
Set-Part 'small.txt' 9000 (New-Bytes 5000)
Set-Part 'large.bin' 20000000 (New-Bytes 3000000)
Set-Part 'many\file with a long name 1234.txt' 2 (New-Bytes 20000)
# The other name of the same file.
Copy-Item "$t\out\small.txt" "$t\out\a\b\link.txt" -Force
# Create, delete and resize: enough to make the file table and an index larger.
$commands = [Collections.Generic.List[string]]::new()
function Add-Item([string]$path) { $commands.Add("create $path"); [IO.File]::WriteAllBytes("$t\out\$path", [byte[]]::new(0)) }
function Remove-One([string]$path) { $commands.Add("delete $path"); [IO.File]::Delete("$t\out\$path") }
function Set-Size([string]$path, [int]$size) {
    $commands.Add("resize $size $path"); $f = [IO.File]::OpenWrite("$t\out\$path"); $f.SetLength($size); $f.Close()
}
foreach ($d in 'new', 'new/inner', 'new/gone') { $commands.Add("folder $d"); [void][IO.Directory]::CreateDirectory("$t\out\$d") }
1..1500 | ForEach-Object { Add-Item "new/$_ a new file with a long name" }
for ($i = 1; $i -le 1500; $i += 3) { Remove-One "new/$i a new file with a long name" }
for ($i = 2; $i -le 3000; $i += 2) { Remove-One "many/file with a long name $i.txt" }
foreach ($f in 'pieces2', 'sparse.bin', 'packed/numbers.txt', 'a/b/link.txt') { Remove-One $f }
$commands.Add('delete new/gone'); [IO.Directory]::Delete("$t\out\new\gone")
Set-Size 'pieces1' 100; Set-Size 'large.bin' 0; Set-Size 'small.txt' 50000; Set-Size 'new/2 a new file with a long name' 7
function Move-One([string]$from, [string]$to) {
    $commands.Add("rename $from|$to"); if ([IO.File]::Exists("$t\out\$to") -and $from -ne $to) { [IO.File]::Delete("$t\out\$to") }
    [IO.Directory]::Move("$t\out\$from", "$t\out\$to")
}
Move-One 'new/5 a new file with a long name' 'new/6 a new file with a long name' # replaces it
Move-One 'small.txt' 'new/inner/small.txt'; Move-One 'new/inner' 'a/moved'
[IO.File]::WriteAllLines("$t\commands", $commands, [Text.UTF8Encoding]::new($false))
cmd /c "`"$Bin`" edit `"$vhd@$offset`" < `"$t\commands`""
if ($LASTEXITCODE) { throw 'creating and deleting failed' }
Set-Part 'new\3 a new file with a long name' 0 (New-Bytes 100000)
"ok   $($commands.Count) creates, deletes, moves and resizes"
$want = Get-Hashes "$t\out"
Invoke-DiskPart "select vdisk file=`"$vhd`"", "attach vdisk"
Start-Sleep 3
if (-not (Test-Path "$p\")) { Invoke-DiskPart "select vdisk file=`"$vhd`"", "select partition 1", "assign letter=P" }
if ((fsutil dirty query $p) -notmatch 'NOT Dirty') { throw 'Windows says the volume is dirty' }
chkdsk $p | Out-Host
if ($LASTEXITCODE) { throw "chkdsk found problems ($LASTEXITCODE)" }
$diff = Compare-Object $want (Get-Hashes "$p\")
if ($diff) { $diff | Select-Object -First 20 | Out-Host; throw 'files differ after writing' }
# Windows can go on from there.
[IO.File]::WriteAllText("$p\new\made by Windows", 'x'); [IO.File]::Delete("$p\new\500 a new file with a long name")
[IO.File]::AppendAllText("$p\new\2 a new file with a long name", 'more')
if ((Get-ChildItem "$p\new").Count -ne 999) { throw 'wrong number of new files' }
chkdsk $p | Out-Host
if ($LASTEXITCODE) { throw "chkdsk found problems after Windows changed files ($LASTEXITCODE)" }
Invoke-DiskPart "select vdisk file=`"$vhd`"", "detach vdisk"
"ok   chkdsk accepts the changed volume and every file is right"
