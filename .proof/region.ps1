param([string]$Exe, [string]$Out, [string]$Kind)
$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force $Out | Out-Null
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text; using System.Collections.Generic;
public class W {
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f,uint x,uint y,uint d,UIntPtr e);
  [DllImport("user32.dll")] public static extern void keybd_event(byte k,byte s,uint f,UIntPtr e);
  [DllImport("user32.dll")] static extern bool EnumWindows(P p,IntPtr l);
  [DllImport("user32.dll")] static extern int GetWindowText(IntPtr h,StringBuilder s,int n);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out uint p);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out R r);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h,int c);
  [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h,int i);
  [DllImport("user32.dll")] static extern IntPtr SendMessageTimeout(IntPtr h,uint m,IntPtr w,IntPtr l,uint f,uint t,out IntPtr r);
  public static double Ping(IntPtr h){ var t=System.Diagnostics.Stopwatch.StartNew(); IntPtr r; SendMessageTimeout(h,0,IntPtr.Zero,IntPtr.Zero,0,3000,out r); return t.Elapsed.TotalMilliseconds; }
  public static string Title(IntPtr h){ var s=new StringBuilder(200); GetWindowText(h,s,200); return s.ToString(); }
  public struct R { public int l,t,r,b; }
  delegate bool P(IntPtr h,IntPtr l);
  public static List<string> List(uint pid){ var o=new List<string>(); EnumWindows((h,l)=>{ uint p; GetWindowThreadProcessId(h,out p); if(p==pid){ var s=new StringBuilder(200); GetWindowText(h,s,200); R r; GetWindowRect(h,out r); if(IsWindowVisible(h)) o.Add(h+" ["+s+"] "+r.l+","+r.t+" "+(r.r-r.l)+"x"+(r.b-r.t)+" ex="+GetWindowLong(h,-20).ToString("x")+(h==GetForegroundWindow()?" FOREGROUND":"")); } return true; },IntPtr.Zero); return o; }
  public static List<IntPtr> Handles(uint pid){ var o=new List<IntPtr>(); EnumWindows((h,l)=>{ uint p; GetWindowThreadProcessId(h,out p); if(p==pid&&IsWindowVisible(h)) o.Add(h); return true; },IntPtr.Zero); return o; }
}
'@
[W]::SetProcessDPIAware() | Out-Null
$script:n = 0
function Shot($name) {
  $b = [Windows.Forms.SystemInformation]::VirtualScreen
  $i = [Drawing.Bitmap]::new($b.Width, $b.Height); $g = [Drawing.Graphics]::FromImage($i)
  $g.CopyFromScreen($b.X, $b.Y, 0, 0, $i.Size)
  $i.Save((Join-Path $Out ('{0:d2}-{1}.png' -f $script:n++, $name)), [Drawing.Imaging.ImageFormat]::Png); $g.Dispose(); $i.Dispose()
  Write-Output "--- $name"; [W]::List($script:p.Id); $f=[W]::GetForegroundWindow(); $q=Get-Process | Where-Object MainWindowHandle -eq $f; "foreground: $($q.ProcessName) $f"
}
function Find($name, $win = '*') {
  $c = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $name)
  foreach ($h in [W]::Handles($script:p.Id)) {
    if ([W]::Title($h) -notlike $win) { continue }
    try { $w = [Windows.Automation.AutomationElement]::FromHandle($h)
      foreach ($e in $w.FindAll([Windows.Automation.TreeScope]::Descendants, $c)) { $r = $e.Current.BoundingRectangle; if ($r.Width -gt 1 -and !$e.Current.IsOffscreen) { return $r } } } catch {}
  }
}
function MoveTo($x, $y) { [W]::SetCursorPos($x, $y) | Out-Null; [W]::mouse_event(1,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 60 }
function Click($x, $y) { MoveTo $x $y; Start-Sleep -Milliseconds 120; [W]::mouse_event(2,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 80; [W]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 500 }
function Hit($name, $secs = 20, $win = '*') {
  $end = (Get-Date).AddSeconds($secs)
  do { $r = Find $name $win; if ($r) { Write-Output "hit $name at $r"; Click ([int]($r.X + $r.Width/2)) ([int]($r.Y + $r.Height/2)); return }; Start-Sleep -Milliseconds 400 } while ((Get-Date) -lt $end)
  Write-Output "MISSING $name"
}
function Drag($a, $b, $c, $d) { MoveTo $a $b; Start-Sleep -Milliseconds 150; [W]::mouse_event(2,0,0,0,[UIntPtr]::Zero); for ($i=1;$i -le 12;$i++) { MoveTo ([int]($a+($c-$a)*$i/12)) ([int]($b+($d-$b)*$i/12)) }; [W]::mouse_event(4,0,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 350 }
function Key($vk) { [W]::keybd_event($vk,0,0,[UIntPtr]::Zero); Start-Sleep -Milliseconds 40; [W]::keybd_event($vk,0,2,[UIntPtr]::Zero); Start-Sleep -Milliseconds 400 }
function Launch($data) {
  New-Item -ItemType Directory -Force $data | Out-Null
  '{"guided_setup_state":"completed","walkthrough_snap_mode":"screen","walkthrough_auto_mode":false,"walkthrough_minimize_to_tray":false,"walkthrough_intro_seen":true,"walkthrough_capture_delay":0,"update_check_on_startup":false}' | Set-Content -Encoding ascii (Join-Path $data 'openwhisper_settings.json')
  $env:OPENWHISPER_DATA_DIR = $data
  $env:RUNE_FRAME_LOG = $script:log
  $script:p = Start-Process $Exe -PassThru
  Start-Sleep 12
}

$script:log = Join-Path $env:RUNNER_TEMP "frames-$Kind.jsonl"
$dwm = (Get-Process dwm | Select-Object -First 1).Id
function Cpu($id) { (Get-Process -Id $id).TotalProcessorTime.TotalMilliseconds }
function Lines { if (Test-Path $script:log) { $f=[IO.File]::Open($script:log,'Open','Read','ReadWrite'); $r=[IO.StreamReader]::new($f); $n=0; while ($null -ne $r.ReadLine()) { $n++ }; $r.Dispose(); $n } else { 0 } }
function Measure-Step($name, $secs, [scriptblock]$do = $null) {
  $w = @([W]::Handles($script:p.Id))[0]
  $a = Cpu $script:p.Id; $d = Cpu $dwm; $n = Lines; $t = [Diagnostics.Stopwatch]::StartNew()
  if ($do) { & $do }
  $pings = @(); $busy = 0; $last = Cpu $script:p.Id
  while ($t.Elapsed.TotalSeconds -lt $secs) { $pings += [W]::Ping($w); Start-Sleep -Milliseconds 40; $c = Cpu $script:p.Id; if ($c - $last -gt 20) { $busy = $t.Elapsed.TotalSeconds }; $last = $c }
  $s = $t.Elapsed.TotalSeconds; $p = $pings | Sort-Object
  'STEP {0,-34} {1,5:n1}s app={2,6:n0}ms ({3,5:n1}%) dwm={4,6:n0}ms ({5,5:n1}%) frames={6,5} ({7,5:n1}/s) ui-lag median={8:n1} max={9:n1}ms lastbusy={10:n1}s windows={11}' -f $name,$s,((Cpu $script:p.Id)-$a),(((Cpu $script:p.Id)-$a)/$s/10),((Cpu $dwm)-$d),(((Cpu $dwm)-$d)/$s/10),((Lines)-$n),(((Lines)-$n)/$s),$p[[int]($p.Count/2)],$p[-1],$busy,@([W]::Handles($script:p.Id)).Count
}
$data = Join-Path $env:RUNNER_TEMP "ow-$Kind"
$bar = '*Live Ink Controls'; $col = 'RustyWhisper Walkthrough'
Get-Process WindowsTerminal -ErrorAction SilentlyContinue | ForEach-Object { [W]::ShowWindow($_.MainWindowHandle, 6) | Out-Null }
$note = Start-Process notepad -PassThru; Start-Sleep 3
Launch $data
Hit 'Walkthrough'; Start-Sleep 1
Measure-Step 'app open, not recording' 6
Hit 'Start Walkthrough'; Start-Sleep 5; Shot 'recording'
Measure-Step 'recording, no region' 8
Hit 'Region' 8 $bar; Start-Sleep 1; Shot 'region-armed'
Measure-Step 'region tool in hand, idle' 5
Measure-Step 'dragging a region' 4 { Drag 300 250 1200 850 }
Start-Sleep 2; Shot 'region-picked'
Measure-Step 'recording after region' 8
Click 60 1000
Measure-Step 'after region, other app focused' 8
1..10 | ForEach-Object { Measure-Step "screenshot $_" 5 { Hit 'Snap Step' 5 $col | Out-Null } }
Shot 'ten-shots'
Measure-Step 'recording, ten screenshots' 8
Hit 'Region' 5 $col; Start-Sleep 1
Hit 'Snap Step' 5 $col; Start-Sleep 3; Shot 'picker'
Measure-Step 'picker open, idle' 4
Measure-Step 'picker drag' 4 { Drag 300 250 1200 850 }
Measure-Step 'picker keep' 5 { Key 0x0D }
Shot 'picker-kept'
Measure-Step 'recording after picker' 8
Measure-Step 'finish' 10 { Hit 'Finish' 8 $col | Out-Null }
Shot 'finished'
Measure-Step 'after finish' 8
Stop-Process $script:p.Id -Force; Stop-Process $note.Id -Force -ErrorAction SilentlyContinue
Get-ChildItem $data -Recurse -Include *.log -ErrorAction SilentlyContinue | ForEach-Object { Copy-Item $_.FullName (Join-Path $Out $_.Name) }
Copy-Item $script:log $Out -ErrorAction SilentlyContinue
