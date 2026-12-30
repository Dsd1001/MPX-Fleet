<?php

namespace Plugin\MpxFleet\Services;

/**
 * How official clients and exits talk to this panel without anyone else being
 * able to read along. The other half is engine/seal; see api/README.md.
 */
class Seal
{
    /** The public key of the official clients. */
    public const CLIENT = '850852bad604cda5d5b955bf3fe183743dd90c1d5f311b4496a169389dacc8b0';

    public const RELEASE = 2;

    /** The clocks may differ by this much. */
    public const WINDOW = 300;

    /**
     * The question in an Authorization header, or null if no official client
     * asked it for this very token just now.
     *
     * @return array{op: int, device: string, platform: string, version: string, answer: \Closure(string): string}|null
     */
    public static function question(?string $header, string $token, string $key): ?array
    {
        if (!preg_match('/^Bearer ([A-Za-z0-9_-]{100,600})$/', (string) $header, $m) || !preg_match('/^[0-9a-f]{64}$/', $key)) {
            return null;
        }
        $p = base64_decode(strtr($m[1], '-_', '+/'));
        if (!is_string($p) || strlen($p) < 58 + 64 || $p[0] !== "\x01") {
            return null;
        }
        [$body, $signature] = [substr($p, 0, -64), substr($p, -64)];
        if (!sodium_crypto_sign_verify_detached($signature, "client-request-1\n$token\n$body", hex2bin($key)) || abs(time() - unpack('J', $body, 2)[1]) > self::WINDOW) {
            return null;
        }
        [$nonce, $device] = [substr($body, 10, 16), substr($body, 26, 32)];
        [$platform, $version] = explode("\0", substr($body, 58), 2) + [1 => ''];
        $once = random_bytes(32);
        try {
            $shared = sodium_crypto_scalarmult($once, $device);
        } catch (\SodiumException) {
            return null; // not a key
        }
        $public = sodium_crypto_scalarmult_base($once);
        $secret = hash_hmac('sha256', 'client-answer-1' . $public . $device . $nonce . $token, $shared, true);
        $text = fn(string $s) => mb_substr(preg_replace('/[^\w. -]/', '', $s), 0, 32);
        return [
            'op' => ord($body[1]), 'device' => bin2hex($device), 'platform' => $text($platform), 'version' => $text($version),
            'answer' => fn(string $plain) => $public . self::lock($secret, $plain, ''),
        ];
    }

    /**
     * What an exit reports, or null if it does not have the secret.
     *
     * @return array{0: string, 1: \Closure(string): string}|null
     */
    public static function report(string $body, string $secret): ?array
    {
        $key = hash('sha256', "exit-key-1\n$secret", true);
        $plain = self::unlock($key, $body, 'exit-request-1');
        return $plain === null ? null : [$plain, fn(string $answer) => self::lock($key, $answer, 'exit-answer-1' . substr($body, 0, 12))];
    }

    private static function lock(string $key, string $plain, string $bound): string
    {
        $nonce = random_bytes(12);
        $sealed = openssl_encrypt($plain, 'aes-256-gcm', $key, OPENSSL_RAW_DATA, $nonce, $tag, $bound);
        if ($sealed === false) {
            throw new \RuntimeException('加密失败');
        }
        return $nonce . $sealed . $tag;
    }

    private static function unlock(string $key, string $sealed, string $bound): ?string
    {
        if (strlen($sealed) < 28) {
            return null;
        }
        $plain = openssl_decrypt(substr($sealed, 12, -16), 'aes-256-gcm', $key, OPENSSL_RAW_DATA, substr($sealed, 0, 12), substr($sealed, -16), $bound);
        return $plain === false ? null : $plain;
    }
}
