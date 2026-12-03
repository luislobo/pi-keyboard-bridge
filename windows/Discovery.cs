using System.Buffers.Binary;
using System.Net;
using System.Net.NetworkInformation;
using System.Net.Sockets;
using System.Security.Cryptography;

namespace PiKeyboardBridge;

static class Discovery
{
    public static async IAsyncEnumerable<IPEndPoint> Find(
        [System.Runtime.CompilerServices.EnumeratorCancellation] CancellationToken cancellationToken)
    {
        using var udp = new UdpClient(AddressFamily.InterNetwork) { EnableBroadcast = true };
        byte[] nonce = RandomNumberGenerator.GetBytes(16);
        byte[] request = [.. "PIKB/1?"u8, .. nonce];
        byte[] expected = [.. "PIKB/1!"u8, .. nonce];
        var seen = new HashSet<IPEndPoint>();
        var broadcasts = new HashSet<IPAddress> { IPAddress.Broadcast };
        foreach (var nic in NetworkInterface.GetAllNetworkInterfaces())
        {
            if (nic.OperationalStatus != OperationalStatus.Up) continue;
            foreach (var address in nic.GetIPProperties().UnicastAddresses)
            {
                if (address.Address.AddressFamily != AddressFamily.InterNetwork || IPAddress.IsLoopback(address.Address) || address.PrefixLength >= 31) continue;
                byte[] ip = address.Address.GetAddressBytes();
                byte[] mask = address.IPv4Mask.GetAddressBytes();
                for (int i = 0; i < ip.Length; i++) ip[i] |= (byte)~mask[i];
                broadcasts.Add(new IPAddress(ip));
            }
        }
        foreach (var address in broadcasts)
        {
            try { await udp.SendAsync(request, new IPEndPoint(address, 24851), cancellationToken); }
            catch (SocketException) { }
        }
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        deadline.CancelAfter(TimeSpan.FromSeconds(2));
        while (seen.Count < 16)
        {
            UdpReceiveResult response;
            try { response = await udp.ReceiveAsync(deadline.Token); }
            catch (OperationCanceledException) when (!cancellationToken.IsCancellationRequested) { break; }
            if (response.Buffer.Length != expected.Length + 2 ||
                !response.Buffer.AsSpan(0, expected.Length).SequenceEqual(expected)) continue;
            int port = BinaryPrimitives.ReadUInt16BigEndian(response.Buffer.AsSpan(expected.Length));
            var endpoint = new IPEndPoint(response.RemoteEndPoint.Address, port);
            if (port != 0 && seen.Add(endpoint)) yield return endpoint;
        }
    }
}
