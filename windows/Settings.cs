using System.Text.Json;

namespace PiKeyboardBridge;

static class ConfigStore
{
    public static readonly string DefaultPath = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "PiKeyboardBridge", "config.json");
    public static Config Empty => new("auto", 24850, "", "");
    public static Config Read(string path) => JsonSerializer.Deserialize<Config>(File.ReadAllText(path), new JsonSerializerOptions { PropertyNameCaseInsensitive = true }) ?? throw new ArgumentException("Settings file is empty.");
    public static Config Load(string path) => Validate(Read(path));
    public static Config Validate(Config c)
    {
        string host = (c.Host ?? "").Trim();
        if (host.Length == 0 || Uri.CheckHostName(host) == UriHostNameType.Unknown)
            throw new ArgumentException("Enter auto, a Pi IP address, or a hostname.");
        if (c.Port is < 1 or > 65535) throw new ArgumentException("Port must be between 1 and 65535.");
        if (string.IsNullOrWhiteSpace(c.Token)) throw new ArgumentException("Enter the pairing token from this Pi.");
        string fingerprint = (c.CertificateSha256 ?? "").Replace(":", "").Replace(" ", "").Trim().ToUpperInvariant();
        if (fingerprint.Length != 64 || !fingerprint.All(Uri.IsHexDigit))
            throw new ArgumentException("The certificate fingerprint must contain 64 hexadecimal characters (SHA-256).");
        return c with { Host = host, Token = c.Token.Trim(), CertificateSha256 = fingerprint };
    }
    public static void Save(string path, Config c)
    {
        c = Validate(c);
        path = Path.GetFullPath(path);
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            File.WriteAllText(temp, JsonSerializer.Serialize(c, new JsonSerializerOptions { WriteIndented = true }));
            File.Move(temp, path, true);
        }
        finally { if (File.Exists(temp)) File.Delete(temp); }
    }
}

sealed class SettingsDialog : Form
{
    readonly TextBox host = new() { Dock = DockStyle.Fill };
    readonly NumericUpDown port = new() { Minimum = 1, Maximum = 65535, Dock = DockStyle.Fill };
    readonly TextBox token = new() { Dock = DockStyle.Fill, UseSystemPasswordChar = true };
    readonly TextBox fingerprint = new() { Dock = DockStyle.Fill };
    readonly CheckBox macBookPlacement = new() { Text = "Use MacBook Option and Command placement", AutoSize = true };
    readonly Label feedback = new() { Dock = DockStyle.Fill, AutoSize = true, ForeColor = Color.DarkRed };
    readonly Button test = new() { Text = "Test connection", AutoSize = true };
    readonly Button save = new() { Text = "Save and connect", AutoSize = true };
    readonly string configPath;
    readonly CancellationTokenSource lifetime = new();
    public Config? Result { get; private set; }
    public SettingsDialog(Config config, string path)
    {
        configPath = path;
        Text = "Pi Keyboard Bridge — Settings";
        ClientSize = new Size(600, 405); MinimumSize = Size;
        FormBorderStyle = FormBorderStyle.FixedDialog; MaximizeBox = false; MinimizeBox = false; StartPosition = FormStartPosition.CenterParent;
        host.Text = config.Host; port.Value = Math.Clamp(config.Port, 1, 65535);
        token.Text = config.Token; fingerprint.Text = config.CertificateSha256;
        macBookPlacement.Checked = config.MacBookModifierPlacement;
        var layout = new TableLayoutPanel { Dock = DockStyle.Fill, Padding = new Padding(16), ColumnCount = 2, RowCount = 11 };
        layout.ColumnStyles.Add(new ColumnStyle(SizeType.Absolute, 145)); layout.ColumnStyles.Add(new ColumnStyle(SizeType.Percent, 100));
        for (int i = 0; i < layout.RowCount; i++) layout.RowStyles.Add(new RowStyle(SizeType.AutoSize));
        void Add(string label, Control control, int row)
        {
            layout.Controls.Add(new Label { Text = label, AutoSize = true, Padding = new Padding(0, 5, 0, 0) }, 0, row);
            layout.Controls.Add(control, 1, row);
        }
        var intro = new Label { Text = "Set up your Pi connection and forwarded keyboard. Input stays local here.", Dock = DockStyle.Fill, AutoSize = true, Padding = new Padding(0, 0, 0, 12) };
        layout.Controls.Add(intro, 0, 0); layout.SetColumnSpan(intro, 2);
        Add("Pi address", host, 1); Add("Port", port, 2);
        Add("Pairing token", token, 3); Add("Certificate SHA-256", fingerprint, 5);
        var showToken = new CheckBox { Text = "Show pairing token", AutoSize = true };
        showToken.CheckedChanged += (_, _) => token.UseSystemPasswordChar = !showToken.Checked;
        layout.Controls.Add(showToken, 1, 4);
        var help = new Label { Text = "Enter auto to discover the paired Pi. Manual addresses also work.\nThe port field applies to manual addresses.", AutoSize = true, Padding = new Padding(0, 6, 0, 10) };
        layout.Controls.Add(help, 0, 6); layout.SetColumnSpan(help, 2);
        Add("Keyboard layout", macBookPlacement, 7);
        layout.Controls.Add(new Label { Text = "Alt → Command · Windows → Option. Applies only to forwarded input.", AutoSize = true, Padding = new Padding(0, 0, 0, 8) }, 1, 8);
        layout.Controls.Add(feedback, 0, 9); layout.SetColumnSpan(feedback, 2);
        var buttons = new FlowLayoutPanel { Dock = DockStyle.Fill, AutoSize = true, FlowDirection = FlowDirection.RightToLeft, Padding = new Padding(0, 10, 0, 0) };
        var cancel = new Button { Text = "Cancel", DialogResult = DialogResult.Cancel, AutoSize = true };
        var pair = new Button { Text = "Pair with Pi…", AutoSize = true };
        buttons.Controls.AddRange([cancel, save, test, pair]);
        layout.Controls.Add(buttons, 0, 10); layout.SetColumnSpan(buttons, 2); Controls.Add(layout);
        AcceptButton = save; CancelButton = cancel;
        save.Click += (_, _) =>
        {
            try { var candidate = Read(); ConfigStore.Save(configPath, candidate); Result = candidate; DialogResult = DialogResult.OK; Close(); }
            catch (Exception ex) { feedback.ForeColor = Color.DarkRed; feedback.Text = ex.Message; }
        };
        test.Click += async (_, _) =>
        {
            Config candidate;
            try { candidate = Read(); }
            catch (ArgumentException ex) { feedback.ForeColor = Color.DarkRed; feedback.Text = ex.Message; return; }
            test.Enabled = save.Enabled = pair.Enabled = false; feedback.ForeColor = SystemColors.ControlText; feedback.Text = "Connecting securely to the Pi…";
            try
            {
                string response = await Program.Probe(candidate, lifetime.Token);
                using var status = JsonDocument.Parse(response);
                bool ready = status.RootElement.GetProperty("ready").GetBoolean();
                if (!IsDisposed) { feedback.ForeColor = Color.DarkGreen; feedback.Text = ready ? "Connected. Pairing verified; Mac USB is ready." : "Connected. Pairing verified; Mac USB is not attached yet."; }
            }
            catch (OperationCanceledException) { if (!IsDisposed) feedback.Text = "Connection test canceled or timed out."; }
            catch (Exception ex) { if (!IsDisposed) { feedback.ForeColor = Color.DarkRed; feedback.Text = "Connection failed: " + ex.Message; } }
            finally { if (!IsDisposed) test.Enabled = save.Enabled = pair.Enabled = true; }
        };
        pair.Click += async (_, _) =>
        {
            string? code = Pairing.Prompt(this);
            if (code is null) return;
            pair.Enabled = test.Enabled = save.Enabled = false;
            feedback.ForeColor = SystemColors.ControlText;
            feedback.Text = "Pairing securely with the Pi…";
            try
            {
                var paired = await Pairing.Redeem(host.Text.Trim(), code, lifetime.Token);
                if (IsDisposed || lifetime.IsCancellationRequested) return;
                host.Text = paired.Host;
                port.Value = paired.Port;
                token.Text = paired.Token;
                fingerprint.Text = paired.CertificateSha256;
                paired = paired with { MacBookModifierPlacement = macBookPlacement.Checked };
                ConfigStore.Save(configPath, paired);
                Result = paired;
                DialogResult = DialogResult.OK;
            }
            catch (Exception ex)
            {
                if (!IsDisposed && !lifetime.IsCancellationRequested)
                {
                    feedback.ForeColor = Color.DarkRed;
                    feedback.Text = ex is OperationCanceledException ? "Pairing timed out." : ex.Message;
                }
            }
            finally { if (!IsDisposed) pair.Enabled = test.Enabled = save.Enabled = true; }
        };
        FormClosed += (_, _) => lifetime.Cancel();
    }
    Config Read() => ConfigStore.Validate(new(host.Text, (int)port.Value, token.Text, fingerprint.Text, macBookPlacement.Checked));
}
