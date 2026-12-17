# Grants a user write permission on the Vijeo-Designer 6.3 "Import Extension" registry key (run as Administrator).
#
# INDEFileManager.dll (FUN_6343d1a7) opens "Import Extension" and each subkey with 0x2001F access (read +
# SetValue + CreateSubKey). From a non-elevated Vijeo-Frame that open fails with ERROR_ACCESS_DENIED and the
# registered extension (tools\import_extension_xml.reg) ends up with no extensions or filter: Import Project only
# accepts .vdz. With this permission on the key (inherited by its subkeys) the extension works.
#
# Usage:  powershell -ExecutionPolicy Bypass -File tools\import_extension_acl.ps1 [-User DOMAIN\user]
# Undo:   powershell -ExecutionPolicy Bypass -File tools\import_extension_acl.ps1 -Remove
param(
  [string]$User = "$env:USERDOMAIN\$env:USERNAME",
  [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$key = 'HKLM:\SOFTWARE\WOW6432Node\Schneider Electric\Vijeo-Designer63\Vijeo-Frame\Import Extension'
if (-not (Test-Path $key)) { throw "$key does not exist: apply tools\import_extension_xml.reg first" }
$rights = [System.Security.AccessControl.RegistryRights]'ReadKey, SetValue, CreateSubKey'
$rule = New-Object System.Security.AccessControl.RegistryAccessRule($User, $rights, 'ContainerInherit', 'None', 'Allow')
$acl = Get-Acl $key
if ($Remove) { [void]$acl.RemoveAccessRule($rule) } else { $acl.AddAccessRule($rule) }
Set-Acl -Path $key -AclObject $acl
(Get-Acl $key).Access | Where-Object { $_.IdentityReference -like "*$($User.Split('\')[-1])*" } | Format-Table IdentityReference, RegistryRights, InheritanceFlags -AutoSize
