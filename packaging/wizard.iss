// KoLauncher 安装向导。Inno 管理任务选择、目录验证、文件替换和卸载日志。
// 自绘层只呈现当前步骤，使用系统自带的 GDI+，不向用户目录安装界面依赖。
const
  ViewW = 744;
  ViewH = 510;
  SkyH = 298;
  Base = $FF101C31;
  Field = $FF0A1426;
  Edge = $FF394E6A;
  Ice = $FF94CAFF;
  Gold = $FFFFBF78;
  WhiteText = $FFF6FA;
  SoftText = $D8BEAD;
  DarkText = $261D26;
  Browse = 1;
  Shortcut = 2;
  Primary = 3;
  Minimize = 4;
  Dismiss = 5;
  Secondary = 6;

type
  // PNG 解码和抗锯齿形状使用同一个图形环境。所有坐标在绘制时统一换算到设备像素。
  TStartup = record
    Version: Cardinal;
    Callback: LongWord;
    NoThread, NoCodecs: Integer;
  end;
  TBox = record
    X, Y, W, H: Integer;
  end;

function GdiplusStartup(var Token: LongWord; var Input: TStartup; Output: LongWord): Integer;
  external 'GdiplusStartup@gdiplus.dll stdcall setuponly';
procedure GdiplusShutdown(Token: LongWord);
  external 'GdiplusShutdown@gdiplus.dll stdcall setuponly';
function GdipCreateFromHDC(DC: LongWord; var G: LongWord): Integer;
  external 'GdipCreateFromHDC@gdiplus.dll stdcall setuponly';
function GdipDeleteGraphics(G: LongWord): Integer;
  external 'GdipDeleteGraphics@gdiplus.dll stdcall setuponly';
function GdipSetSmoothingMode(G: LongWord; Mode: Integer): Integer;
  external 'GdipSetSmoothingMode@gdiplus.dll stdcall setuponly';
function GdipLoadImageFromFile(FileName: String; var Pic: LongWord): Integer;
  external 'GdipLoadImageFromFile@gdiplus.dll stdcall setuponly';
function GdipDrawImageRectI(G, Pic: LongWord; X, Y, W, H: Integer): Integer;
  external 'GdipDrawImageRectI@gdiplus.dll stdcall setuponly';
function GdipDisposeImage(Pic: LongWord): Integer;
  external 'GdipDisposeImage@gdiplus.dll stdcall setuponly';
function GdipCreateSolidFill(Color: Cardinal; var Brush: LongWord): Integer;
  external 'GdipCreateSolidFill@gdiplus.dll stdcall setuponly';
function GdipCreateLineBrushFromRectI(var Box: TBox; First, Last: Cardinal;
  Mode, Wrap: Integer; var Brush: LongWord): Integer;
  external 'GdipCreateLineBrushFromRectI@gdiplus.dll stdcall setuponly';
function GdipDeleteBrush(Brush: LongWord): Integer;
  external 'GdipDeleteBrush@gdiplus.dll stdcall setuponly';
function GdipFillRectangleI(G, Brush: LongWord; X, Y, W, H: Integer): Integer;
  external 'GdipFillRectangleI@gdiplus.dll stdcall setuponly';
function GdipCreatePath(Mode: Integer; var Path: LongWord): Integer;
  external 'GdipCreatePath@gdiplus.dll stdcall setuponly';
function GdipAddPathArcI(Path: LongWord; X, Y, W, H: Integer; Start, Sweep: Single): Integer;
  external 'GdipAddPathArcI@gdiplus.dll stdcall setuponly';
function GdipClosePathFigure(Path: LongWord): Integer;
  external 'GdipClosePathFigure@gdiplus.dll stdcall setuponly';
function GdipFillPath(G, Brush, Path: LongWord): Integer;
  external 'GdipFillPath@gdiplus.dll stdcall setuponly';
function GdipDeletePath(Path: LongWord): Integer;
  external 'GdipDeletePath@gdiplus.dll stdcall setuponly';
function GdipCreatePen1(Color: Cardinal; Width: Single; Units: Integer; var Pen: LongWord): Integer;
  external 'GdipCreatePen1@gdiplus.dll stdcall setuponly';
function GdipDrawLineI(G, Pen: LongWord; X, Y, U, V: Integer): Integer;
  external 'GdipDrawLineI@gdiplus.dll stdcall setuponly';
function GdipDeletePen(Pen: LongWord): Integer;
  external 'GdipDeletePen@gdiplus.dll stdcall setuponly';

// 标题栏和圆角使用窗口的真实坐标；图标直接取自与主程序相同的多尺寸 ICO。
function LoadBrand(Instance: LongWord; FileName: String; Kind, W, H, Flags: Integer): LongWord;
  external 'LoadImageW@user32.dll stdcall setuponly';
function DrawBrand(DC: LongWord; X, Y: Integer; Icon: LongWord; W, H, Step: Integer;
  Background: LongWord; Flags: Integer): Boolean;
  external 'DrawIconEx@user32.dll stdcall setuponly';
function DestroyIcon(Icon: LongWord): Boolean;
  external 'DestroyIcon@user32.dll stdcall setuponly';
function RoundRegion(X, Y, R, B, W, H: Integer): LongWord;
  external 'CreateRoundRectRgn@gdi32.dll stdcall setuponly';
function SetWindowRgn(Window: HWND; Region: LongWord; Redraw: Boolean): Integer;
  external 'SetWindowRgn@user32.dll stdcall setuponly';
function GetCursorPos(var P: TPoint): Boolean;
  external 'GetCursorPos@user32.dll stdcall setuponly';
function ScreenToClient(Window: HWND; var P: TPoint): Boolean;
  external 'ScreenToClient@user32.dll stdcall setuponly';
function GetCapture: HWND;
  external 'GetCapture@user32.dll stdcall setuponly';
function ReleaseCapture: Boolean;
  external 'ReleaseCapture@user32.dll stdcall setuponly';
function SetTimer(Window: HWND; Id: LongWord; Interval: Cardinal; Callback: LongWord): LongWord;
  external 'SetTimer@user32.dll stdcall setuponly';
function KillTimer(Window: HWND; Id: LongWord): Boolean;
  external 'KillTimer@user32.dll stdcall setuponly';

var
  Surface: TPanel;
  Scene: TBitmapImage;
  Backdrop, Frame: TBitmap;
  Token, Graphics, Timer: LongWord;
  Hot, Pressed, FocusedItem, Page, Percent: Integer;
  DesktopLink, ChangedLink, InAction: Boolean;
  LayoutWidth: Integer;
  Actions: array[1..6] of TNewButton;
  Targets: array[1..6] of TLabel;

function CopyFrame(Dest: LongWord; X, Y, W, H: Integer; Source: LongWord;
  SX, SY, Mode: Integer): Boolean;
  external 'BitBlt@gdi32.dll stdcall setuponly';
function GetSystemMetrics(Index: Integer): Integer;
  external 'GetSystemMetrics@user32.dll stdcall setuponly';

// 根据系统 DPI 缩放，低分辨率和大字体环境下为窗口两侧与任务栏留出余量。
function S(N: Integer): Integer;
begin
  Result := MulDiv(N, LayoutWidth, ViewW);
end;

procedure BeginDraw(Image: TBitmap);
begin
  if GdipCreateFromHDC(Image.Canvas.Handle, Graphics) <> 0 then
    RaiseException('无法创建安装向导画布。');
  GdipSetSmoothingMode(Graphics, 4);
end;

procedure EndDraw;
begin
  GdipDeleteGraphics(Graphics);
end;

// 四角沿同一条路径顺时针连接。轨道较短时将半径限制在短边的一半。
procedure Tile(X, Y, W, H, R: Integer; Color: Cardinal);
var
  Brush, Path: LongWord;
  D, Right, Bottom: Integer;
begin
  if (W <= 0) or (H <= 0) then Exit;
  D := 2 * R;
  if D > W then D := W;
  if D > H then D := H;
  D := S(D);
  Right := S(X + W) - D;
  Bottom := S(Y + H) - D;
  GdipCreateSolidFill(Color, Brush);
  GdipCreatePath(0, Path);
  GdipAddPathArcI(Path, S(X), S(Y), D, D, 180, 90);
  GdipAddPathArcI(Path, Right, S(Y), D, D, 270, 90);
  GdipAddPathArcI(Path, Right, Bottom, D, D, 0, 90);
  GdipAddPathArcI(Path, S(X), Bottom, D, D, 90, 90);
  GdipClosePathFigure(Path);
  GdipFillPath(Graphics, Brush, Path);
  GdipDeletePath(Path);
  GdipDeleteBrush(Brush);
end;

// 矢量绘制窗口按钮、目录、安装和完成符号，避免依赖字体中的特殊字符。
procedure Stroke(X, Y, U, V: Integer; Color: Cardinal);
var Pen: LongWord;
begin
  GdipCreatePen1(Color, S(2), 2, Pen);
  GdipDrawLineI(Graphics, Pen, S(X), S(Y), S(U), S(V));
  GdipDeletePen(Pen);
end;

procedure LabelAt(Image: TBitmap; X, CY, Size: Integer; Text: String;
  Color: TColor; Bold, Centered: Boolean);
var C: TCanvas;
begin
  C := Image.Canvas;
  C.Brush.Style := bsClear;
  C.Font.Name := 'Microsoft YaHei UI';
  C.Font.Height := -S(Size);
  if Bold then C.Font.Style := [fsBold] else C.Font.Style := [];
  C.Font.Color := Color;
  X := S(X);
  if Centered then X := X - C.TextWidth(Text) div 2;
  C.TextOut(X, S(CY) - C.TextHeight(Text) div 2, Text);
end;

// 一次解码星夜木屋，缓存品牌、版本和压暗层；后续进度与悬停不再重采样插画。
procedure MakeBackdrop;
var
  Boot: TStartup;
  Pic, Brush, Logo: LongWord;
  Box: TBox;
  BrandRight: Integer;
begin
  Boot.Version := 1;
  if GdiplusStartup(Token, Boot, 0) <> 0 then RaiseException('无法初始化安装界面。');
  ExtractTemporaryFile('starlight.png');
  ExtractTemporaryFile('ko.ico');
  Backdrop := TBitmap.Create;
  Backdrop.Width := S(ViewW);
  Backdrop.Height := S(ViewH);
  Frame := TBitmap.Create;
  Frame.Width := Backdrop.Width;
  Frame.Height := Backdrop.Height;
  if GdipLoadImageFromFile(ExpandConstant('{tmp}\starlight.png'), Pic) <> 0 then
    RaiseException('无法读取安装封面。');
  BeginDraw(Backdrop);
  GdipCreateSolidFill(Base, Brush);
  GdipFillRectangleI(Graphics, Brush, -1, -1, Backdrop.Width + 2, Backdrop.Height + 2);
  GdipDeleteBrush(Brush);
  GdipDrawImageRectI(Graphics, Pic, 0, 0, Backdrop.Width, S(SkyH));
  GdipDisposeImage(Pic);
  Box.X := 0;
  Box.Y := S(108);
  Box.W := Backdrop.Width;
  Box.H := S(SkyH) - Box.Y;
  GdipCreateLineBrushFromRectI(Box, $00071126, $FC101C31, 1, 0, Brush);
  GdipFillRectangleI(Graphics, Brush, 0, Box.Y, Box.W, Box.H);
  GdipDeleteBrush(Brush);
  EndDraw;
  Logo := LoadBrand(0, ExpandConstant('{tmp}\ko.ico'), 1, S(52), S(52), $10);
  DrawBrand(Backdrop.Canvas.Handle, S(30), S(221), Logo, S(52), S(52), 0, 0, 3);
  DestroyIcon(Logo);
  LabelAt(Backdrop, 96, 246, 37, 'KoLauncher', clWhite, True, False);
  BrandRight := (S(96) + Backdrop.Canvas.TextWidth('KoLauncher')) * ViewW div Backdrop.Width;
  LabelAt(Backdrop, BrandRight + 14, 254, 15, 'v{#KoVersion}', SoftText, False, False);
end;

// 每个动作的绘制、光标命中和焦点提示共用一份矩形数据。
function BoundsOf(Item: Integer): TBox;
var B: TBox;
begin
  B.X := 0; B.Y := 0; B.W := 0; B.H := 0;
  case Item of
    Browse: begin B.X := 656; B.Y := 346; B.W := 56; B.H := 48; end;
    Shortcut: begin B.X := 32; B.Y := 434; B.W := 182; B.H := 40; end;
    Primary: begin B.X := 506; B.Y := 428; B.W := 206; B.H := 52; end;
    Minimize: begin B.X := 654; B.Y := 14; B.W := 36; B.H := 34; end;
    Dismiss: begin B.X := 694; B.Y := 14; B.W := 36; B.H := 34; end;
    Secondary: begin B.X := 380; B.Y := 428; B.W := 112; B.H := 52; end;
  end;
  Result := B;
end;

function ActiveItem(Item: Integer): Boolean;
begin
  Result := (Hot = Item) or (FocusedItem = Item);
end;

procedure DrawHeader;
var C: Cardinal;
begin
  C := $AE091328;
  if ActiveItem(Minimize) then C := $EF2B446D;
  Tile(654, 14, 36, 34, 12, C);
  C := $AE091328;
  if ActiveItem(Dismiss) then C := $FFE05A59;
  Tile(694, 14, 36, 34, 12, C);
  Stroke(665, 31, 679, 31, $FFFFFFFF);
  Stroke(706, 25, 718, 37, $FFFFFFFF);
  Stroke(706, 37, 718, 25, $FFFFFFFF);
end;

procedure DrawOptions;
var C: Cardinal;
begin
  // 路径编辑器不带系统边框，编辑状态和目录按钮都能点亮同一根轮廓。
  C := Edge;
  if (FocusedItem = -1) or ActiveItem(Browse) then C := Ice;
  Tile(32, 346, 680, 48, 12, C);
  Tile(33, 347, 678, 46, 11, Field);
  if ActiveItem(Browse) then Tile(660, 350, 48, 40, 10, $FF253E62);
  Stroke(674, 363, 682, 363, Ice);
  Stroke(682, 363, 686, 366, Ice);
  Stroke(686, 366, 694, 366, Ice);
  Stroke(694, 365, 694, 378, Ice);
  Stroke(695, 378, 673, 378, Ice);
  Stroke(674, 378, 674, 362, Ice);
  // 快捷方式采用整行点击。开关的圆点位置和颜色共同表达状态。
  C := $FF49617F;
  if ActiveItem(Shortcut) then C := $FF6A85A9;
  if DesktopLink then begin
    C := Ice;
    if ActiveItem(Shortcut) then C := $FFD2EDFF;
  end;
  Tile(32, 443, 40, 22, 11, C);
  if DesktopLink then Tile(53, 446, 16, 16, 8, Base)
  else Tile(35, 446, 16, 16, 8, $FFFFFFFF);
end;

// 操作区只在当前步骤开放相关动作，底层向导按钮仍负责最终验证和退出。
procedure Paint;
var C: Cardinal;
    Heading, Action, Detail: String;
    Cut: Integer;
begin
  // 外部画笔不会触发 Delphi 的写时复制。每帧显式拷贝到独立画布，避免修改背景缓存。
  CopyFrame(Frame.Canvas.Handle, 0, 0, Frame.Width, Frame.Height,
    Backdrop.Canvas.Handle, 0, 0, $CC0020);
  Heading := '';
  Action := '';
  Detail := '';
  case Page of
    wpSelectDir: begin
      Heading := '安装位置';
      Action := '立即安装';
    end;
    wpPreparing: begin
      Heading := '正在准备安装';
      if WizardForm.PreparingMemo.Visible then begin
        // 安装目录仍被占用时显示实际进程名，提示用户自行退出，然后重新触发检查。
        Heading := '请先关闭以下程序，再返回安装';
        Detail := WizardForm.PreparingMemo.Lines.CommaText;
        Action := '返回';
      end else if WizardForm.PreparingLabel.Visible then begin
        Heading := '暂时无法安装';
        Detail := WizardForm.PreparingLabel.Caption;
        Action := '返回';
      end;
    end;
    wpInstalling: begin
      Heading := '正在安装';
      Detail := WizardForm.FilenameLabel.Caption;
    end;
    wpFinished: begin
      Heading := '安装完成';
      Detail := WizardDirValue;
      // 需要重启时优先让用户自行安排时间，不把完成动作解释为立即重启。
      if WizardForm.YesRadio.Visible then Detail := '请在重新启动电脑后打开 KoLauncher。';
      if WizardForm.RunList.Items.Count > 0 then Action := '打开启动器'
      else Action := '完成';
    end;
  end;
  // 查询向导的路径、文件名和任务列表可能释放空闲的设备上下文。
  // 所有数据先读取完，再让 GDI+ 以一次完整绘制提交图标和控件。
  BeginDraw(Frame);
  DrawHeader;
  case Page of
    wpSelectDir: DrawOptions;
    wpInstalling: begin
      Tile(32, 395, 680, 10, 5, Edge);
      Tile(32, 395, (680 * Percent) div 100, 10, 5, Gold);
    end;
    wpFinished: begin
      if ActiveItem(Secondary) then Tile(380, 428, 112, 52, 12, $FF243958);
      Tile(32, 324, 38, 38, 19, $FF264565);
      Stroke(42, 343, 49, 350, Ice);
      Stroke(48, 350, 61, 336, Ice);
    end;
  end;
  if Action <> '' then begin
    C := Gold;
    if ActiveItem(Primary) then C := $FFFFD398;
    if Pressed = Primary then C := $FFF1A659;
    Tile(506, 428, 206, 52, 12, C);
    if Page = wpSelectDir then begin
      Stroke(562, 444, 562, 458, $FF261D26);
      Stroke(556, 452, 562, 458, $FF261D26);
      Stroke(562, 458, 568, 452, $FF261D26);
      Stroke(553, 463, 571, 463, $FF261D26);
    end;
  end;
  EndDraw;
  case Page of
    wpSelectDir: begin
      LabelAt(Frame, 32, 322, 16, Heading, WhiteText, True, False);
      LabelAt(Frame, 84, 454, 15, '创建桌面快捷方式', WhiteText, False, False);
      LabelAt(Frame, 625, 454, 18, Action, DarkText, True, True);
    end;
    wpInstalling: begin
      LabelAt(Frame, 32, 353, 21, Heading, WhiteText, True, False);
      LabelAt(Frame, 675, 353, 20, IntToStr(Percent) + '%', $78BFFF, True, True);
    end;
    wpPreparing, wpFinished: begin
      if Page = wpFinished then begin
        LabelAt(Frame, 84, 343, 23, Heading, WhiteText, True, False);
        if WizardForm.RunList.Items.Count > 0 then
          LabelAt(Frame, 436, 454, 16, '关闭', SoftText, False, True);
      end else LabelAt(Frame, 32, 338, 20, Heading, WhiteText, True, False);
      LabelAt(Frame, 609, 454, 18, Action, DarkText, True, True);
    end;
  end;
  // 文件名和目标目录可能很长，保留盘符和末尾文件名。
  if Detail <> '' then begin
    // 使用当前字体测宽。保留路径两端，中文文件名与窄字母都不会超出内容区。
    Frame.Canvas.Font.Name := 'Microsoft YaHei UI';
    Frame.Canvas.Font.Height := -S(15);
    Frame.Canvas.Font.Style := [];
    if Frame.Canvas.TextWidth(Detail) > S(680) then begin
      if Length(Detail) > 100 then
        Detail := Copy(Detail, 1, 40) + '…' + Copy(Detail, Length(Detail) - 59, 60);
      while (Length(Detail) > 4) and (Frame.Canvas.TextWidth(Detail) > S(680)) do begin
        Cut := Length(Detail) * 2 div 5;
        Detail := Copy(Detail, 1, Cut - 1) + '…' + Copy(Detail, Cut + 2, Length(Detail));
      end;
    end;
    if Page = wpInstalling then LabelAt(Frame, 32, 436, 14, Detail, SoftText, False, False)
    else LabelAt(Frame, 32, 389, 15, Detail, SoftText, False, False);
  end;
  CopyFrame(Scene.Bitmap.Canvas.Handle, 0, 0, Frame.Width, Frame.Height,
    Frame.Canvas.Handle, 0, 0, $CC0020);
  Scene.Repaint;
end;

function Allowed(Item: Integer): Boolean;
begin
  case Item of
    Minimize: Result := True;
    Dismiss: Result := (Page = wpFinished) or WizardForm.CancelButton.Visible;
    Browse, Shortcut: Result := Page = wpSelectDir;
    Primary: Result := (Page = wpSelectDir) or (Page = wpFinished) or
      ((Page = wpPreparing) and WizardForm.BackButton.Visible);
    Secondary: Result := (Page = wpFinished) and (WizardForm.RunList.Items.Count > 0);
  else Result := False;
  end;
end;

function Hit: Integer;
var
  P: TPoint;
  B: TBox;
  I: Integer;
begin
  Result := 0;
  if not GetCursorPos(P) or not ScreenToClient(Surface.Handle, P) then Exit;
  for I := 1 to 6 do begin
    B := BoundsOf(I);
    if Allowed(I) and (P.X >= S(B.X)) and (P.X < S(B.X + B.W)) and
       (P.Y >= S(B.Y)) and (P.Y < S(B.Y + B.H)) then begin
      Result := I;
      Exit;
    end;
  end;
  if (P.Y >= 0) and (P.Y < S(SkyH)) then Result := -1;
end;

procedure ActivateItem(Item: Integer);
var NewDir: String;
begin
  if not Allowed(Item) then Exit;
  // 引擎写入文件期间会泵送窗口消息，允许取消和最小化，防止重复提交安装请求。
  if Item = Minimize then begin
    SendMessage(WizardForm.Handle, $112, $F020, 0);
    Exit;
  end;
  if (Item = Dismiss) and (Page <> wpFinished) then begin
    if WizardForm.CancelButton.Enabled then WizardForm.Close;
    Exit;
  end;
  if InAction then Exit;
  InAction := True;
  try
    case Item of
      Browse: begin
        NewDir := WizardForm.DirEdit.Text;
        if BrowseForFolder('选择安装目录', NewDir, True) then begin
          WizardForm.DirEdit.Text := NewDir;
          WizardForm.DirEdit.SelStart := Length(NewDir);
        end;
      end;
      Shortcut: begin
        DesktopLink := not DesktopLink;
        ChangedLink := True;
        if DesktopLink then WizardSelectTasks('desktopicon')
        else WizardSelectTasks('!desktopicon');
        Paint;
      end;
      Primary, Secondary, Dismiss: begin
        if Page = wpFinished then begin
          // 仅明确点击启动才执行 [Run]。关闭和稍后打开都不会在后台启动程序。
          if WizardForm.RunList.Items.Count > 0 then
            WizardForm.RunList.Checked[0] := Item = Primary;
          WizardForm.NextButton.OnClick(WizardForm.NextButton);
        end else if Page = wpPreparing then
          WizardForm.BackButton.OnClick(WizardForm.BackButton)
        else WizardForm.NextButton.OnClick(WizardForm.NextButton);
      end;
    end;
  finally
    InAction := False;
  end;
end;

procedure OnAction(Sender: TObject);
begin
  ActivateItem(TComponent(Sender).Tag);
end;

// 原生编辑器保留光标、输入法和粘贴能力。其余动作保留独立的键盘焦点和可访问名称。
procedure Pulse(Window: HWND; Msg: Cardinal; Id: LongWord; Time: Cardinal);
var I, NextHot, NextPress, NextFocus: Integer;
begin
  if (Timer = 0) or not Surface.Showing or not WizardForm.Active then Exit;
  NextHot := Hit;
  NextPress := 0;
  NextFocus := 0;
  if GetCapture = Surface.Handle then begin
    if NextHot = -1 then begin
      ReleaseCapture;
      SendMessage(WizardForm.Handle, $A1, 2, 0);
      Exit;
    end;
    NextPress := NextHot;
  end;
  if WizardForm.DirEdit.Focused then NextFocus := -1;
  for I := 1 to 6 do
    if Actions[I].Focused then NextFocus := I;
  if (Hot = NextHot) and (Pressed = NextPress) and (FocusedItem = NextFocus) then Exit;
  Hot := NextHot;
  Pressed := NextPress;
  FocusedItem := NextFocus;
  if Hot > 0 then Scene.Cursor := crHand else Scene.Cursor := crDefault;
  Paint;
end;

procedure CreateAction(Item: Integer; Name: String);
var B: TBox;
begin
  // 每个目标使用独立命中区，按下后滑出目标再松开不会误触相邻动作。
  B := BoundsOf(Item);
  Targets[Item] := TLabel.Create(WizardForm);
  with Targets[Item] do begin
    Parent := Surface;
    AutoSize := False;
    Transparent := True;
    Caption := '';
    SetBounds(S(B.X), S(B.Y), S(B.W), S(B.H));
    Tag := Item;
    Cursor := crHand;
    OnClick := @OnAction;
  end;
  Actions[Item] := TNewButton.Create(WizardForm);
  with Actions[Item] do begin
    Parent := Surface;
    SetBounds(-4, 0, 2, 2);
    Caption := Name;
    Tag := Item;
    OnClick := @OnAction;
  end;
end;

procedure InitializeWizard;
begin
  // 不接管静默部署，命令行路径、任务参数和原有更新流程照常生效。
  if WizardSilent then Exit;
  LayoutWidth := ScaleX(ViewW);
  if LayoutWidth > GetSystemMetrics(0) - 32 then LayoutWidth := GetSystemMetrics(0) - 32;
  if S(ViewH) > GetSystemMetrics(1) - 88 then
    LayoutWidth := MulDiv(GetSystemMetrics(1) - 88, ViewW, ViewH);
  MakeBackdrop;
  WizardForm.BorderStyle := bsNone;
  WizardForm.Constraints.MinWidth := 0;
  WizardForm.Constraints.MinHeight := 0;
  WizardForm.ClientWidth := S(ViewW);
  WizardForm.ClientHeight := S(ViewH);
  WizardForm.Color := $311C10;
  SetWindowRgn(WizardForm.Handle, RoundRegion(0, 0, S(ViewW)+1, S(ViewH)+1, S(24), S(24)), True);
  Surface := TPanel.Create(WizardForm);
  Surface.Parent := WizardForm;
  Surface.Align := alClient;
  Surface.BevelOuter := bvNone;
  Surface.Color := WizardForm.Color;
  Surface.Caption := '';
  Surface.BringToFront;
  Scene := TBitmapImage.Create(WizardForm);
  Scene.Parent := Surface;
  Scene.AutoSize := False;
  Scene.Bitmap.Width := S(ViewW);
  Scene.Bitmap.Height := S(ViewH);
  Scene.SetBounds(0, 0, S(ViewW), S(ViewH));
  // 直接移动 Inno 原本的输入框，不维护路径副本，覆盖安装时保留已选位置。
  with WizardForm.DirEdit do begin
    Parent := Surface;
    Anchors := [akLeft, akTop];
    AutoSize := False;
    BorderStyle := bsNone;
    Color := $26140A;
    Font.Name := 'Microsoft YaHei UI';
    Font.Height := -S(15);
    Font.Color := $FFF6F1;
    SetBounds(S(48), S(359), S(598), S(24));
  end;
  WizardForm.NextButton.TabStop := False;
  WizardForm.CancelButton.TabStop := False;
  WizardForm.BackButton.TabStop := False;
  CreateAction(Browse, '选择安装目录');
  CreateAction(Shortcut, '创建桌面快捷方式');
  CreateAction(Primary, '立即安装');
  CreateAction(Secondary, '关闭');
  CreateAction(Minimize, '最小化');
  CreateAction(Dismiss, '退出安装');
  Timer := SetTimer(WizardForm.Handle, 904, 32, CreateCallback(@Pulse));
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  // 快捷方式设置已移入目录页，安装器仍负责保存及读取此前的任务选择。
  Result := (PageID = wpSelectTasks) and not WizardSilent;
  // 某些安装流程在离开目录页后才创建任务列表，在这里同步一次已更改的选择。
  if Result and ChangedLink then begin
    if DesktopLink then WizardSelectTasks('desktopicon')
    else WizardSelectTasks('!desktopicon');
  end;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  // 正在占用文件的程序必须由用户处理，禁止通过回车绕过安装前检查。
  Result := WizardSilent or (CurPageID <> wpPreparing);
end;

procedure CurPageChanged(CurPageID: Integer);
var I: Integer;
begin
  if WizardSilent then Exit;
  Page := CurPageID;
  Hot := 0;
  Pressed := 0;
  FocusedItem := 0;
  Surface.BringToFront;
  WizardForm.DirEdit.Visible := Page = wpSelectDir;
  if Page = wpSelectDir then begin
    if not ChangedLink then DesktopLink := WizardIsTaskSelected('desktopicon');
    Actions[Primary].Caption := '立即安装';
  end;
  if Page = wpPreparing then WizardForm.PreparingNoRadio.Checked := True;
  if Page = wpFinished then begin
    if WizardForm.YesRadio.Visible then WizardForm.NoRadio.Checked := True;
    Actions[Primary].Caption := '打开启动器';
    // 系统关闭、Alt+F4 也遵循先关闭的语义，明确点击打开时再勾选。
    if WizardForm.RunList.Items.Count > 0 then WizardForm.RunList.Checked[0] := False;
  end;
  for I := 1 to 6 do begin
    Actions[I].Visible := Allowed(I);
    Targets[I].Visible := Actions[I].Visible;
  end;
  Paint;
end;

procedure CurInstallProgressChanged(CurProgress, MaxProgress: Integer);
var Next: Integer;
begin
  if WizardSilent or (MaxProgress <= 0) then Exit;
  // 使用引擎提供的真实进度。先做浮点换算，以免大文件乘以 100 后超出整数上限。
  Next := Trunc(100.0 * CurProgress / MaxProgress);
  if Percent = Next then Exit;
  Percent := Next;
  Paint;
end;

procedure CancelButtonClick(CurPageID: Integer; var Cancel, Confirm: Boolean);
begin
  if CurPageID = wpSelectDir then Confirm := False;
end;

procedure DeinitializeSetup;
begin
  // 先停掉窗口回调，保证画布销毁后不会再收到悬停刷新。
  if Timer <> 0 then begin
    KillTimer(WizardForm.Handle, Timer);
    Timer := 0;
  end;
  if Frame <> nil then Frame.Free;
  if Backdrop <> nil then Backdrop.Free;
  if Token <> 0 then GdiplusShutdown(Token);
end;
