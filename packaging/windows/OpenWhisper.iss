; Inno Setup script for RustyWhisper (Rust + Rune)
;
; Per-user installation into %LOCALAPPDATA%\Programs\OpenWhisper-Rust with no UAC
; prompt or administrator privileges required. Users can still elevate via the
; standard Inno privileges dialog if they choose an all-users install.
;
; Build via packaging\windows\stage-windows.ps1 and ISCC.exe, e.g.:
;   ISCC.exe /DAppVersion=0.1.0 /DSourceDir=..\..\out\stage\win64 /DOutputDir=..\..\out\installer packaging\windows\OpenWhisper.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif

#ifndef AppGuid
  #define AppGuid "8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D"
#endif

; File properties accept numbers only, so 0.1.0-alpha.2 becomes 0.1.0 there.
#if Pos("-", AppVersion) > 0
  #define NumericVersion Copy(AppVersion, 1, Pos("-", AppVersion) - 1)
#else
  #define NumericVersion AppVersion
#endif

#define AppName "RustyWhisper"
; Shortcuts from 0.1.0-alpha.1 carry this name.
#define OldAppName "OpenWhisper Rust"
#ifndef OutputPrefix
  #define OutputPrefix "RustyWhisper"
#endif
#define AppPublisher "Fiori Labs"
#define AppURL "https://github.com/Knuckles92/RustyWhisper"
#define AppExeName "openwhisper.exe"
#define CliExeName "openwhisper-cli.exe"
#define UpdaterExeName "openwhisper-updater.exe"
#define DataDirName "OpenWhisper-Rust"
#define UpdateParam "OPENWHISPERUPDATE"

#ifndef SourceDir
  #define SourceDir "..\..\out\stage\win64"
#endif

#ifndef OutputDir
  #define OutputDir "..\..\out\installer"
#endif

; "{{" is Inno's escape for a literal opening brace in AppId.
#define AppIdValue "{{" + AppGuid + "}"
#define UninstallKeyName "{" + AppGuid + "}_is1"
#define AppMutexNames "OpenWhisper-App-" + AppGuid + ",Global\OpenWhisper-App-" + AppGuid + ",OpenWhisper-Update-" + AppGuid + ",Global\OpenWhisper-Update-" + AppGuid
#define SetupMutexName "Global\OpenWhisper-Setup-" + AppGuid

[Setup]
; Use the Rust updater ID. A Python installation has its own uninstall entry.
; NEVER change it after release: a new GUID causes Windows to treat an upgrade
; as a second, separate installation.
AppId={#AppIdValue}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppPublisherURL={#AppURL}
AppSupportURL={#AppURL}
AppUpdatesURL={#AppURL}/releases
VersionInfoVersion={#NumericVersion}
VersionInfoTextVersion={#AppVersion}
;
; Optional Authenticode signing: pass /DSignToolName=openwhisper and
; /Sopenwhisper=... from packaging\windows\sign-windows.ps1 -Action inno-args
; when signing is configured. Omitting SignToolName builds cleanly unsigned.
#ifdef SignToolName
SignTool={#SignToolName}
SignedUninstaller=yes
#endif

; Per-user installation into %LOCALAPPDATA%\Programs\OpenWhisper-Rust (no UAC).
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\{#DataDirName}
DefaultGroupName={#AppName}
; An upgrade from OpenWhisper Rust would otherwise keep that Start menu folder.
UsePreviousGroup=no
DisableProgramGroupPage=yes
UninstallDisplayName={#AppName}
UninstallDisplayIcon={app}\{#AppExeName}
ChangesEnvironment=yes
ChangesAssociations=yes

ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0

#ifdef LicenseFile
LicenseFile={#LicenseFile}
#endif
OutputDir={#OutputDir}
OutputBaseFilename={#OutputPrefix}-Setup-{#AppVersion}
SetupIconFile=..\..\src-tauri\icons\icon.ico
WizardStyle=modern

; lzma2/max with a single block thread keeps 32-bit ISCC memory usage bounded.
Compression=lzma2/max
SolidCompression=yes
LZMANumBlockThreads=1
ShowLanguageDialog=no
DisableWelcomePage=no

; Force-close running OpenWhisper executables during upgrades because the app
; minimizes to tray on normal WM_CLOSE requests.
CloseApplications=force
CloseApplicationsFilter=*.exe,*.dll

; Shared with OpenWhisper and its native updater so setup/uninstall and in-app
; updates never race on the install directory.
AppMutex={#AppMutexNames}
SetupMutex={#SetupMutexName}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional shortcuts:"
Name: "startupicon"; Description: "Start {#AppName} when I sign in"; GroupDescription: "Startup:"; Flags: unchecked
Name: "addtopath"; Description: "Add {#CliExeName} to your user &PATH"; GroupDescription: "Command-line interface:"; Flags: unchecked

; Keep this list synchronized with stage-windows.ps1 and RuntimeName.
; Health and byte verification run after the last file, before registry changes.
[Files]
Source: "{#SourceDir}\{#AppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#CliExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\{#UpdaterExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\edition.json"; DestDir: "{app}"; Flags: ignoreversion
#if FileExists(AddBackslash(SourceDir) + "THIRD-PARTY-NOTICES.txt")
  #define IncludeNotices
Source: "{#SourceDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
#endif
Source: "{#SourceDir}\.openwhisper-update.json"; DestDir: "{app}"; Flags: ignoreversion; AfterInstall: VerifyInstalledRuntime

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon
Name: "{userstartup}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: startupicon

[Registry]
; Preserve other installed handlers, including the Python edition.
Root: HKCU; Subkey: "Software\Classes\openwhisper"; ValueType: string; ValueName: ""; ValueData: "URL:RustyWhisper Protocol"; Check: CanRegisterScheme; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\openwhisper"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Check: CanRegisterScheme; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\openwhisper\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"",0"; Check: CanRegisterScheme; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\openwhisper\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""; Check: CanRegisterScheme; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\.openwhisper-invite"; ValueType: string; ValueName: ""; ValueData: "OpenWhisperRust.Invite"; Flags: createvalueifdoesntexist; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\.openwhisper-invite\OpenWithProgids"; ValueType: string; ValueName: "OpenWhisperRust.Invite"; ValueData: ""; Flags: uninsdeletevalue uninsdeletekeyifempty; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\OpenWhisperRust.Invite"; ValueType: string; ValueName: ""; ValueData: "RustyWhisper invitation"; Flags: uninsdeletekey; BeforeInstall: RequireVerifiedRuntime
Root: HKCU; Subkey: "Software\Classes\OpenWhisperRust.Invite\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""; BeforeInstall: RequireVerifiedRuntime

; Clean up files that may have been added or swapped in by native in-app updates
; and therefore were not logged by the original setup run.
[UninstallDelete]
Type: files; Name: "{app}\{#AppExeName}"
Type: files; Name: "{app}\{#CliExeName}"
Type: files; Name: "{app}\{#UpdaterExeName}"
Type: files; Name: "{app}\WebView2Loader.dll"
Type: files; Name: "{app}\edition.json"
Type: files; Name: "{app}\.openwhisper-update.json"
Type: files; Name: "{app}\.openwhisper-update-complete"
Type: files; Name: "{app}\THIRD-PARTY-NOTICES.txt"

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent
; When launched by the in-app updater (/OPENWHISPERUPDATE=1), relaunch the
; updated app cleanly as the original user after the silent install finishes.
Filename: "{app}\{#AppExeName}"; Flags: nowait runasoriginaluser; Check: IsInAppUpdate

[Code]
const
  EnvironmentKey = 'Environment';
  SchemeKey = 'Software\Classes\openwhisper';
  InviteKey = 'Software\Classes\.openwhisper-invite';

function OurInviteCommand(): String;
begin
  Result := '"' + ExpandConstant('{app}\{#AppExeName}') + '" "%1"';
end;

function CanRegisterScheme(): Boolean;
var
  Existing: String;
begin
  Result := not RegQueryStringValue(HKEY_CLASSES_ROOT, 'openwhisper\shell\open\command', '', Existing)
    or (Existing = '') or (CompareText(Existing, OurInviteCommand()) = 0);
end;

procedure RemoveOwnedAssociations();
var
  Existing: String;
begin
  if RegQueryStringValue(HKEY_CURRENT_USER, SchemeKey + '\shell\open\command', '', Existing)
     and (CompareText(Existing, OurInviteCommand()) = 0) then
    RegDeleteKeyIncludingSubkeys(HKEY_CURRENT_USER, SchemeKey);
  if RegQueryStringValue(HKEY_CURRENT_USER, InviteKey, '', Existing)
     and (Existing = 'OpenWhisperRust.Invite') then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, InviteKey, '');
    RegDeleteKeyIfEmpty(HKEY_CURRENT_USER, InviteKey);
  end;
end;

function IsInAppUpdate(): Boolean;
begin
  Result := ExpandConstant('{param:{#UpdateParam}|0}') = '1';
end;

function UserDataDir(): String;
begin
  Result := ExpandConstant('{localappdata}\{#DataDirName}');
end;

function IsExistingInstall(): Boolean;
var
  UninstallKey: String;
begin
  UninstallKey := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\' +
    '{#UninstallKeyName}';
  Result := RegKeyExists(HKEY_CURRENT_USER, UninstallKey) or
    RegKeyExists(HKEY_LOCAL_MACHINE, UninstallKey);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := IsExistingInstall() and
    ((PageID = wpWelcome) or
     (PageID = wpLicense) or
     (PageID = wpSelectDir) or
     (PageID = wpSelectProgramGroup) or
     (PageID = wpSelectTasks));
end;

function NormalizePathSegment(Value: String): String;
begin
  Result := Lowercase(Trim(Value));
  while (Length(Result) > 1) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

function PathContainsDir(PathValue, Dir: String): Boolean;
var
  Target, Remaining, Entry: String;
  SepPos: Integer;
begin
  Result := False;
  Target := NormalizePathSegment(Dir);
  Remaining := PathValue;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;
    if (Entry <> '') and (NormalizePathSegment(Entry) = Target) then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure AddDirToUserPath(Dir: String);
var
  CurrentPath, NewPath: String;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', CurrentPath) then
    CurrentPath := '';
  if PathContainsDir(CurrentPath, Dir) then
    Exit;
  if CurrentPath = '' then
    NewPath := Dir
  else if CurrentPath[Length(CurrentPath)] = ';' then
    NewPath := CurrentPath + Dir
  else
    NewPath := CurrentPath + ';' + Dir;
  RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', NewPath);
end;

procedure RemoveDirFromUserPath(Dir: String);
var
  CurrentPath, Remaining, Entry, Target, Rebuilt: String;
  SepPos: Integer;
  Changed: Boolean;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', CurrentPath) then
    Exit;
  Target := NormalizePathSegment(Dir);
  Remaining := CurrentPath;
  Rebuilt := '';
  Changed := False;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;
    if (Entry <> '') and (NormalizePathSegment(Entry) = Target) then
    begin
      Changed := True;
    end
    else if Entry <> '' then
    begin
      if Rebuilt <> '' then
        Rebuilt := Rebuilt + ';';
      Rebuilt := Rebuilt + Entry;
    end;
  end;
  if Changed then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, EnvironmentKey, 'Path', Rebuilt);
end;

#include "SetupRollback.iss"

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  { Re-check named app and updater mutexes right before touching files. }
  if CheckForMutexes('{#AppMutexNames}') then
  begin
    Result := 'Close {#AppName} and wait for any running update to finish, then try again.';
    Exit;
  end;
  { Recovery owns the old runtime and its matching data snapshot. Never
    overwrite or execute a command read from the user's RunOnce key. }
  if RegValueExists(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\RunOnce',
      'OpenWhisperUpdateRecovery_{' + '{#AppGuid}' + '}') then
  begin
    Result := 'A previous update is waiting for recovery. Sign out and back in to finish it, then run Setup again.';
    Exit;
  end;
  try
    PrepareRuntime();
  except
    Result := GetExceptionMessage();
  end;
end;

{ Runs only after the new files are verified, so a rolled-back Setup keeps the
  shortcuts of the version it restores. [Icons] has already made the new ones. }
procedure RemoveOldShortcuts();
begin
  DeleteFile(ExpandConstant('{autoprograms}\{#OldAppName}\{#OldAppName}.lnk'));
  DeleteFile(ExpandConstant('{autoprograms}\{#OldAppName}\Uninstall {#OldAppName}.lnk'));
  RemoveDir(ExpandConstant('{autoprograms}\{#OldAppName}'));
  DeleteFile(ExpandConstant('{autodesktop}\{#OldAppName}.lnk'));
  DeleteFile(ExpandConstant('{userstartup}\{#OldAppName}.lnk'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    CommitRuntime();
    RemoveOldShortcuts();
    if WizardIsTaskSelected('addtopath') then
      AddDirToUserPath(ExpandConstant('{app}'));
  end;
end;

{
  Uninstall: preserve user data by default, or prompt the user interactively.

  Settings, history database, saved recordings, and downloaded components live
  in %LOCALAPPDATA%\OpenWhisper-Rust, outside the install directory, so they survive
  uninstall and reinstall unless the user explicitly chooses Yes here.
  Silent uninstalls (/SUPPRESSMSGBOXES) take the safe default (IDNO).
}
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveOwnedAssociations();
    RemoveDirFromUserPath(ExpandConstant('{app}'));
    DataDir := UserDataDir();
    if DirExists(DataDir) then
    begin
      if SuppressibleMsgBox(
           'Also remove your {#AppName} settings, transcription history, and' + #13#10 +
           'downloaded components?' + #13#10 + #13#10 +
           DataDir + #13#10 + #13#10 +
           'Choose No to preserve your data for a future reinstall.',
           mbConfirmation, MB_YESNO, IDNO) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
      end;
    end;
  end;
end;
