# Gives a Windows computer in the cloud a sound card, for the tests that need one: VB-CABLE, whose
# speaker is wired to its microphone. It installs a driver, so not for a computer somebody uses.
$ErrorActionPreference = 'Stop'

choco install vb-cable -y --no-progress | Out-Host
$driver = Join-Path $env:ChocolateyInstall 'lib\vb-cable\tools'
$setup = Get-ChildItem $driver -Recurse -Filter VBCABLE_Setup_x64.exe | Select-Object -First 1

# Windows asks whether to trust the driver's maker, and nobody is there to say yes.
$store = New-Object Security.Cryptography.X509Certificates.X509Store 'TrustedPublisher', 'LocalMachine'
$store.Open('ReadWrite')
Get-ChildItem $setup.Directory -Filter *.cat | Get-AuthenticodeSignature | Where-Object Status -eq Valid |
    ForEach-Object { $store.Add($_.SignerCertificate) }
$store.Close()
Start-Process $setup.FullName -ArgumentList '-i', '-h' -Wait

# A server keeps its sound off, and the microphone away from programs.
$access = 'SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone'
foreach ($key in "HKLM:\$access", "HKCU:\$access", "HKCU:\$access\NonPackaged") {
    New-Item $key -Force | Set-ItemProperty -Name Value -Value Allow
}
Set-Service Audiosrv -StartupType Automatic
Start-Service AudioEndpointBuilder, Audiosrv

$deadline = (Get-Date).AddSeconds(60)
do {
    Start-Sleep 1
    $ends = Get-PnpDevice -Class AudioEndpoint -Status OK -ErrorAction SilentlyContinue
} until (@($ends).Count -ge 2 -or (Get-Date) -gt $deadline)
$ends | Format-Table FriendlyName, InstanceId -AutoSize | Out-Host
if (@($ends).Count -lt 2) {
    Get-PnpDevice -Class MEDIA -ErrorAction SilentlyContinue | Format-List FriendlyName, Status, Problem | Out-Host
    Get-Service Audiosrv, AudioEndpointBuilder | Out-Host
    throw 'no speaker and microphone after a minute'
}
