using System.Buffers.Binary;
using System.Text;
using System.Text.Json;

namespace PiKeyboardBridge;

static class Pairing
{
    public static async Task<Config> Redeem(string host, string code, CancellationToken cancellationToken)
    {
        code = code.Trim();
        if (!code.StartsWith("PIKB1.", StringComparison.Ordinal) || code.Length != 84)
            throw new ArgumentException("Paste the complete setup code from the Pi.");
        byte[] data = Convert.FromBase64String(code[6..].Replace('-', '+').Replace('_', '/') + "==");
        int port = BinaryPrimitives.ReadUInt16BigEndian(data.AsSpan(56));
        var pending = ConfigStore.Validate(new(host, port, "pending", Convert.ToHexString(data.AsSpan(0, 32))));
        string secret = Convert.ToHexString(data.AsSpan(32, 24)).ToLowerInvariant();
        using var timeout = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        timeout.CancelAfter(TimeSpan.FromSeconds(12));
        using var tls = await Program.Connect(pending, timeout.Token);
        using var writer = new StreamWriter(tls, new UTF8Encoding(false), 1024, true) { AutoFlush = true };
        using var reader = new StreamReader(tls, Encoding.UTF8, false, 1024, true);
        string request = JsonSerializer.Serialize(new { type = "pair", secret });
        await writer.WriteLineAsync(request.AsMemory(), timeout.Token);
        string answer = await reader.ReadLineAsync(timeout.Token) ?? throw new IOException("The Pi closed pairing. Check that its receiver is up to date.");
        using var response = JsonDocument.Parse(answer);
        if (response.RootElement.GetProperty("type").GetString() != "paired")
            throw new IOException("The Pi rejected this setup code. Generate a new one and try again.");
        return ConfigStore.Validate(pending with { Token = response.RootElement.GetProperty("token").GetString() ?? "" });
    }

    public static string? Prompt(IWin32Window owner)
    {
        using var dialog = new Form { Text = "Pair with Pi", ClientSize = new Size(520, 150),
            FormBorderStyle = FormBorderStyle.FixedDialog, MinimizeBox = false, MaximizeBox = false, StartPosition = FormStartPosition.CenterParent };
        var help = new Label { Text = "On the Pi, run:\nsudo python3 /opt/pi-kvm/pi/pair.py\nPaste the one-time setup code below.", AutoSize = true, Location = new Point(14, 12) };
        var input = new TextBox { UseSystemPasswordChar = true, Location = new Point(14, 76), Width = 492 };
        var pair = new Button { Text = "Pair", DialogResult = DialogResult.OK, Location = new Point(344, 110) };
        var cancel = new Button { Text = "Cancel", DialogResult = DialogResult.Cancel, Location = new Point(431, 110) };
        dialog.Controls.AddRange([help, input, pair, cancel]);
        dialog.AcceptButton = pair;
        dialog.CancelButton = cancel;
        dialog.ActiveControl = input;
        return dialog.ShowDialog(owner) == DialogResult.OK ? input.Text : null;
    }
}
