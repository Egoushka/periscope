using System.Security.Cryptography;
using System.Text;

namespace Periscope.Profiles;

/// <summary>AES-256-GCM. File layout: magic "PSP1" | nonce(12) | tag(16) | ciphertext. The profile name is authenticated, so a file renamed to another profile fails to open.</summary>
public static class ProfileCrypto
{
    private static readonly byte[] Magic = "PSP1"u8.ToArray();
    private const int NonceSize = 12;
    private const int TagSize = 16;

    public static byte[] Encrypt(byte[] key, byte[] plaintext, string name)
    {
        var nonce = RandomNumberGenerator.GetBytes(NonceSize);
        var cipher = new byte[plaintext.Length];
        var tag = new byte[TagSize];
        using var gcm = new AesGcm(key, TagSize);
        gcm.Encrypt(nonce, plaintext, cipher, tag, Encoding.UTF8.GetBytes(name));
        return [.. Magic, .. nonce, .. tag, .. cipher];
    }

    /// <exception cref="CryptographicException">The file is not a profile, was altered, or belongs to another name or key.</exception>
    public static byte[] Decrypt(byte[] key, byte[] blob, string name)
    {
        if (blob.Length < Magic.Length + NonceSize + TagSize || !blob.AsSpan(0, Magic.Length).SequenceEqual(Magic))
        {
            throw new CryptographicException("not a profile file");
        }

        var nonce = blob.AsSpan(Magic.Length, NonceSize);
        var tag = blob.AsSpan(Magic.Length + NonceSize, TagSize);
        var cipher = blob.AsSpan(Magic.Length + NonceSize + TagSize);
        var plain = new byte[cipher.Length];
        using var gcm = new AesGcm(key, TagSize);
        gcm.Decrypt(nonce, cipher, tag, plain, Encoding.UTF8.GetBytes(name));
        return plain;
    }
}
