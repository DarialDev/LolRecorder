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

[Run]
Filename: "{app}\LolRecorder.exe"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent
; After an update started from the program itself.
Filename: "{app}\LolRecorder.exe"; Flags: nowait; Check: Relaunch

[Code]
const
  Message = 'LolRecorder está abierto. Hay que cerrarlo para continuar.' + #13#10 +
    'Si está grabando, la partida se guarda al cerrar.';

function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:RELAUNCH|0}') = '1';
end;

{ Without questions, gives a recording in progress time to be saved. }
function WaitForClose(Silent: Boolean): Boolean;
var
  Waited: Integer;
begin
  Waited := 0;
  while CheckForMutexes('{#Mutex}') do
  begin
    if Silent then
    begin
      Sleep(200);
      Waited := Waited + 200;
      if Waited >= 60000 then
      begin
        Result := False;
        Exit;
      end;
    end
    else if MsgBox(Message, mbInformation, MB_OKCANCEL) = IDCANCEL then
    begin
      Result := False;
      Exit;
    end;
  end;
  { Windows lets go of the file a moment after the program ends. }
  if Waited > 0 then
    Sleep(500);
  Result := True;
end;

function InitializeSetup: Boolean;
begin
  Result := WaitForClose(WizardSilent);
end;

function InitializeUninstall: Boolean;
begin
  Result := WaitForClose(UninstallSilent);
end;
