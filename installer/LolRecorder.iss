; Installer for the current user, without administrator rights.
; Built by build.ps1, which passes AppVersion and Source.

#ifndef AppName
  #define AppName "LolRecorder"
#endif
#ifndef AppId
  #define AppId "7B0E7C0B-9C3A-4B55-9B0B-6B3B1C1F5E42"
#endif
; The program holds this while it runs.
#ifndef Mutex
  #define Mutex "LolRecorder.SingleInstance"
#endif
#ifndef Window
  #define Window "LolRecorder"
#endif

[Setup]
AppId={{{#AppId}}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=DarialDev
AppPublisherURL=https://github.com/DarialDev/LolRecorder
VersionInfoVersion={#AppVersion}
PrivilegesRequired=lowest
DefaultDirName={autopf}\{#AppName}
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
OutputBaseFilename=LolRecorder-Setup
SetupIconFile=..\crates\app\icons\app.ico
UninstallDisplayIcon={app}\LolRecorder.exe
WizardStyle=modern dynamic
Compression=lzma2/max
SolidCompression=yes
; WaitForClose takes care of a running copy, which may be saving a game.
CloseApplications=no

[Languages]
Name: "es"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Source}\LolRecorder.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Source}\LICENCIAS.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\LolRecorder.exe"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\LolRecorder.exe"; Tasks: desktopicon

[Registry]
; Written by the program when it is set to open with the game.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "{#AppName}"; Flags: uninsdeletevalue dontcreatekey

[Run]
Filename: "{app}\LolRecorder.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; After an update started from the program itself.
Filename: "{app}\LolRecorder.exe"; Flags: nowait; Check: Relaunch

[Code]
const
  Message = 'LolRecorder está abierto y se va a cerrar.' + #13#10 +
    'Si está grabando, la partida se guarda al cerrar.';

function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

{ Asks the program to quit: closing its window may only hide it. The number
  is WM_LEAVE in main.rs. Version 0.1.0 only understands WM_CLOSE. }
procedure AskToQuit;
var
  Window: HWND;
begin
  Window := FindWindowByWindowName('{#Window}');
  if Window <> 0 then
  begin
    PostMessage(Window, $8004, 0, 0);
    PostMessage(Window, $0010, 0, 0);
  end;
end;

{ Gives a recording in progress time to be saved. }
function WaitForClose(Silent: Boolean): Boolean;
var
  Waited: Integer;
begin
  Waited := 0;
  Result := True;
  if CheckForMutexes('{#Mutex}') and not Silent then
    Result := MsgBox(Message, mbInformation, MB_OKCANCEL) = IDOK;
  while Result and CheckForMutexes('{#Mutex}') do
  begin
    if Waited mod 5000 = 0 then
      AskToQuit;
    Sleep(200);
    Waited := Waited + 200;
    Result := Waited < 60000;
  end;
  { Windows lets go of the file a moment after the program ends. }
  if Waited > 0 then
    Sleep(500);
end;

function InitializeSetup: Boolean;
begin
  Result := WaitForClose(WizardSilent);
end;

function InitializeUninstall: Boolean;
begin
  Result := WaitForClose(UninstallSilent);
end;
