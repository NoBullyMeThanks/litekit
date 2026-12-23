param([Parameter(Mandatory, Position=0, ValueFromRemainingArguments)][string[]]$Paths)
$ErrorActionPreference = 'Stop'

# 只查询强制完整性标签，避免解析随 Windows 语言变化的 icacls 文本。
Add-Type -TypeDefinition @"
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.AccessControl;

public static class LiteKitIntegrity {
    [DllImport("advapi32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern uint GetNamedSecurityInfoW(string path, int type, uint info,
        IntPtr owner, IntPtr group, IntPtr dacl, IntPtr sacl, out IntPtr descriptor);
    [DllImport("advapi32.dll")]
    private static extern uint GetSecurityDescriptorLength(IntPtr descriptor);
    [DllImport("kernel32.dll")]
    private static extern IntPtr LocalFree(IntPtr pointer);

    public static int Read(string path) {
        IntPtr descriptor;
        const uint LabelSecurityInformation = 0x10;
        uint error = GetNamedSecurityInfoW(path, 1, LabelSecurityInformation,
            IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, IntPtr.Zero, out descriptor);
        if (error != 0) throw new Win32Exception((int)error);
        try {
            var bytes = new byte[GetSecurityDescriptorLength(descriptor)];
            Marshal.Copy(descriptor, bytes, 0, bytes.Length);
            var acl = new RawSecurityDescriptor(bytes, 0).SystemAcl;
            if (acl != null) {
                foreach (GenericAce ace in acl) {
                    const int MandatoryLabel = 0x11;
                    if ((int)ace.AceType != MandatoryLabel || (ace.AceFlags & AceFlags.InheritOnly) != 0) continue;
                    var entry = new byte[ace.BinaryLength];
                    ace.GetBinaryForm(entry, 0);
                    var sid = new System.Security.Principal.SecurityIdentifier(entry, 8);
                    if (!sid.Value.StartsWith("S-1-16-")) throw new InvalidOperationException(sid.Value);
                    return int.Parse(sid.Value.Substring(7));
                }
            }
            return 8192; // Windows 将无标签的文件视为中等完整性。
        } finally {
            LocalFree(descriptor);
        }
    }
}
"@

foreach ($path in $Paths) {
    $item = Get-Item -LiteralPath $path -Force
    $level = [LiteKitIntegrity]::Read($item.FullName)
    if ($level -lt 8192) {
        throw "检测到低完整性（$level），禁止交付。请检查项目目录和上级目录的标签后重新打包：$($item.FullName)"
    }
    Write-Output "完整性检查通过（$level） $($item.FullName)"
}
