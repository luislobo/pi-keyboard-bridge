using System.Collections.Concurrent;
using System.Diagnostics;
using System.Net.Security;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;

namespace PiKeyboardBridge;

record Config(string Host, int Port, string Token, string CertificateSha256, bool MacBookModifierPlacement = false);
record Status(string Target, bool Ready, bool Connected, string Fault);

static class Program
{
    [STAThread]
    static void Main(string[] args)
    {
        string configPath = ConfigStore.DefaultPath;
        int ci = Array.IndexOf(args, "--config");
        if (ci >= 0) configPath = args[ci + 1];
        try
        {
            int checks = Array.IndexOf(args, "--check-settings");
            if (checks >= 0) { ApplicationConfiguration.Initialize(); SettingsChecks.Run(args[checks + 1]); return; }
            Config config;
            bool needsSettings = false;
            try
            {
                config = ConfigStore.Read(configPath);
                try { config = ConfigStore.Validate(config); }
                catch (ArgumentException) { needsSettings = true; }
            }
            catch (Exception ex) when (ex is IOException or JsonException or ArgumentException)
            { config = ConfigStore.Empty; needsSettings = true; }
            if (args.Contains("--probe"))
            {
                int pi = Array.IndexOf(args, "--probe");
                try { if (needsSettings) throw new ArgumentException("Connection settings are missing or invalid."); File.WriteAllText(args[pi + 1], Probe(config).GetAwaiter().GetResult()); }
                catch (Exception ex) { File.WriteAllText(args[pi + 1], JsonSerializer.Serialize(new { error = ex.Message })); Environment.ExitCode = 1; }
                return;
            }
            ApplicationConfiguration.Initialize();
            using var single = new Mutex(true, "Local\\PiKeyboardBridge", out bool created);
            if (!created) { MessageBox.Show("Pi Keyboard Bridge is already running. Open it from the system tray."); return; }
            if (needsSettings || args.Contains("--settings"))
            {
                using var settings = new SettingsDialog(config, configPath);
                if (settings.ShowDialog() == DialogResult.OK) config = settings.Result!;
                else if (needsSettings) return;
            }
            Application.Run(new BridgeForm(config, configPath));
        }
        catch (Exception ex) { MessageBox.Show(ex.Message, "Pi Keyboard Bridge"); }
    }
    public static async Task<SslStream> Connect(Config c, CancellationToken ct)
    {
        if (!c.Host.Equals("auto", StringComparison.OrdinalIgnoreCase)) return await ConnectEndpoint(c, ct);
        await foreach (var endpoint in Discovery.Find(ct))
        {
            using var attempt = CancellationTokenSource.CreateLinkedTokenSource(ct);
            attempt.CancelAfter(TimeSpan.FromMilliseconds(1200));
            try { return await ConnectEndpoint(c with { Host = endpoint.Address.ToString(), Port = endpoint.Port }, attempt.Token); }
            catch (Exception ex) when (!ct.IsCancellationRequested && ex is SocketException or IOException or System.Security.Authentication.AuthenticationException or OperationCanceledException) { }
        }
        ct.ThrowIfCancellationRequested();
        throw new IOException("No Pi with the paired certificate was found. Check the network or enter its address.");
    }
    static async Task<SslStream> ConnectEndpoint(Config c, CancellationToken ct)
    {
        var tcp = new TcpClient { NoDelay = true };
        try
        {
            await tcp.ConnectAsync(c.Host, c.Port, ct);
            var tls = new SslStream(tcp.GetStream(), false, (_, cert, _, _) => cert != null &&
                string.Equals(Convert.ToHexString(SHA256.HashData(cert.GetRawCertData())), c.CertificateSha256.Replace(":", ""), StringComparison.OrdinalIgnoreCase));
            try { await tls.AuthenticateAsClientAsync(new SslClientAuthenticationOptions { TargetHost = c.Host }, ct); }
            catch { tls.Dispose(); throw; }
            return tls;
        }
        catch { tcp.Dispose(); throw; }
    }
    public static async Task<string> Probe(Config c, CancellationToken ct = default)
    {
        using var cancel = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cancel.CancelAfter(TimeSpan.FromSeconds(12));
        using var tls = await Connect(c, cancel.Token);
        using var w = new StreamWriter(tls, new UTF8Encoding(false), 1024, true) { AutoFlush = true };
        using var r = new StreamReader(tls, Encoding.UTF8, false, 1024, true);
        await w.WriteLineAsync(JsonSerializer.Serialize(new { type = "auth", token = c.Token }));
        string line = await r.ReadLineAsync(cancel.Token) ?? throw new IOException("Authentication refused");
        return line;
    }
}

sealed class Link : IDisposable
{
    readonly Config config;
    readonly ConcurrentQueue<string> queue = new();
    readonly CancellationTokenSource stop = new();
    readonly Task worker;
    CancellationTokenSource? session;
    long received;
    volatile Status status = new("windows", false, false, "Connecting");
    public Status State => status;
    public bool Fresh => status.Connected && Stopwatch.GetElapsedTime(Interlocked.Read(ref received)).TotalMilliseconds < 600;
    public event Action? Changed;
    public Task Completion => worker;
    public Link(Config c) { config = c; worker = Task.Run(Run); }
    public void Send(object message)
    {
        if (!Fresh) return;
        if (queue.Count > 256) { Drop(); return; }
        queue.Enqueue(JsonSerializer.Serialize(message));
    }
    public void Drop() { status = new("windows", false, false, "Disconnected"); session?.Cancel(); Changed?.Invoke(); }
    async Task Run()
    {
        while (!stop.IsCancellationRequested)
        {
            using var current = CancellationTokenSource.CreateLinkedTokenSource(stop.Token);
            session = current;
            while (queue.TryDequeue(out _)) { }
            try
            {
                current.CancelAfter(TimeSpan.FromSeconds(8));
                using var tls = await Program.Connect(config, current.Token);
                using var writer = new StreamWriter(tls, new UTF8Encoding(false), 1024, true) { AutoFlush = true };
                using var reader = new StreamReader(tls, Encoding.UTF8, false, 1024, true);
                await writer.WriteLineAsync(JsonSerializer.Serialize(new { type = "auth", token = config.Token }));
                current.CancelAfter(Timeout.InfiniteTimeSpan);
                Task sender = Task.Run(async () =>
                {
                    long lastPing = 0;
                    try
                    {
                        while (!current.IsCancellationRequested)
                        {
                            while (queue.TryDequeue(out var item)) await writer.WriteLineAsync(item.AsMemory(), current.Token);
                            if (Stopwatch.GetElapsedTime(lastPing).TotalMilliseconds >= 100)
                            {
                                await writer.WriteLineAsync("{\"type\":\"ping\"}".AsMemory(), current.Token);
                                lastPing = Stopwatch.GetTimestamp();
                            }
                            await Task.Delay(4, current.Token);
                        }
                    }
                    finally { current.Cancel(); }
                }, current.Token);
                try
                {
                    while (!current.IsCancellationRequested)
                    {
                        string line = await reader.ReadLineAsync(current.Token).AsTask().WaitAsync(TimeSpan.FromSeconds(1), current.Token) ?? throw new IOException("Pi disconnected");
                        if (line.Length > 4096) throw new IOException("Invalid status");
                        using var doc = JsonDocument.Parse(line);
                        var root = doc.RootElement;
                        if (root.GetProperty("type").GetString() != "status") continue;
                        status = new(root.GetProperty("target").GetString() ?? "windows", root.GetProperty("ready").GetBoolean(), root.GetProperty("connected").GetBoolean(), root.TryGetProperty("fault", out var f) ? f.GetString() ?? "" : "");
                        Interlocked.Exchange(ref received, Stopwatch.GetTimestamp());
                        Changed?.Invoke();
                    }
                }
                finally { current.Cancel(); try { await sender; } catch (OperationCanceledException) { } catch (IOException) { } }
            }
            catch (Exception ex) when (ex is not OutOfMemoryException)
            { status = new("windows", false, false, ex.Message); Changed?.Invoke(); }
            finally { session = null; }
            try { await Task.Delay(2000, stop.Token); } catch (OperationCanceledException) { }
        }
    }
    public void Dispose()
    {
        status = new("windows", false, false, "Disconnected");
        stop.Cancel();
        try { session?.Cancel(); } catch (ObjectDisposedException) { }
    }
}

sealed class BridgeForm : Form
{
    Link link;
    Config config;
    readonly string configPath;
    bool editingSettings;
    readonly Label statusLabel = new() { Dock = DockStyle.Top, Height = 130, Padding = new Padding(14), Font = new Font("Segoe UI", 12) };
    readonly NotifyIcon tray;
    readonly System.Windows.Forms.Timer timer = new() { Interval = 8 };
    readonly HashSet<int> physical = new();
    readonly HashSet<byte> keys = new();
    byte modifiers, buttons;
    int dx, dy, wheel, pan, wheelRemainder, panRemainder;
    bool capture, closing, localReturn;
    Native.POINT anchor, restore;
    readonly Native.HookProc keyboardProc, mouseProc;
    nint keyboardHook, mouseHook;
    string lastStatus = "";
    public BridgeForm(Config config, string configPath)
    {
        this.config = config; this.configPath = configPath;
        Text = "Pi Keyboard Bridge"; ClientSize = new Size(550, 300); FormBorderStyle = FormBorderStyle.FixedDialog; MaximizeBox = false;
        Controls.Add(statusLabel);
        var row = new FlowLayoutPanel { Dock = DockStyle.Bottom, Height = 65, Padding = new Padding(12) };
        var win = new Button { Text = "Use Local", AutoSize = true, Height = 36 };
        var mac = new Button { Text = "Use Mac", AutoSize = true, Height = 36 };
        var exit = new Button { Text = "Exit", AutoSize = true, Height = 36 };
        var settingsButton = new Button { Text = "Settings…", AutoSize = true, Height = 36 };
        row.Controls.AddRange([win, mac, settingsButton, exit]); Controls.Add(row);
        Controls.Add(new Label { Dock = DockStyle.Bottom, Height = 65, Padding = new Padding(14, 0, 14, 0), Text = "Use the Pi buttons or select a target here.\nEmergency return: Ctrl + Alt + F12\nClosing this window keeps the bridge in the system tray." });
        tray = new NotifyIcon { Icon = SystemIcons.Application, Text = "Pi Bridge: Local", Visible = true };
        var menu = new ContextMenuStrip();
        menu.Items.Add("Open", null, (_, _) => { Show(); WindowState = FormWindowState.Normal; Activate(); });
        menu.Items.Add("Use Local", null, (_, _) => SelectLocal());
        menu.Items.Add("Use Mac", null, (_, _) => SelectMac());
        menu.Items.Add("Settings…", null, async (_, _) => await OpenSettings());
        menu.Items.Add("Exit", null, (_, _) => Exit());
        tray.ContextMenuStrip = menu; tray.DoubleClick += (_, _) => { Show(); Activate(); };
        link = new Link(config);
        keyboardProc = KeyboardHook; mouseProc = MouseHook;
        keyboardHook = Native.SetWindowsHookEx(13, keyboardProc, Native.GetModuleHandle(null), 0);
        mouseHook = Native.SetWindowsHookEx(14, mouseProc, Native.GetModuleHandle(null), 0);
        if (keyboardHook == 0 || mouseHook == 0) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        win.Click += (_, _) => SelectLocal(); mac.Click += (_, _) => SelectMac(); exit.Click += (_, _) => Exit();
        settingsButton.Click += async (_, _) => await OpenSettings();
        timer.Tick += (_, _) => Tick(); timer.Start();
        FormClosing += (_, e) => { if (!closing && e.CloseReason == CloseReason.UserClosing) { e.Cancel = true; Hide(); } };
    }
    async Task OpenSettings()
    {
        if (editingSettings) return;
        editingSettings = true;
        SelectLocal();
        var previous = link;
        previous.Dispose();
        try
        {
            await previous.Completion;
            if (IsDisposed) return;
            using var dialog = new SettingsDialog(config, configPath);
            if (dialog.ShowDialog(this) == DialogResult.OK) config = dialog.Result!;
        }
        finally
        {
            if (!IsDisposed) { link = new Link(config); localReturn = true; }
            editingSettings = false;
        }
    }
    void SelectLocal()
    {
        localReturn = true; StopCapture(); link.Send(new { type = "select", target = "windows" });
    }
    void SelectMac() { if (!editingSettings) link.Send(new { type = "select", target = "mac" }); }
    void Exit() { SelectLocal(); closing = true; Close(); }
    void StartCapture()
    {
        Native.GetCursorPos(out restore);
        var bounds = Screen.FromPoint(new Point(restore.x, restore.y)).Bounds;
        anchor = new Native.POINT { x = bounds.Left + bounds.Width / 2, y = bounds.Top + bounds.Height / 2 };
        Native.SetCursorPos(anchor.x, anchor.y);
        keys.Clear(); modifiers = buttons = 0; dx = dy = wheel = pan = wheelRemainder = panRemainder = 0;
        capture = true; SendKeys();
    }
    void StopCapture()
    {
        if (!capture) return;
        capture = false; keys.Clear(); modifiers = buttons = 0; dx = dy = wheel = pan = 0;
        link.Send(new { type = "release" }); Native.SetCursorPos(restore.x, restore.y);
    }
    void Tick()
    {
        if (localReturn && link.Fresh && link.State.Target == "windows") localReturn = false;
        bool want = !editingSettings && !localReturn && link.Fresh && link.State.Ready && link.State.Target == "mac";
        if (!want) StopCapture();
        else if (!capture && physical.Count == 0 && (Native.GetAsyncKeyState(1) & 0x8000) == 0 && (Native.GetAsyncKeyState(2) & 0x8000) == 0 && (Native.GetAsyncKeyState(4) & 0x8000) == 0 && (Native.GetAsyncKeyState(5) & 0x8000) == 0 && (Native.GetAsyncKeyState(6) & 0x8000) == 0) StartCapture();
        if (capture && (dx != 0 || dy != 0 || wheel != 0 || pan != 0)) SendMouse();
        string text = !link.Fresh ? "Local active — connecting to Pi…\n" + link.State.Fault : capture ? "MAC ACTIVE\nKeyboard and mouse go to the Mac over USB." : link.State.Ready ? "LOCAL ACTIVE\nMac USB is connected and ready." : "LOCAL ACTIVE\nPi connected. Waiting for Mac USB connection.";
        if (want && !capture) text = "Release all keys and mouse buttons\nto switch to the Mac.";
        text += "\nPi: " + config.Host + ":" + config.Port;
        if (text != lastStatus) { statusLabel.Text = text; lastStatus = text; tray.Text = capture ? "Pi Bridge: MAC — Ctrl+Alt+F12 returns" : "Pi Bridge: Local"; }
    }
    void SendKeys()
    {
        byte[] report = new byte[8];
        report[0] = KeyMap.MapModifiers(modifiers, config.MacBookModifierPlacement);
        if (keys.Count > 6) Array.Fill(report, (byte)1, 2, 6); // HID ErrorRollOver
        else { int i = 2; foreach (byte k in keys.Order()) report[i++] = k; }
        link.Send(new { type = "key", report = report.Select(x => (int)x).ToArray() });
    }
    void SendMouse()
    {
        link.Send(new { type = "mouse", buttons = (int)buttons, dx, dy, wheel, pan });
        dx = dy = wheel = pan = 0;
    }
    nint KeyboardHook(int code, nint wParam, nint lParam)
    {
        if (code < 0) return Native.CallNextHookEx(0, code, wParam, lParam);
        var k = Marshal.PtrToStructure<Native.KBD>(lParam);
        if ((k.flags & 0x10) != 0) return Native.CallNextHookEx(0, code, wParam, lParam);
        bool down = wParam == 0x100 || wParam == 0x104;
        int vk = (int)k.vkCode;
        if (down) physical.Add(vk); else physical.Remove(vk);
        if (down && vk == 0x7B && physical.Any(x => x is 0xA2 or 0xA3 or 0x11) && physical.Any(x => x is 0xA4 or 0xA5 or 0x12))
        { SelectLocal(); return 1; }
        if (capture && (!link.Fresh || !link.State.Ready)) StopCapture();
        if (!capture) return Native.CallNextHookEx(0, code, wParam, lParam);
        byte usage = KeyMap.Usage((int)k.scanCode, (k.flags & 1) != 0, vk);
        bool changed;
        if (usage >= 0xE0 && usage <= 0xE7)
        {
            byte old = modifiers; int bit = 1 << (usage - 0xE0);
            modifiers = (byte)(down ? modifiers | bit : modifiers & ~bit); changed = old != modifiers;
        }
        else changed = usage != 0 && (down ? keys.Add(usage) : keys.Remove(usage));
        if (changed) SendKeys();
        return 1;
    }
    nint MouseHook(int code, nint wParam, nint lParam)
    {
        if (code < 0) return Native.CallNextHookEx(0, code, wParam, lParam);
        var m = Marshal.PtrToStructure<Native.MOUSE>(lParam);
        if ((m.flags & 1) != 0) return Native.CallNextHookEx(0, code, wParam, lParam);
        if (capture && (!link.Fresh || !link.State.Ready)) StopCapture();
        if (!capture) return Native.CallNextHookEx(0, code, wParam, lParam);
        int msg = (int)wParam;
        switch (msg)
        {
            case 0x200: dx += m.pt.x - anchor.x; dy += m.pt.y - anchor.y; break;
            case 0x201: buttons |= 1; SendMouse(); break;
            case 0x202: buttons &= 0xFE; SendMouse(); break;
            case 0x204: buttons |= 2; SendMouse(); break;
            case 0x205: buttons &= 0xFD; SendMouse(); break;
            case 0x207: buttons |= 4; SendMouse(); break;
            case 0x208: buttons &= 0xFB; SendMouse(); break;
            case 0x20A: wheelRemainder += (short)(m.mouseData >> 16); wheel += wheelRemainder / 120; wheelRemainder %= 120; break;
            case 0x20E: panRemainder += (short)(m.mouseData >> 16); pan += panRemainder / 120; panRemainder %= 120; break;
            case 0x20B: buttons |= (byte)(((m.mouseData >> 16) == 1) ? 8 : 16); SendMouse(); break;
            case 0x20C: buttons &= (byte)~(((m.mouseData >> 16) == 1) ? 8 : 16); SendMouse(); break;
        }
        return 1;
    }
    protected override void Dispose(bool disposing)
    {
        if (disposing) { StopCapture(); timer.Dispose(); Native.UnhookWindowsHookEx(keyboardHook); Native.UnhookWindowsHookEx(mouseHook); link.Dispose(); tray.Dispose(); }
        base.Dispose(disposing);
    }
}

static class KeyMap
{
    public static byte MapModifiers(byte modifiers, bool macBookPlacement)
    {
        if (!macBookPlacement) return modifiers;

        // USB HID places Alt and GUI in bits 2/3 on the left and 6/7 on the right.
        // On a PC, Alt is closest to Space. On a MacBook, Command is closest.
        const int alt = 0b0100_0100;
        const int gui = 0b1000_1000;
        return (byte)((modifiers & ~(alt | gui)) | ((modifiers & alt) << 1) | ((modifiers & gui) >> 1));
    }

    // Set-1 PC scan codes -> USB HID keyboard usages; independent of typing language.
    static readonly Dictionary<int, byte> Normal = new()
    {
        [0x01]=0x29,[0x02]=0x1E,[0x03]=0x1F,[0x04]=0x20,[0x05]=0x21,[0x06]=0x22,[0x07]=0x23,[0x08]=0x24,[0x09]=0x25,[0x0A]=0x26,[0x0B]=0x27,
        [0x0C]=0x2D,[0x0D]=0x2E,[0x0E]=0x2A,[0x0F]=0x2B,[0x10]=0x14,[0x11]=0x1A,[0x12]=0x08,[0x13]=0x15,[0x14]=0x17,[0x15]=0x1C,
        [0x16]=0x18,[0x17]=0x0C,[0x18]=0x12,[0x19]=0x13,[0x1A]=0x2F,[0x1B]=0x30,[0x1C]=0x28,[0x1D]=0xE0,[0x1E]=0x04,[0x1F]=0x16,
        [0x20]=0x07,[0x21]=0x09,[0x22]=0x0A,[0x23]=0x0B,[0x24]=0x0D,[0x25]=0x0E,[0x26]=0x0F,[0x27]=0x33,[0x28]=0x34,[0x29]=0x35,
        [0x2A]=0xE1,[0x2B]=0x31,[0x2C]=0x1D,[0x2D]=0x1B,[0x2E]=0x06,[0x2F]=0x19,[0x30]=0x05,[0x31]=0x11,[0x32]=0x10,[0x33]=0x36,
        [0x34]=0x37,[0x35]=0x38,[0x36]=0xE5,[0x37]=0x55,[0x38]=0xE2,[0x39]=0x2C,[0x3A]=0x39,[0x3B]=0x3A,[0x3C]=0x3B,[0x3D]=0x3C,
        [0x3E]=0x3D,[0x3F]=0x3E,[0x40]=0x3F,[0x41]=0x40,[0x42]=0x41,[0x43]=0x42,[0x44]=0x43,[0x45]=0x53,[0x46]=0x47,[0x47]=0x5F,
        [0x48]=0x60,[0x49]=0x61,[0x4A]=0x56,[0x4B]=0x5C,[0x4C]=0x5D,[0x4D]=0x5E,[0x4E]=0x57,[0x4F]=0x59,[0x50]=0x5A,[0x51]=0x5B,
        [0x52]=0x62,[0x53]=0x63,[0x56]=0x64,[0x57]=0x44,[0x58]=0x45
    };
    static readonly Dictionary<int, byte> Extended = new()
    { [0x1C]=0x58,[0x1D]=0xE4,[0x35]=0x54,[0x37]=0x46,[0x38]=0xE6,[0x47]=0x4A,[0x48]=0x52,[0x49]=0x4B,[0x4B]=0x50,[0x4D]=0x4F,[0x4F]=0x4D,[0x50]=0x51,[0x51]=0x4E,[0x52]=0x49,[0x53]=0x4C,[0x5B]=0xE3,[0x5C]=0xE7,[0x5D]=0x65 };
    public static byte Usage(int scan, bool extended, int vk)
    {
        if (vk == 0x13) return 0x48; // Pause has a special E1 sequence
        return (extended ? Extended : Normal).GetValueOrDefault(scan);
    }
}

static class Native
{
    public delegate nint HookProc(int code, nint wParam, nint lParam);
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int x,y; }
    [StructLayout(LayoutKind.Sequential)] public struct KBD { public uint vkCode,scanCode,flags,time; public nuint extra; }
    [StructLayout(LayoutKind.Sequential)] public struct MOUSE { public POINT pt; public uint mouseData,flags,time; public nuint extra; }
    [DllImport("user32.dll",SetLastError=true,CharSet=CharSet.Auto)] public static extern nint SetWindowsHookEx(int id,HookProc proc,nint module,uint thread);
    [DllImport("user32.dll")] public static extern bool UnhookWindowsHookEx(nint hook);
    [DllImport("user32.dll")] public static extern nint CallNextHookEx(nint hook,int code,nint wp,nint lp);
    [DllImport("kernel32.dll",CharSet=CharSet.Auto)] public static extern nint GetModuleHandle(string? name);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int key);
}
