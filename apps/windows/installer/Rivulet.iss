; The installer: Rivulet.iss is compiled by scripts/package.sh, which passes Package (the
; folder the app was published to) and Version.
;
; The app and the kernel it brings go to {app}\App. The app then installs the service from
; there as its own settings page does, which puts the running kernel into {app}; so there is
; one way to install and replace the service. The old kernel can keep its connections.

[Setup]
AppId=Rivulet
AppName=Rivulet
AppVersion={#Version}
AppVerName=Rivulet
AppPublisher=Rivulet
AppCopyright=Copyright (c) 2026 Rivulet contributors
VersionInfoVersion={#Version}
VersionInfoDescription=Rivulet
; The service runs as the system from this folder: it is not the user's to choose.
DefaultDirName={autopf}\Rivulet
UsePreviousAppDir=no
Uninstallable=not ServiceUpdate
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableWelcomePage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
MinVersion=10.0.19044
CloseApplications=no
; Tells Explorer when the search path changed.
ChangesEnvironment=yes
; And that it opens another kind of file.
ChangesAssociations=yes
RestartIfNeededByRun=no
UninstallFilesDir={app}\Uninstall
UninstallDisplayName=Rivulet
UninstallDisplayIcon={app}\App\RivuletApp.exe
SetupIconFile=..\App\Assets\Rivulet.ico
WizardSmallImageFile=Rivulet.png
WizardStyle=modern dynamic
Compression=lzma2/max
SolidCompression=yes
LanguageDetectionMethod=uilanguage
ShowLanguageDialog=auto
OutputDir=..\build\package
OutputBaseFilename=Rivulet-setup

[Languages]
Name: en; MessagesFile: "compiler:Default.isl"
Name: ru; MessagesFile: "compiler:Languages\Russian.isl"
Name: zh; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Messages]
en.HelpTextNote=Installing means you accept the license terms.%n/SILENT and /VERYSILENT require /ACCEPTLICENSES=1.
ru.HelpTextNote=При установке вы принимаете условия лицензии.%nДля /SILENT и /VERYSILENT укажите /ACCEPTLICENSES=1.
zh.HelpTextNote=安装即表示同意许可条款%n/SILENT 或 /VERYSILENT 需同时指定 /ACCEPTLICENSES=1。

[LangOptions]
zh.DialogFontName=Microsoft YaHei UI
zh.DialogFontSize=9

[CustomMessages]
en.Configuration=Rivulet configuration
ru.Configuration=Конфигурация Rivulet
zh.Configuration=Rivulet 配置
en.Terms=License terms
ru.Terms=Условия лицензии
zh.Terms=许可条款
en.CloseTerms=Close
ru.CloseTerms=Закрыть
zh.CloseTerms=关闭
en.DesktopShortcut=Create a desktop shortcut
ru.DesktopShortcut=Создать ярлык на рабочем столе
zh.DesktopShortcut=创建桌面快捷方式
en.AcceptTerms=Installing means you accept the <a id="terms">license terms</a>
ru.AcceptTerms=При установке вы принимаете <a id="terms">условия лицензии</a>
zh.AcceptTerms=安装即表示同意<a id="terms">许可条款</a>
en.ReadyUpdate=Ready to update
ru.ReadyUpdate=Всё готово к обновлению
zh.ReadyUpdate=准备更新
en.KeepSettings=Rivulet is already installed. Your configuration and settings will be kept.
ru.KeepSettings=Rivulet уже установлен. Конфигурация и настройки сохранятся.
zh.KeepSettings=此电脑已安装 Rivulet。更新后，配置和设置会保留。
en.ContinueUpdate=Click Update to continue.
ru.ContinueUpdate=Нажмите «Обновить» для продолжения.
zh.ContinueUpdate=点击“更新”继续。
en.UpdateButton=&Update
ru.UpdateButton=&Обновить
zh.UpdateButton=更新(&U)
en.Updating=Updating
ru.Updating=Обновление
zh.Updating=正在更新
en.PleaseWait=Please wait while Setup updates Rivulet.
ru.PleaseWait=Подождите, пока программа установки обновляет Rivulet.
zh.PleaseWait=安装程序正在更新 Rivulet，请稍候。
en.Updated=Rivulet updated
ru.Updated=Rivulet обновлён
zh.Updated=Rivulet 已更新
en.Installed=Rivulet installed
ru.Installed=Rivulet установлен
zh.Installed=Rivulet 装好了
en.OpenApp=Open Rivulet
ru.OpenApp=Открыть Rivulet
zh.OpenApp=打开 Rivulet
en.StartService=Starting service…
ru.StartService=Запуск службы…
zh.StartService=正在启动服务...
en.ServiceError=Service installation failed:
ru.ServiceError=Не удалось установить службу:
zh.ServiceError=服务没有装好：
en.RuntimeError=Rivulet could not start (.NET error 0x80131506). Install the latest Windows updates, restart your computer, and run Setup again.
ru.RuntimeError=Не удалось запустить Rivulet (ошибка .NET 0x80131506). Установите последние обновления Windows, перезагрузите компьютер и повторите установку.
zh.RuntimeError=Rivulet 无法启动（.NET 错误 0x80131506）。请安装最新的 Windows 更新，重启电脑后重新运行安装程序。
en.RemoveQuestion=Uninstall Rivulet?
ru.RemoveQuestion=Удалить Rivulet?
zh.RemoveQuestion=要卸载 Rivulet 吗？
en.RemoveDetails=Configuration and history include nodes, rules, settings and traffic history.
ru.RemoveDetails=Конфигурация и история включают узлы, правила, настройки и статистику трафика.
zh.RemoveDetails=配置和记录包括节点、规则、设置和流量记录。
en.KeepData=Uninstall and keep configuration and history
ru.KeepData=Удалить, сохранив конфигурацию и историю
zh.KeepData=卸载，保留配置和记录
en.PurgeData=Uninstall and delete configuration and history
ru.PurgeData=Удалить вместе с конфигурацией и историей
zh.PurgeData=卸载，一起删除
en.RemoveError=Could not uninstall:
ru.RemoveError=Не удалось удалить:
zh.RemoveError=没有卸载：
en.Kept=Configuration and history were kept.
ru.Kept=Конфигурация и история сохранены.
zh.Kept=配置和记录已保留。
en.Leftovers=Some configuration and history files remain in
ru.Leftovers=Часть файлов конфигурации и истории осталась в
zh.Leftovers=部分配置和记录没有删除：
en.Deleted=Configuration and history were deleted.
ru.Deleted=Конфигурация и история удалены.
zh.Deleted=配置和记录已一起删除。
en.Uninstalled=Rivulet was uninstalled.
ru.Uninstalled=Rivulet удалён.
zh.Uninstalled=Rivulet 已卸载，

[Dirs]
; Go with the app even when they were there before it.
Name: "{app}"; Flags: uninsalwaysuninstall
Name: "{app}\Uninstall"; Flags: uninsalwaysuninstall

[InstallDelete]
Type: filesandordirs; Name: "{app}\App"

[Files]
; The viewer reads the same file as Settings. Keep it first for solid compression.
Source: "{#Package}\licenses\agreement.txt"; DestDir: "{app}\App\licenses"; Flags: ignoreversion
Source: "{#Package}\*"; Excludes: "\licenses\agreement.txt"; DestDir: "{app}\App"; Flags: recursesubdirs ignoreversion

[Icons]
; Named as the app names itself, so that its window and its notifications belong to it.
Name: "{autoprograms}\Rivulet"; Filename: "{app}\App\RivuletApp.exe"; AppUserModelID: "Rivulet"; Check: not ServiceUpdate
Name: "{autodesktop}\Rivulet"; Filename: "{app}\App\RivuletApp.exe"; AppUserModelID: "Rivulet"; Check: CreateDesktopIcon

[Registry]
; A configuration somebody shared, as a file.
Root: HKLM; Subkey: "Software\Classes\.rivulet"; ValueType: string; ValueData: "Rivulet.Share"; Flags: uninsdeletekey; Check: not ServiceUpdate
Root: HKLM; Subkey: "Software\Classes\Rivulet.Share"; ValueType: string; ValueData: "{cm:Configuration}"; Flags: uninsdeletekey; Check: not ServiceUpdate
Root: HKLM; Subkey: "Software\Classes\Rivulet.Share\DefaultIcon"; ValueType: string; ValueData: "{app}\App\RivuletApp.exe,0"; Check: not ServiceUpdate
Root: HKLM; Subkey: "Software\Classes\Rivulet.Share\shell\open\command"; ValueType: string; ValueData: """{app}\App\RivuletApp.exe"" ""%1"""; Check: not ServiceUpdate

[UninstallDelete]
Type: filesandordirs; Name: "{app}\App"
; A kernel that took itself away could only rename its own program.
Type: files; Name: "{app}\rivulet.exe.old-*"
; What an installer that was cut off had not renamed yet.
Type: files; Name: "{app}\Uninstall\is-*.tmp"
; What Setup called the uninstaller before it had its name.
Type: files; Name: "{app}\Uninstall\unins000.*"
; Older installers named the uninstaller in Chinese.
Type: files; Name: "{app}\Uninstall\卸载 Rivulet.exe"
Type: files; Name: "{app}\Uninstall\卸载 Rivulet.dat"
Type: files; Name: "{app}\Uninstall\卸载 Rivulet.msg"

[Code]
const
  MB_TOPMOST = $40000;
  // COR_E_EXECUTIONENGINE. Older Windows builds can fail at CLR startup on CET CPUs.
  RuntimeFailure = -2146233082;
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\Rivulet_is1';
var
  WasOpen: Boolean;
  RuntimeFailed: Boolean;
  // It is installed already: what the user set up stays, and the pages say so.
  Updating: Boolean;
  AgreementLink: TNewLinkLabel;
  DesktopIcon: TNewCheckBox;

function MessageGap: String;
begin
  if ActiveLanguage = 'zh' then Result := '' else Result := ' ';
end;

function CreateDesktopIcon: Boolean;
begin
  Result := False;
  if Assigned(DesktopIcon) then Result := DesktopIcon.Checked;
end;

// Updates leave the desktop alone, so the new uninstall log has no entry for
// a shortcut created by a previous installer. Don't remove a repurposed link.
procedure RemoveDesktopIcon;
var
  Path: String;
  Shell, Shortcut: Variant;
begin
  Path := ExpandConstant('{autodesktop}\Rivulet.lnk');
  if not FileExists(Path) then Exit;
  try
    Shell := CreateOleObject('WScript.Shell');
    Shortcut := Shell.CreateShortcut(Path);
    if (CompareText(Shortcut.TargetPath, ExpandConstant('{app}\App\RivuletApp.exe')) = 0)
      and (Shortcut.Arguments = '') then DeleteFile(Path);
  except
    Log('Could not check the desktop shortcut: ' + GetExceptionMessage);
  end;
end;

// A service update extracts to a staging directory while the installed
// service and App are still running. Only the worker switches them over.
function ServiceUpdate: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:SERVICEUPDATE|0}') = '1');
end;

// Whether a program can be replaced, which it cannot while it runs.
function IsAtRest(const Name: String): Boolean;
begin
  Result := not FileExists(Name);
  if Result then Exit;
  try
    TFileStream.Create(Name, fmOpenReadWrite or fmShareExclusive).Free;
    Result := True;
  except
  end;
end;

// Closing its window would only put the app away. The program it runs to share configurations
// goes by itself once the app is gone, a moment later.
function CloseApp: Boolean;
var
  I: Integer;
  Locator, Services, Apps, App, Path: Variant;
  Installed: String;
begin
  Result := False;
  Installed := ExpandConstant('{app}\App\RivuletApp.exe');
  if IsAtRest(Installed) then Exit;
  // Leave portable copies and the service alone. If the process is
  // already gone, Setup can go ahead with replacing the files.
  try
    Locator := CreateOleObject('WbemScripting.SWbemLocator');
    Services := Locator.ConnectServer('.', 'root\cimv2');
    Apps := Services.ExecQuery('SELECT * FROM Win32_Process WHERE Name=''RivuletApp.exe''');
    for I := 0 to Apps.Count - 1 do begin
      App := Apps.ItemIndex(I);
      Path := App.Properties_.Item('ExecutablePath').Value;
      if not VarIsNull(Path) then
        if CompareText(Path, Installed) = 0 then
          if App.Terminate(0) = 0 then Result := True;
    end;
  except
    Log('Could not close the installed app: ' + GetExceptionMessage);
  end;
  if not Result then Exit;
  Sleep(500);
  for I := 1 to 50 do begin
    if IsAtRest(ExpandConstant('{app}\App\rivulet.exe')) then Exit;
    Sleep(100);
  end;
end;

// Lets devices on the same network find this computer and give it configurations. The program
// that listens runs as the user, who may change no rule. The service's rules have other names,
// and are for the other rivulet.exe.
procedure AllowSharing(const Allow: Boolean);
var
  Rule, Add: String;
  Code: Integer;
begin
  Rule := ' rule name="Rivulet share nearby"';
  // Again and again it stays one rule for each protocol.
  Exec(ExpandConstant('{sys}\netsh.exe'), 'advfirewall firewall delete' + Rule, '', SW_HIDE, ewWaitUntilTerminated, Code);
  if not Allow then Exit;
  Add := 'advfirewall firewall add' + Rule + ' dir=in action=allow remoteip=localsubnet profile=private,public program="' + ExpandConstant('{app}\App\rivulet.exe') + '" protocol=';
  Exec(ExpandConstant('{sys}\netsh.exe'), Add + 'tcp', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Exec(ExpandConstant('{sys}\netsh.exe'), Add + 'udp localport=5353', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

// Has the app install the service; what went wrong, or nothing.
function InstallService: String;
var
  Report: String;
  Said: AnsiString;
  Code: Integer;
begin
  Result := '';
  Report := ExpandConstant('{tmp}\report.txt');
  DeleteFile(Report);
  if not Exec(ExpandConstant('{app}\App\RivuletApp.exe'), '--setup "' + Report + '" ' + ActiveLanguage, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Result := SysErrorMessage(Code)
  else if Code <> 0 then begin
    RuntimeFailed := Code = RuntimeFailure;
    if LoadStringFromFile(Report, Said) then Result := Trim(UTF8Decode(Said));
    if Result = '' then Result := IntToStr(Code);
  end;
end;

// A silent deployment must explicitly acknowledge the same agreement.
function InitializeSetup: Boolean;
begin
  Result := not WizardSilent or (ExpandConstant('{param:ACCEPTLICENSES|0}') = '1');
  if not Result then Log('Silent deployment requires /ACCEPTLICENSES=1');
end;

procedure ShowAgreement(Sender: TObject; const Link: String; LinkType: TSysLinkType);
var
  Viewer: TSetupForm;
  Terms: TNewMemo;
  Done: TNewButton;
begin
  Viewer := CreateCustomForm(560, 400, False, True);
  try
    Viewer.Caption := CustomMessage('Terms');
    Done := TNewButton.Create(Viewer);
    Done.Parent := Viewer;
    Done.Caption := CustomMessage('CloseTerms');
    Done.Width := WizardForm.CancelButton.Width;
    Done.Height := WizardForm.CancelButton.Height;
    Done.Left := Viewer.ClientWidth - Done.Width - ScaleX(12);
    Done.Top := Viewer.ClientHeight - Done.Height - ScaleY(12);
    Done.ModalResult := mrCancel;
    Done.Cancel := True;

    Terms := TNewMemo.Create(Viewer);
    Terms.Parent := Viewer;
    Terms.SetBounds(ScaleX(12), ScaleY(12), Viewer.ClientWidth - ScaleX(24), Done.Top - ScaleY(24));
    Terms.ReadOnly := True;
    Terms.ScrollBars := ssVertical;
    Terms.WordWrap := True;
    Terms.Lines.LoadFromFile(ExpandConstant('{tmp}\agreement.txt'));
    Terms.SelStart := 0;
    Viewer.ActiveControl := Terms;
    Viewer.FlipAndCenterIfNeeded(True, WizardForm, False);
    Viewer.ShowModal;
  finally
    Viewer.Free;
  end;
end;

procedure InitializeWizard;
begin
  Updating := RegKeyExists(HKLM, UninstallKey);
  if not WizardSilent then ExtractTemporaryFile('agreement.txt');
  // Leave the desktop alone during updates, including after the user removed the shortcut.
  if not WizardSilent and not Updating and not FileExists(ExpandConstant('{autodesktop}\Rivulet.lnk')) then begin
    DesktopIcon := TNewCheckBox.Create(WizardForm);
    DesktopIcon.Parent := WizardForm.ReadyPage;
    DesktopIcon.Caption := CustomMessage('DesktopShortcut');
    DesktopIcon.Checked := True;
    DesktopIcon.Left := WizardForm.ReadyMemo.Left;
    DesktopIcon.Width := WizardForm.ReadyMemo.Width;
    DesktopIcon.Height := WizardForm.NextButton.Height;
    DesktopIcon.Top := WizardForm.ReadyMemo.Top + WizardForm.ReadyMemo.Height - DesktopIcon.Height;
    DesktopIcon.Anchors := [akLeft, akRight, akBottom];
    WizardForm.ReadyMemo.Height := WizardForm.ReadyMemo.Height - DesktopIcon.Height - ScaleY(8);
  end;
  AgreementLink := TNewLinkLabel.Create(WizardForm);
  AgreementLink.Parent := WizardForm.NextButton.Parent;
  AgreementLink.AutoSize := False;
  AgreementLink.Width := WizardForm.NextButton.Left - ScaleX(36);
  AgreementLink.Caption := CustomMessage('AcceptTerms');
  AgreementLink.UseVisualStyle := HighContrastActive;
  AgreementLink.OnLinkClick := @ShowAgreement;
  AgreementLink.AdjustHeight;
  AgreementLink.Anchors := [akLeft, akRight, akBottom];
  AgreementLink.Visible := False;
end;

procedure CurPageChanged(Page: Integer);
begin
  AgreementLink.Visible := Page = wpReady;
  if Page = wpReady then begin
    AgreementLink.Left := WizardForm.NextButton.Left - AgreementLink.Width - ScaleX(16);
    AgreementLink.Top := WizardForm.NextButton.Top + (WizardForm.NextButton.Height - AgreementLink.Height) div 2;
  end;
  if Updating and (Page = wpReady) then begin
    WizardForm.PageNameLabel.Caption := CustomMessage('ReadyUpdate');
    WizardForm.PageDescriptionLabel.Caption := CustomMessage('KeepSettings');
    WizardForm.ReadyLabel.Caption := CustomMessage('ContinueUpdate');
    WizardForm.NextButton.Caption := CustomMessage('UpdateButton');
  end;
  if Updating and (Page = wpInstalling) then begin
    WizardForm.PageNameLabel.Caption := CustomMessage('Updating');
    WizardForm.PageDescriptionLabel.Caption := CustomMessage('PleaseWait');
  end;
  WizardForm.FilenameLabel.Visible := False;
  if Page = wpFinished then begin
    if Updating then WizardForm.FinishedHeadingLabel.Caption := CustomMessage('Updated')
    else WizardForm.FinishedHeadingLabel.Caption := CustomMessage('Installed');
    WizardForm.FinishedLabel.Visible := False;
    // Setup's own picture of a box; without it the page looks as the ones before.
    WizardForm.WizardBitmapImage2.Visible := False;
    WizardForm.FinishedHeadingLabel.Left := ScaleX(24);
    WizardForm.FinishedHeadingLabel.Width := WizardForm.FinishedPage.Width - ScaleX(48);
    WizardForm.NextButton.Caption := CustomMessage('OpenApp');
    WizardForm.NextButton.Width := ScaleX(148);
    WizardForm.NextButton.Left := WizardForm.CancelButton.Left + WizardForm.CancelButton.Width - WizardForm.NextButton.Width;
  end;
end;

procedure OpenApp;
var
  Code: Integer;
begin
  ExecAsOriginalUser(ExpandConstant('{app}\App\RivuletApp.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

function NextButtonClick(Page: Integer): Boolean;
begin
  Result := True;
  // A silent installation passes every page as well.
  if (Page = wpFinished) and not WizardSilent then OpenApp;
end;

// Windows asks about a program without a signature by the name of its file, and Setup calls the
// uninstaller unins000.exe. It finds what belongs to it by its own name, so all go by the new one;
// the old ones stay until the new one is what Windows runs.
procedure NameUninstaller;
var
  Old, New: String;
  Kinds: TArrayOfString;
  I: Integer;
begin
  Old := ChangeFileExt(ExpandConstant('{uninstallexe}'), '');
  New := ExpandConstant('{app}\Uninstall\Uninstall Rivulet');
  Kinds := ['.dat', '.msg', '.exe'];
  for I := 0 to GetArrayLength(Kinds) - 1 do
    if FileExists(Old + Kinds[I]) and not CopyFile(Old + Kinds[I], New + Kinds[I], False) then Exit;
  if not RegWriteStringValue(HKLM, UninstallKey, 'UninstallString', '"' + New + '.exe"')
    or not RegWriteStringValue(HKLM, UninstallKey, 'QuietUninstallString', '"' + New + '.exe" /SILENT') then Exit;
  for I := 0 to GetArrayLength(Kinds) - 1 do DeleteFile(Old + Kinds[I]);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Error: String;
begin
  if ServiceUpdate then Exit;
  // Close only the desktop UI, once installation actually starts. The
  // service owns the proxy and DNS until the new kernel takes them over.
  if CurStep = ssInstall then WasOpen := CloseApp;
  if CurStep <> ssPostInstall then Exit;
  NameUninstaller;
  AllowSharing(True);
  WizardForm.StatusLabel.Caption := CustomMessage('StartService');
  Error := InstallService;
  if RuntimeFailed then begin
    Log(CustomMessage('RuntimeError'));
    SuppressibleMsgBox(CustomMessage('RuntimeError'), mbError, MB_OK, IDOK);
    Exit;
  end;
  // The app is there all the same, and offers to install the service.
  if Error <> '' then SuppressibleMsgBox(CustomMessage('ServiceError') + MessageGap + Error, mbError, MB_OK, IDOK);
  if WasOpen and WizardSilent then OpenApp;
end;

// Don't offer to open a program that couldn't start, or report success to a silent caller.
function ShouldSkipPage(Page: Integer): Boolean;
begin
  Result := (Page = wpFinished) and RuntimeFailed;
end;

function GetCustomSetupExitCode: Integer;
begin
  if RuntimeFailed then Result := RuntimeFailure else Result := 0;
end;

// One question in place of Windows' two: the answer goes with a second run, which asks nothing.
function InitializeUninstall: Boolean;
var
  What: String;
  Code: Integer;
begin
  Result := UninstallSilent;
  if Result then Exit;
  case TaskDialogMsgBox(CustomMessage('RemoveQuestion'), CustomMessage('RemoveDetails'), mbConfirmation,
    MB_YESNOCANCEL, [CustomMessage('KeepData'), CustomMessage('PurgeData'), SetupMessage(msgButtonCancel)], 0) of
    IDYES: What := 'remove';
    IDNO: What := 'purge';
  else
    Exit;
  end;
  if not Exec(ExpandConstant('{uninstallexe}'), '/SILENT /ASKED=1 /DATA=' + What, '', SW_SHOWNORMAL, ewNoWait, Code) then
    MsgBox(CustomMessage('RemoveError') + MessageGap + SysErrorMessage(Code), mbError, MB_OK);
end;

function Asked: Boolean;
begin
  Result := ExpandConstant('{param:asked|0}') = '1';
end;

// Windows lets no window of a second run come before the settings it was started from.
procedure InitializeUninstallProgressForm;
begin
  if Asked then UninstallProgressForm.FormStyle := fsStayOnTop;
end;

// Takes the service away, by which the system proxy, the routes and DNS are as they were; what
// went wrong, or nothing. Either kernel can: one is left when the other's folder is not whole.
function RemoveService(const Purge: Boolean): String;
var
  Kernel, Args: String;
  Said: TExecOutput;
  Code: Integer;
begin
  Result := '';
  Kernel := ExpandConstant('{app}\App\rivulet.exe');
  if not FileExists(Kernel) then Kernel := ExpandConstant('{app}\rivulet.exe');
  if not FileExists(Kernel) then Exit;
  Args := 'service uninstall';
  if Purge then Args := Args + ' --purge';
  if not ExecAndCaptureOutput(Kernel, Args, '', SW_HIDE, ewWaitUntilTerminated, Code, Said) then
    Result := SysErrorMessage(Code)
  else if Code <> 0 then begin
    if GetArrayLength(Said.StdErr) > 0 then Result := Said.StdErr[0] else Result := IntToStr(Code);
  end;
end;

// The search path without the folder of the service's programs.
function WithoutPrograms(Path: String): String;
var
  Folder: String;
  Cut: Integer;
begin
  Result := '';
  Path := Path + ';';
  while Path <> '' do begin
    Cut := Pos(';', Path);
    Folder := Copy(Path, 1, Cut - 1);
    Delete(Path, 1, Cut);
    if CompareText(RemoveBackslashUnlessRoot(RemoveQuotes(Trim(Folder))), ExpandConstant('{app}')) <> 0 then Result := Result + ';' + Folder;
  end;
  Delete(Result, 1, 1);
end;

// Takes what the app keeps out of a user's part of the registry.
procedure ForgetUser(const User: String; const Purge: Boolean);
var
  Path, Rest, Sender, Name, Activator, Local: String;
  Senders: TArrayOfString;
  I: Integer;
begin
  if RegQueryStringValue(HKU, User + '\Environment', 'Path', Path) then begin
    Rest := WithoutPrograms(Path);
    if Rest = '' then RegDeleteValue(HKU, User + '\Environment', 'Path')
    else if Rest <> Path then RegWriteExpandStringValue(HKU, User + '\Environment', 'Path', Rest);
  end;
  RegDeleteValue(HKU, User + '\Software\Microsoft\Windows\CurrentVersion\Run', 'Rivulet');
  RegDeleteValue(HKU, User + '\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'Rivulet');
  // What Explorer noted of the files the app opens.
  RegDeleteKeyIncludingSubkeys(HKU, User + '\Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.rivulet');
  // The app's name for notifications, the sample's, and those Windows made up for the icon in
  // the notification area when it still told things itself.
  if RegGetSubkeyNames(HKU, User + '\Software\Classes\AppUserModelId', Senders) then
    for I := 0 to GetArrayLength(Senders) - 1 do begin
      Sender := User + '\Software\Classes\AppUserModelId\' + Senders[I];
      if not RegQueryStringValue(HKU, Sender, 'DisplayName', Name) or (Name <> 'Rivulet') then Continue;
      if RegQueryStringValue(HKU, Sender, 'CustomActivator', Activator) and (Activator <> '') then
        RegDeleteKeyIncludingSubkeys(HKU, User + '\Software\Classes\CLSID\' + Activator);
      RegDeleteKeyIncludingSubkeys(HKU, Sender);
      RegDeleteKeyIncludingSubkeys(HKU, User + '\Software\Microsoft\Windows\CurrentVersion\Notifications\Settings\' + Senders[I]);
    end;
  // The user's own kernel may have files beside the app's.
  if Purge and RegQueryStringValue(HKU, User + '\Software\Microsoft\Windows\CurrentVersion\Explorer\Shell Folders', 'Local AppData', Local) then begin
    DeleteFile(Local + '\Rivulet\app.json');
    // Those it could not read.
    DelTree(Local + '\Rivulet\app.json.unreadable-*', False, True, False);
    DeleteFile(Local + '\Rivulet\app-crash.txt');
    RemoveDir(Local + '\Rivulet');
  end;
end;

// What became of what the user set up. A folder that something still has open is not all gone.
function Left(const Purge: Boolean): String;
var
  Data: String;
begin
  Data := ExpandConstant('{commonappdata}\Rivulet');
  if not Purge then Result := CustomMessage('Kept')
  else if DirExists(Data) then Result := CustomMessage('Leftovers') + MessageGap + Data
  else Result := CustomMessage('Deleted');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Purge: Boolean;
  Error: String;
  Users: TArrayOfString;
  I, Code: Integer;
begin
  Purge := ExpandConstant('{param:data|remove}') = 'purge';
  if (CurUninstallStep = usPostUninstall) and Asked then
    MsgBox(CustomMessage('Uninstalled') + MessageGap + Left(Purge), mbInformation, MB_OK or MB_TOPMOST);
  if CurUninstallStep <> usUninstall then Exit;
  // What takes the time is the service, which does not say how far it is.
  UninstallProgressForm.ProgressBar.Style := npbstMarquee;
  CloseApp;
  Error := RemoveService(Purge);
  if Error <> '' then begin
    SuppressibleMsgBox(CustomMessage('RemoveError') + MessageGap + Error, mbError, MB_OK or MB_TOPMOST, IDOK);
    Abort;
  end;
  AllowSharing(False);
  RemoveDesktopIcon;
  Exec(ExpandConstant('{app}\App\RivuletApp.exe'), '--forget', '', SW_HIDE, ewWaitUntilTerminated, Code);
  // The users who are logged on; what others have points at files that are gone.
  if RegGetSubkeyNames(HKU, '', Users) then
    for I := 0 to GetArrayLength(Users) - 1 do
      if (Pos('S-1-', Users[I]) = 1) and (Pos('_Classes', Users[I]) = 0) then ForgetUser(Users[I], Purge);
  if Purge then DelTree(ExpandConstant('{commonappdata}\Rivulet'), True, True, True);
  UninstallProgressForm.ProgressBar.Style := npbstNormal;
end;
