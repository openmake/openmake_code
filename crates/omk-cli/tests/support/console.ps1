# Drives a program in its own Windows console: injects key events and reads the row at the cursor.
# The program needs a real console as stdin, and the Rust tests may not use unsafe code to make one.
#   stdin  "keys <hex> <hex> ..." -> stdout "<events waiting in the console>"
#   stdin  "row"                  -> stdout the text of the row at the cursor, non-ASCII as "?"
param([string]$Exe, [string]$Arg, [string]$Dir)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class Con {
    [StructLayout(LayoutKind.Sequential)]
    public struct Key { public ushort Type; public ushort Pad; public int Down; public ushort Repeat; public ushort Vk; public ushort Scan; public ushort Ch; public uint State; }
    [StructLayout(LayoutKind.Sequential)]
    public struct Coord { public short X; public short Y; }
    [StructLayout(LayoutKind.Sequential)]
    public struct Info { public Coord Size; public Coord Cursor; public ushort Attr; public short L; public short T; public short R; public short B; public Coord Max; }
    [DllImport("kernel32", SetLastError = true)] static extern bool FreeConsole();
    [DllImport("kernel32", SetLastError = true)] static extern bool AttachConsole(uint pid);
    [DllImport("kernel32", SetLastError = true, CharSet = CharSet.Unicode)] static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr sec, uint how, uint flags, IntPtr t);
    [DllImport("kernel32", SetLastError = true)] static extern bool WriteConsoleInputW(IntPtr h, Key[] k, uint n, out uint done);
    [DllImport("kernel32", SetLastError = true)] static extern bool GetNumberOfConsoleInputEvents(IntPtr h, out uint n);
    [DllImport("kernel32", SetLastError = true)] static extern bool GetConsoleScreenBufferInfo(IntPtr h, out Info i);
    [DllImport("kernel32", SetLastError = true, CharSet = CharSet.Unicode)] static extern bool ReadConsoleOutputCharacterW(IntPtr h, [Out] char[] c, uint n, Coord at, out uint done);
    static IntPtr input, output;
    static void Check(bool ok, string what) { if (!ok) throw new Exception(what + ": " + Marshal.GetLastWin32Error()); }
    public static bool Attach(uint pid) {
        FreeConsole();
        if (!AttachConsole(pid)) return false;
        input = CreateFileW("CONIN$", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        output = CreateFileW("CONOUT$", 0xC0000000, 3, IntPtr.Zero, 3, 0, IntPtr.Zero);
        Check(input != new IntPtr(-1) && output != new IntPtr(-1), "open console");
        return true;
    }
    public static uint Type(ushort[] chars) {
        foreach (ushort c in chars) {
            Key k = new Key { Type = 1, Down = 1, Repeat = 1, Vk = (ushort)Char.ToUpperInvariant((char)c), Ch = c };
            Key up = k; up.Down = 0;
            uint done;
            Check(WriteConsoleInputW(input, new Key[] { k, up }, 2, out done) && done == 2, "write input");
        }
        uint n;
        Check(GetNumberOfConsoleInputEvents(input, out n), "count input");
        return n;
    }
    public static string Row() {
        Info i; uint done;
        Check(GetConsoleScreenBufferInfo(output, out i), "screen info");
        char[] c = new char[i.Size.X];
        Check(ReadConsoleOutputCharacterW(output, c, (uint)c.Length, new Coord { X = 0, Y = i.Cursor.Y }, out done), "read screen");
        return new string(c, 0, (int)done);
    }
}
'@
# Taken before the console changes: both are pipes to the test.
$in = New-Object IO.StreamReader([Console]::OpenStandardInput())
$out = New-Object IO.StreamWriter([Console]::OpenStandardOutput())
$out.AutoFlush = $true
# No redirection: the program gets a new console and its handles.
$p = Start-Process -FilePath $Exe -ArgumentList $Arg -WorkingDirectory $Dir -PassThru
try {
    $end = (Get-Date).AddSeconds(20)
    while (-not [Con]::Attach([uint32]$p.Id)) {
        if ($p.HasExited -or (Get-Date) -gt $end) { throw "no console for the program (exited: $($p.HasExited))" }
        Start-Sleep -Milliseconds 50
    }
    $out.WriteLine('ready')
    while ($null -ne ($line = $in.ReadLine())) {
        $verb, $rest = $line -split ' ', 2
        if ($verb -eq 'keys') {
            $out.WriteLine([Con]::Type([uint16[]]($rest -split ' ' | ForEach-Object { [Convert]::ToUInt16($_, 16) })))
        } else {
            $out.WriteLine([regex]::Replace([Con]::Row(), '[^ -~]', '?'))
        }
    }
} finally {
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
}
