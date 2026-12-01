using System.Text.Json;

namespace PiKeyboardBridge;

static class SettingsChecks
{
    // Runs without input hooks, a live Pi, or changes to the user's settings.
    public static void Run(string output)
    {
        string dir = Path.Combine(Path.GetTempPath(), "PiBridgeChecks-" + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(dir);
        var results = new List<string>();
        try
        {
            var sample = new Config(" 192.0.2.10 ", 24850, "sample-token", string.Join(":", Enumerable.Repeat("ab", 32)));
            Config normalized = ConfigStore.Validate(sample);
            if (normalized.Host != "192.0.2.10" || normalized.CertificateSha256 != string.Concat(Enumerable.Repeat("AB", 32))) throw new Exception("Normalization failed");
            results.Add("Address and certificate formatting accepted and normalized");
            foreach (var invalid in new[] { sample with { Host = "http://192.0.2.10:24850" }, sample with { Port = 0 }, sample with { Port = 65536 }, sample with { Token = "" }, sample with { CertificateSha256 = "bad" } })
            {
                bool rejected = false;
                try { ConfigStore.Validate(invalid); } catch (ArgumentException) { rejected = true; }
                if (!rejected) throw new Exception("Invalid connection settings accepted");
            }
            results.Add("Invalid address, port, token and fingerprint rejected");
            string file = Path.Combine(dir, "settings.json");
            ConfigStore.Save(file, sample);
            var changed = normalized with { Host = "raspberrypi.local", Port = 24851 };
            ConfigStore.Save(file, changed);
            if (ConfigStore.Load(file) != changed) throw new Exception("Saved settings did not round-trip");
            try { ConfigStore.Save(file, changed with { Port = 0 }); } catch (ArgumentException) { }
            if (ConfigStore.Load(file) != changed) throw new Exception("Failed validation overwrote saved settings");
            results.Add("Save/reload preserves pairing and rejected saves preserve the existing file");
            using var dialog = new SettingsDialog(normalized, file);
            void CreateHandles(Control control)
            {
                _ = control.Handle;
                foreach (Control child in control.Controls) CreateHandles(child);
            }
            CreateHandles(dialog); dialog.PerformLayout();
            using var bitmap = new Bitmap(dialog.Width, dialog.Height);
            dialog.DrawToBitmap(bitmap, new Rectangle(Point.Empty, dialog.Size));
            bitmap.Save(Path.ChangeExtension(output, ".png"));
            results.Add("Settings form constructed and rendered using sample pairing data");
            File.WriteAllText(output, JsonSerializer.Serialize(new { passed = true, checks = results }, new JsonSerializerOptions { WriteIndented = true }));
        }
        finally { Directory.Delete(dir, true); }
    }
}
