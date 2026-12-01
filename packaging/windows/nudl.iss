; SPDX-License-Identifier: AGPL-3.0-or-later
;
; nudl's Windows installer (Inno Setup 6), after Breadslicer's: `scripts/release.sh` compiles it from a folder
; with nudl-gui.exe, nudl.exe, nudl-bridge.exe, the Visual C++ runtime beside them, LICENSE.md and NOTICE.
;
;   ISCC.exe /DAppVersion=0.1.0 /DVersionNumbers=0.1.0.0 /DSourceDir=<folder> /DOutputDir=<dir> nudl.iss
;
; It installs for the person running it, with no administrator rights (%LOCALAPPDATA%\Programs\nudl), with a
; Start-menu entry; STL and 3MF get nudl in "Abrir con" (optional, without taking them from the program that opens
; them now). The "Instalar nudl daemon" box (task `bridge`, on by default) installs nudl-bridge.exe, the printer
; bridge (`nudl bridge`, issue #17), and starts it at login like `nudl bridge install` does: the HKCU Run value
; `nudl-bridge` (crates/bridge/src/autostart.rs); it shows its icon in the tray (crates/tray). Without it the daemon
; is left out (and taken away when an earlier install had it). Before replacing the files the installer stops the
; bridge running from this folder (by path, so another copy is left alone; asked first, as the tray's "Salir"), and
; `nudl bridge install` starts it again after; the uninstaller stops it and takes the Run value off while it still
; points here.
;
; The app's "Open MakerWorld links in nudl" (apps/gui/src/link/registry.rs) writes HKCU\Software\Classes\bambustudio
; (and keeps what it replaced under HKCU\Software\nudl\MakerWorldLinks): the uninstaller runs
; `nudl-gui.exe --makerworld-links off`, which deletes nudl's key and puts back what it saved; when it cannot run,
; `LinksOffByHand` does the same (scripts/test_installer_links.ps1 tries it). Bambu Studio's own (machine) key is
; never touched.
;
; The app's updater (apps/gui/src/update.rs) downloads nudl-<version>-windows-x64-setup.exe and runs it; it tells
; an installed copy from a portable one by unins000.exe beside nudl-gui.exe.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef VersionNumbers
  #define VersionNumbers "0.0.0.0"
#endif
#ifndef SourceDir
  #error Pass /DSourceDir=<the folder with the executables>
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif

; A test build (scripts/test_installer_links.ps1) gives its own name, AppId and registry keys, so it never takes the
; place of an installed nudl (uninstall entry, Start-menu shortcut) nor touches the real MakerWorld link keys.
#ifndef AppName
  #define AppName "nudl"
#endif
#ifndef AppIdValue
  #define AppIdValue "{{8DB4F70B-279E-40DE-B5A0-DF9AA9B9E9DF}"
#endif
; Where "Open MakerWorld links in nudl" writes (apps/gui/src/link/registry.rs `Places::real`), under HKCU.
#ifndef LinkClasses
  #define LinkClasses "Software\Classes"
#endif
#ifndef LinkScheme
  #define LinkScheme "bambustudio"
#endif
#ifndef NudlKey
  #define NudlKey "Software\nudl"
#endif
#define GuiExe "nudl-gui.exe"
#define CliExe "nudl.exe"
#define BridgeExe "nudl-bridge.exe"
#define ProgIdStl "nudl.stl"
#define ProgId3mf "nudl.3mf"

[Setup]
; `{{` is a literal `{`.
AppId={#AppIdValue}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
VersionInfoVersion={#VersionNumbers}
AppPublisher=SynrgStudio
AppPublisherURL=https://github.com/breadslicer-app/nudl
AppSupportURL=https://github.com/breadslicer-app/nudl/issues
AppUpdatesURL=https://github.com/breadslicer-app/nudl/releases
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
OutputDir={#OutputDir}
OutputBaseFilename=nudl-{#AppVersion}-windows-x64-setup
LicenseFile={#SourceDir}\LICENSE.md
UninstallDisplayIcon={app}\{#GuiExe}
; nudl's mark (scripts/make_icon.py).
SetupIconFile=nudl.ico
UninstallDisplayName={#AppName}
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
UsedUserAreasWarning=no
ChangesAssociations=yes
CloseApplications=force
RestartApplications=no
; English whatever the system's language; `/LANG=es` runs it in Spanish.
LanguageDetectionMethod=none
ShowLanguageDialog=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[CustomMessages]
en.AssocGroup=Files:
en.OpenWith=Add nudl to "Open with" for STL and 3MF models
en.BridgeGroup=nudl daemon:
en.Bridge=Install the nudl daemon (connects your printers to nudl on the phone; starts with Windows)
en.TypeStl=STL 3D model
en.Type3mf=3MF 3D model
es.AssocGroup=Archivos:
es.OpenWith=Agregar nudl a "Abrir con" en los modelos STL y 3MF
es.BridgeGroup=nudl daemon:
es.Bridge=Instalar nudl daemon (conecta tus impresoras con nudl en el celular; arranca con Windows)
es.TypeStl=Modelo 3D STL
es.Type3mf=Modelo 3D 3MF

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "openwith"; Description: "{cm:OpenWith}"; GroupDescription: "{cm:AssocGroup}"
Name: "bridge"; Description: "{cm:Bridge}"; GroupDescription: "{cm:BridgeGroup}"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Excludes: "SHA256SUMS.txt,{#BridgeExe}"; Flags: recursesubdirs createallsubdirs ignoreversion
Source: "{#SourceDir}\{#BridgeExe}"; DestDir: "{app}"; Flags: ignoreversion; Tasks: bridge

[InstallDelete]
; The daemon of an earlier install, when this one goes without it.
Type: files; Name: "{app}\{#BridgeExe}"; Tasks: not bridge

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#GuiExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#GuiExe}"; Tasks: desktopicon

[Registry]
; STL and 3MF: in "Abrir con", the program that opens them now kept.
Root: HKA; Subkey: "Software\Classes\{#ProgIdStl}"; ValueType: string; ValueName: ""; \
    ValueData: "{cm:TypeStl}"; Flags: uninsdeletekey; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\{#ProgIdStl}\DefaultIcon"; ValueType: string; ValueName: ""; \
    ValueData: "{app}\{#GuiExe},0"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\{#ProgIdStl}\shell\open\command"; ValueType: string; ValueName: ""; \
    ValueData: """{app}\{#GuiExe}"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.stl\OpenWithProgids"; ValueType: string; \
    ValueName: "{#ProgIdStl}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\{#ProgId3mf}"; ValueType: string; ValueName: ""; \
    ValueData: "{cm:Type3mf}"; Flags: uninsdeletekey; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\{#ProgId3mf}\DefaultIcon"; ValueType: string; ValueName: ""; \
    ValueData: "{app}\{#GuiExe},0"; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\{#ProgId3mf}\shell\open\command"; ValueType: string; ValueName: ""; \
    ValueData: """{app}\{#GuiExe}"" ""%1"""; Tasks: openwith
Root: HKA; Subkey: "Software\Classes\.3mf\OpenWithProgids"; ValueType: string; \
    ValueName: "{#ProgId3mf}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: openwith

#ifndef LinkTest
[UninstallDelete]
; Installers the updater downloaded.
Type: filesandordirs; Name: "{localappdata}\nudl\updates"
#endif

[Run]
Filename: "{app}\{#GuiExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'nudl-bridge';
  LinkKey = '{#LinkClasses}\{#LinkScheme}';
  StateKey = '{#NudlKey}\MakerWorldLinks';
  SavedKey = '{#NudlKey}\MakerWorldLinks\Saved';

// The exe a shell\open\command runs: quoted, or up to the first space.
function CommandExe(Command: string): string;
var
  At: Integer;
begin
  Command := Trim(Command);
  if (Length(Command) > 0) and (Command[1] = '"') then
  begin
    Delete(Command, 1, 1);
    At := Pos('"', Command);
  end
  else
    At := Pos(' ', Command);
  if At > 0 then
    Result := Copy(Command, 1, At - 1)
  else
    Result := Command;
end;

// Copies the string value Name from key From to key Into, when From has it.
procedure CopyValue(From, Into, Name: string);
var
  Value: string;
begin
  if RegQueryStringValue(HKEY_CURRENT_USER, From, Name, Value) then
    RegWriteStringValue(HKEY_CURRENT_USER, Into, Name, Value);
end;

// What `nudl-gui --makerworld-links off` does (apps/gui/src/link/registry.rs `disable`), for when it could not
// run: another nudl that still exists keeps the links and its setting; else nudl's key goes (it runs nudl from
// here or a nudl that is gone), what it replaced comes back into the empty place, and nudl's state goes. nudl's key
// is told by its exe, nudl-gui.exe, in both of nudl's forms: `"<exe>" --makerworld-link "%1"` and the older
// `"<exe>" "%1"`.
procedure LinksOffByHand();
var
  Command, Exe: string;
begin
  if RegQueryStringValue(HKEY_CURRENT_USER, LinkKey + '\shell\open\command', '', Command) then
  begin
    Exe := CommandExe(Command);
    if CompareText(ExtractFileName(Exe), '{#GuiExe}') = 0 then
    begin
      if (Pos(Uppercase(AddBackslash(ExpandConstant('{app}'))), Uppercase(Exe)) = 0) and FileExists(Exe) then
      begin
        Log('nudl: MakerWorld links run another nudl that exists: left to it');
        exit;
      end;
      RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, LinkKey);
    end;
  end;
  if RegKeyExists(HKEY_CURRENT_USER, SavedKey) and not RegKeyExists(HKEY_CURRENT_USER, LinkKey) then
  begin
    CopyValue(SavedKey, LinkKey, '');
    CopyValue(SavedKey, LinkKey, 'URL Protocol');
    CopyValue(SavedKey + '\DefaultIcon', LinkKey + '\DefaultIcon', '');
    CopyValue(SavedKey + '\shell\open\command', LinkKey + '\shell\open\command', '');
    Log('nudl: MakerWorld links given back to the app saved before');
  end;
  RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, StateKey);
end;

// MakerWorld's links back to the app that had them (the app's "Open MakerWorld links in nudl" off): the app does
// it, with all it saved; if it could not run, LinksOffByHand does the same.
procedure GiveLinksBack();
var
  Code: Integer;
begin
  if not Exec(ExpandConstant('{app}\{#GuiExe}'), '--makerworld-links off', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
  begin
    Log(Format('nudl: "nudl-gui --makerworld-links off" failed (%d): by hand', [Code]));
    LinksOffByHand();
  end;
  RegDeleteKeyIfEmpty(HKEY_CURRENT_USER, '{#NudlKey}');
end;

// Stops nudl's own background processes started from {app} (the bridge, a console `nudl bridge`), chosen by
// path so a copy run from elsewhere keeps running. When the bridge that bridge.json names is one of them, it is
// first asked to stop as the tray's "Salir" and `nudl bridge stop` do (it closes its connections and takes its
// tray icon away); what is still running after 10 s is ended. True when the bridge was running from here.
function StopBridge(): Boolean;
var
  Dir, Script: string;
  Code: Integer;
begin
  Dir := AddBackslash(ExpandConstant('{app}'));
  StringChangeEx(Dir, '''', '''''', True);
  Script :=
    '$d=''' + Dir + '''; ' +
    '$p=@(Get-Process -Name nudl-bridge,nudl -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -and $_.Path.StartsWith($d, [StringComparison]::OrdinalIgnoreCase) }); ' +
    '$b=@($p | Where-Object { $_.ProcessName -eq ''nudl-bridge'' }).Count; ' +
    '$e=$null; try { $e=Get-Content -Raw ($env:APPDATA+''\nudl\bridge.json'') | ConvertFrom-Json } catch {}; ' +
    'if ($e -and @($p | Where-Object { $_.Id -eq $e.pid }).Count -gt 0 -and (Test-Path ($d+''nudl.exe''))) { ' +
    '& ($d+''nudl.exe'') bridge stop | Out-Null; $p | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue }; ' +
    '$p=@($p | Where-Object { -not $_.HasExited }); ' +
    '$p | Stop-Process -Force -ErrorAction SilentlyContinue; ' +
    '$p | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue; ' +
    'if ($b -gt 0) { exit 10 } else { exit 0 }';
  Result := Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' + Script + '"',
    '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 10);
  Log(Format('nudl: bridge running from %s before: %d', [Dir, Ord(Result)]));
end;

// Whether the login entry starts the bridge of this folder.
function RunPointsHere(): Boolean;
var
  Value: string;
begin
  Result := RegQueryStringValue(HKEY_CURRENT_USER, RunKey, RunValue, Value) and
    (Pos(Uppercase(AddBackslash(ExpandConstant('{app}'))), Uppercase(Value)) > 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopBridge();
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    exit;
  if WizardIsTaskSelected('bridge') then
  begin
    // As `nudl bridge install`: the Run value, and the bridge started now.
    if not Exec(ExpandConstant('{app}\{#CliExe}'), 'bridge install', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      Log(Format('nudl: "nudl bridge install" failed (%d)', [Code]));
  end
  else if RunPointsHere() then
    // No daemon: it isn't installed, so it doesn't start at login either.
    RegDeleteValue(HKEY_CURRENT_USER, RunKey, RunValue);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    StopBridge();
    if RunPointsHere() then
      RegDeleteValue(HKEY_CURRENT_USER, RunKey, RunValue);
    GiveLinksBack();
  end;
end;
