<?php

namespace Plugin\MpxFleet\Services;

use App\Exceptions\ApiException;
use App\Models\ServerGroup;
use Illuminate\Http\Request;
use Plugin\MpxFleet\Models\Tunnel;

/** What is typed into the forms: they offer text fields only. */
class Input
{
    public static function fail(string $message): never
    {
        throw new ApiException($message, 422);
    }

    /** Runs the checks of a form one by one and says which fields are wrong. */
    public static function check(array $fields): array
    {
        $values = $wrong = [];
        foreach ($fields as $label => [$column, $read]) {
            try {
                $values[$column] = $read($values);
            } catch (ApiException $e) {
                $wrong[] = "{$label}：" . $e->getMessage();
            }
        }
        return [$values, $wrong];
    }

    public static function name(mixed $text): string
    {
        $text = trim((string) $text);
        if ($text === '' || strlen($text) > 128) {
            self::fail($text === '' ? '没填' : '太长，最多约 40 个字');
        }
        return $text;
    }

    /** One of the tunnels in the list of the form. */
    public static function tunnel(mixed $value): int
    {
        $id = (int) $value;
        return isset(self::tunnels()[$id]) ? $id : self::fail($id === 0 ? '没选' : '这条隧道已经不在了');
    }

    public static function port(mixed $value): int
    {
        $port = (int) $value;
        return $port >= 1024 && $port <= 65535 ? $port : self::fail('要在 1024-65535 之间');
    }

    /** The switches of the groups, as far as the form had them. */
    public static function switches(Request $request): array
    {
        $on = [];
        foreach (array_keys(self::groups()) as $id) {
            if ($request->has("group_$id")) {
                $on["group_$id"] = $request->boolean("group_$id");
            }
        }
        return $on;
    }

    /** The groups whose switch is on. */
    public static function switched(Request $request): array
    {
        $switches = self::switches($request);
        if ($switches === []) {
            self::fail('没有收到，请刷新页面再试');
        }
        return array_map(fn($k) => (int) substr($k, 6), array_keys(array_filter($switches))) ?: self::fail('一个都没开，至少开一个');
    }

    public static function groups(): array
    {
        return ServerGroup::orderBy('id')->pluck('name', 'id')->all();
    }

    public static function tunnels(): array
    {
        return Tunnel::orderBy('id')->pluck('name', 'id')->all();
    }

    /** Follows the rules of the exit, which would refuse the whole table otherwise. */
    public static function address(mixed $text): string
    {
        $text = trim((string) $text);
        $ok = preg_match('/^(?:\[([0-9a-fA-F:.]+)\]|([^:\[\]\s]+)):(\d{1,5})$/', $text, $m) && $m[3] >= 1 && $m[3] <= 65535;
        if ($ok && $m[1] !== '') {
            $ok = filter_var($m[1], FILTER_VALIDATE_IP, FILTER_FLAG_IPV6) && !in_array(inet_pton($m[1])[0], ["\xff"], true) && trim($m[1], ':0') !== '';
        } elseif ($ok && preg_match('/^[0-9.]+$/', $m[2])) {
            $ok = filter_var($m[2], FILTER_VALIDATE_IP, FILTER_FLAG_IPV4) && $m[2] !== '0.0.0.0' && ((int) $m[2] < 224 || (int) $m[2] > 239);
        } elseif ($ok && $m[2] !== 'localhost') {
            $ok = strlen($m[2]) <= 253 && preg_match('/^([A-Za-z0-9_]([A-Za-z0-9_-]{0,61}[A-Za-z0-9])?\.)+[A-Za-z][A-Za-z0-9-]{0,61}[A-Za-z0-9]\.?$/', $m[2]);
        }
        if (!$ok) {
            self::fail($text === '' ? '没填' : '要像 1.2.3.4:8443 或 hk.example.com:8443');
        }
        return $text;
    }
}
