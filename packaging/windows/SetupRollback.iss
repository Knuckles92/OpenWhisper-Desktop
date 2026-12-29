{ Included by OpenWhisper.iss ([Code]). Setup owns one sibling directory
  until the installed files have passed the UI and isolated database probes.
  The runtime inventory is fixed. No path from a journal becomes a filename. }

const
  RuntimeCount = 8;
  SnapshotHeader = 'OpenWhisper-Rust/1/{#AppGuid}';
  DataVariable = 'OPENWHISPER_DATA_DIR';
  MissingFile = '-';

var
  RuntimeTarget, RuntimeBackup: String;
  RuntimePrepared, RuntimeVerified: Boolean;

function AttributesOf(const Path: String): Integer;
  external 'GetFileAttributesW@kernel32.dll stdcall';
function SetSetupEnv(const Name, Value: String): Boolean;
  external 'SetEnvironmentVariableW@kernel32.dll stdcall';
function ClearSetupEnv(const Name: String; Value: Integer): Boolean;
  external 'SetEnvironmentVariableW@kernel32.dll stdcall';
function PublishFile(const Source, Destination: String; Flags: Cardinal): Boolean;
  external 'MoveFileExW@kernel32.dll stdcall';

function RuntimeName(Index: Integer): String;
begin
  case Index of
    0: Result := '{#AppExeName}';
    1: Result := '{#CliExeName}';
    2: Result := '{#UpdaterExeName}';
    3: Result := 'edition.json';
    4: Result := 'WebView2Loader.dll';
    5: Result := 'THIRD-PARTY-NOTICES.txt';
    6: Result := '.openwhisper-update.json';
    7: Result := '.openwhisper-update-complete';
  else
    RaiseException('Invalid runtime entry.');
  end;
end;

function PackageHash(Index: Integer): String;
begin
  Result := MissingFile;
  case Index of
    0: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + AppExeName)}';
    1: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + CliExeName)}';
    2: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + UpdaterExeName)}';
    3: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + "edition.json")}';
#ifdef IncludeLoader
    4: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + "WebView2Loader.dll")}';
#endif
#ifdef IncludeNotices
    5: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + "THIRD-PARTY-NOTICES.txt")}';
#endif
    6: Result := '{#GetSHA256OfFile(AddBackslash(SourceDir) + ".openwhisper-update.json")}';
  end;
  Result := Lowercase(Result);
end;

procedure CheckSetupPath(Path: String);
var
  Attributes, ErrorCode: Integer;
  Parent: String;
begin
  while Path <> '' do
  begin
    Attributes := AttributesOf(Path);
    if Attributes = -1 then
    begin
      ErrorCode := DLLGetLastError();
      if (ErrorCode <> 2) and (ErrorCode <> 3) then
        RaiseException('Cannot inspect ' + Path + '. ' + SysErrorMessage(ErrorCode));
    end
    else if (Attributes and $400) <> 0 then
      RaiseException('Setup cannot use a link or junction at ' + Path);
    Parent := ExtractFileDir(Path);
    if CompareText(Parent, Path) = 0 then Break;
    Path := Parent;
  end;
end;

function RuntimeHash(Path: String): String;
begin
  CheckSetupPath(Path);
  if DirExists(Path) then RaiseException('Unexpected directory at ' + Path);
  if FileExists(Path) then Result := Lowercase(GetSHA256OfFile(Path))
  else Result := MissingFile;
end;

procedure RemoveRuntimeFile(Path: String);
begin
  CheckSetupPath(Path);
  if FileExists(Path) and not DeleteFile(Path) then
    RaiseException('Cannot remove ' + Path + '. Close OpenWhisper and try again.');
end;

procedure SaveRuntimeCopy(Source, Destination, Expected: String);
begin
  CheckSetupPath(Source);
  CheckSetupPath(Destination);
  if not CopyFile(Source, Destination, True) then
    RaiseException('Cannot copy ' + Source + '. Check the available space and permissions.');
  if RuntimeHash(Destination) <> Expected then
    RaiseException('Could not verify the copy of ' + Source);
end;

function BackupFile(Name: String): String;
begin
  Result := AddBackslash(RuntimeBackup) + Name;
end;

function InstalledFile(Index: Integer): String;
begin
  Result := AddBackslash(RuntimeTarget) + RuntimeName(Index);
end;

procedure CheckBackupContents();
var
  Entry: TFindRec;
  Known: Boolean;
  I: Integer;
begin
  CheckSetupPath(RuntimeBackup);
  if FindFirst(BackupFile('*'), Entry) then
  try
    repeat
      if (Entry.Name <> '.') and (Entry.Name <> '..') then
      begin
        Known := (Entry.Name = 'snapshot.txt') or (Entry.Name = 'prepared') or
          (Entry.Name = 'installed') or (Entry.Name = 'restore.tmp');
        for I := 0 to RuntimeCount - 1 do
          if Entry.Name = RuntimeName(I) then Known := True;
        if not Known or ((Entry.Attributes and $410) <> 0) then
          RaiseException('Unexpected item in ' + RuntimeBackup + '. Preserve it before continuing.');
      end;
    until not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
end;

procedure DiscardBackup();
var
  I: Integer;
begin
  CheckBackupContents();
  { Never leave a prepared marker referring to a partially deleted backup. }
  RemoveRuntimeFile(BackupFile('prepared'));
  RemoveRuntimeFile(BackupFile('installed'));
  RemoveRuntimeFile(BackupFile('restore.tmp'));
  for I := 0 to RuntimeCount - 1 do
    RemoveRuntimeFile(BackupFile(RuntimeName(I)));
  RemoveRuntimeFile(BackupFile('snapshot.txt'));
  if not RemoveDir(RuntimeBackup) then
    RaiseException('Could not remove the empty Setup backup ' + RuntimeBackup);
end;

procedure RecoverRuntime();
var
  Lines: TArrayOfString;
  Fingerprint: AnsiString;
  I: Integer;
  OldHash, CurrentHash, Target, Temporary: String;
begin
  CheckSetupPath(RuntimeBackup);
  if not DirExists(RuntimeBackup) then Exit;
  CheckBackupContents();
  if not LoadStringsFromFile(BackupFile('snapshot.txt'), Lines) or
     (GetArrayLength(Lines) <> 2 + 2 * RuntimeCount) then
    RaiseException('Unknown or incomplete Setup backup at ' + RuntimeBackup);
  if (Lines[0] <> SnapshotHeader) or (CompareText(Lines[1], RuntimeTarget) <> 0) then
    RaiseException('The Setup backup belongs to another installation.');
  if FileExists(BackupFile('prepared')) then
  begin
    if FileExists(BackupFile('installed')) or
       not LoadStringFromFile(BackupFile('prepared'), Fingerprint) or
       (String(Fingerprint) <> RuntimeHash(BackupFile('snapshot.txt'))) then
      RaiseException('The Setup backup record could not be verified.');
    { Verify every source and destination before changing the first file. }
    for I := 0 to RuntimeCount - 1 do
    begin
      OldHash := Lines[2 + I];
      if RuntimeHash(BackupFile(RuntimeName(I))) <> OldHash then
        RaiseException('The previous ' + RuntimeName(I) + ' could not be verified.');
      CurrentHash := RuntimeHash(InstalledFile(I));
      if (CurrentHash <> MissingFile) and (CurrentHash <> OldHash) and
         (CurrentHash <> Lines[2 + RuntimeCount + I]) then
        RaiseException('A later change must be preserved at ' + InstalledFile(I));
    end;
    if not ForceDirectories(RuntimeTarget) then
      RaiseException('Cannot restore the installation folder.');
    Temporary := BackupFile('restore.tmp');
    { Publish the desktop executable last. The original copies stay intact
      until every replacement is verified so an interruption can be retried. }
    for I := RuntimeCount - 1 downto 0 do
    begin
      OldHash := Lines[2 + I];
      Target := InstalledFile(I);
      if RuntimeHash(Target) <> OldHash then
      begin
        if OldHash = MissingFile then RemoveRuntimeFile(Target)
        else
        begin
          RemoveRuntimeFile(Temporary);
          SaveRuntimeCopy(BackupFile(RuntimeName(I)), Temporary, OldHash);
          if not PublishFile(Temporary, Target, 9) then
            RaiseException('Could not restore ' + Target);
        end;
        if RuntimeHash(Target) <> OldHash then RaiseException('Restore verification failed for ' + Target);
      end;
    end;
  end;
  DiscardBackup();
end;

function OwnsRuntime(): Boolean;
var
  Key, Location: String;
  Manifest: AnsiString;
begin
  Key := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#UninstallKeyName}';
  Result := (RegQueryStringValue(HKEY_CURRENT_USER, Key, 'InstallLocation', Location)
    or RegQueryStringValue(HKEY_LOCAL_MACHINE, Key, 'InstallLocation', Location))
    and (CompareText(RemoveBackslashUnlessRoot(Location), RuntimeTarget) = 0);
  if not Result then
    Result := FileExists(InstalledFile(2)) and LoadStringFromFile(InstalledFile(6), Manifest)
      and (Pos(Uppercase('{#AppGuid}'), Uppercase(String(Manifest))) > 0);
end;

procedure PrepareRuntime();
var
  Lines: TArrayOfString;
  I: Integer;
  Journal: String;
begin
  { A failed PrepareToInstall can be retried in the same wizard. }
  if RuntimePrepared then
  begin
    RecoverRuntime();
    RuntimePrepared := False;
  end;
  RuntimeTarget := RemoveBackslashUnlessRoot(ExpandFileName(ExpandConstant('{app}')));
  if CompareText(ExtractFileDir(RuntimeTarget), RuntimeTarget) = 0 then
    RaiseException('Choose an application folder below the root of the drive.');
  RuntimeBackup := RuntimeTarget + '.setup-backup';
  CheckSetupPath(RuntimeTarget);
  RecoverRuntime();
  SetArrayLength(Lines, 2 + 2 * RuntimeCount);
  Lines[0] := SnapshotHeader;
  Lines[1] := RuntimeTarget;
  for I := 0 to RuntimeCount - 1 do
  begin
    Lines[2 + I] := RuntimeHash(InstalledFile(I));
    Lines[2 + RuntimeCount + I] := PackageHash(I);
  end;
  if not OwnsRuntime() then
    for I := 0 to RuntimeCount - 1 do
      if Lines[2 + I] <> MissingFile then
        RaiseException('This folder already contains application files. Choose a separate folder for OpenWhisper Rust.');
  if not ForceDirectories(ExtractFileDir(RuntimeTarget)) or not CreateDir(RuntimeBackup) then
    RaiseException('Could not create the Setup backup at ' + RuntimeBackup);
  Journal := BackupFile('snapshot.txt');
  if not SaveStringsToUTF8File(Journal, Lines, False) then
    RaiseException('Could not write the Setup journal.');
  for I := 0 to RuntimeCount - 1 do
    if Lines[2 + I] <> MissingFile then
      SaveRuntimeCopy(InstalledFile(I), BackupFile(RuntimeName(I)), Lines[2 + I]);
  if not SaveStringToFile(BackupFile('prepared'), AnsiString(RuntimeHash(Journal)), False) then
    RaiseException('Could not mark the Setup backup ready.');
  RuntimePrepared := True;
  try
    for I := 0 to RuntimeCount - 1 do
      if (PackageHash(I) = MissingFile) and (Lines[2 + I] <> MissingFile) then
        RemoveRuntimeFile(InstalledFile(I));
  except
    RecoverRuntime();
    RuntimePrepared := False;
    RaiseException('Could not retire the previous runtime. Close OpenWhisper and retry.');
  end;
end;

procedure VerifyInstalledRuntime();
var
  I, ExitCode: Integer;
  PreviousData, Profile, Ack, Token: String;
  Response: AnsiString;
  Restored: Boolean;
begin
  if not RuntimePrepared then RaiseException('The Setup backup was not prepared.');
  for I := 0 to RuntimeCount - 1 do
    if RuntimeHash(InstalledFile(I)) <> PackageHash(I) then
      RaiseException('Installed file verification failed for ' + RuntimeName(I));
  Profile := ExpandConstant('{tmp}\ow-setup-health');
  Ack := AddBackslash(Profile) + 'health.txt';
  Token := PackageHash(0);
  PreviousData := GetEnv(DataVariable);
  if not CreateDir(Profile) or not SetSetupEnv(DataVariable, Profile) then
    RaiseException('Could not create a private profile for the Setup health check.');
  try
    if GetEnv(DataVariable) <> Profile then
      RaiseException('The Setup health profile is unavailable.');
    if not Exec(InstalledFile(0), '--verify-bundled-ui', RuntimeTarget, SW_HIDE,
        ewWaitUntilTerminated, ExitCode) or (ExitCode <> 0) then
      RaiseException('The installed desktop interface did not pass its startup check.');
    if not Exec(InstalledFile(0), '--update-health ' + Token + ' --update-health-file "' + Ack + '"',
        RuntimeTarget, SW_HIDE, ewWaitUntilTerminated, ExitCode) or (ExitCode <> 0) or
       not LoadStringFromFile(Ack, Response) or (String(Response) <> Token) then
      RaiseException('The installed application did not pass its database check.');
  finally
    if PreviousData = '' then Restored := ClearSetupEnv(DataVariable, 0)
    else Restored := SetSetupEnv(DataVariable, PreviousData);
    if not Restored then RaiseException('Could not restore the profile location.');
  end;
  RuntimeVerified := True;
end;

procedure RequireVerifiedRuntime();
begin
  if not RuntimeVerified or not RuntimePrepared then
    RaiseException('The new installation was not verified.');
end;

procedure CommitRuntime();
begin
  RequireVerifiedRuntime();
  if not PublishFile(BackupFile('prepared'), BackupFile('installed'), 8) then
    RaiseException('Could not mark the new installation complete.');
  RuntimePrepared := False;
  try
    DiscardBackup();
  except
    Log('Setup backup cleanup will be retried on the next install. ' + GetExceptionMessage());
  end;
end;

procedure DeinitializeSetup();
begin
  if RuntimePrepared then
  try
    RecoverRuntime();
  except
    SuppressibleMsgBox('Setup could not restore the previous version. Keep the backup and run Setup again.' + #13#10 +
      GetExceptionMessage(), mbError, MB_OK, IDOK);
  end;
end;
