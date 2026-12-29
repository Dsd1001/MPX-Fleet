<?php

namespace Plugin\MpxFleet\Controllers;

use App\Http\Controllers\Controller;
use App\Models\Plugin;
use App\Models\User;
use App\Services\Auth\LoginService;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\DB;
use Plugin\MpxFleet\Models\Tunnel;
use Plugin\MpxFleet\Services\Access;

/** The interface in api/README.md, which MPX Provision has as well. */
class ApiController extends Controller
{
    private const WEB_SESSION = 7 * 86400;
    private const PLATFORMS = ['windows', 'macos', 'android', 'linux', 'ios', 'other'];

    private static function settings(): array
    {
        $config = json_decode((string) Plugin::where('code', 'mpx_fleet')->value('config'), true);
        return is_array($config) ? $config : [];
    }

    public static function access(): Access
    {
        return new Access(self::settings());
    }

    private function answer(array $data, int $status = 200): JsonResponse
    {
        return response()->json($data, $status, [], JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)->header('Cache-Control', 'no-store');
    }

    private function refuse(int $status, string $code, string $message): JsonResponse
    {
        return $this->answer(['error' => ['code' => $code, 'message' => $message]], $status);
    }

    private static function text(Request $request, string $key): string
    {
        $value = $request->json($key);
        return is_string($value) ? $value : '';
    }

    /** Calls $then with the user and the session of the token. */
    private function signedIn(Request $request, callable $then): JsonResponse
    {
        $session = DB::table('mpx_devices')->where('token', hash('sha256', (string) $request->bearerToken()))->first();
        $user = $session ? User::find($session->user_id) : null;
        if (!$user || $session->device === null && $session->last_seen < time() - self::WEB_SESSION) {
            return $this->refuse(401, 'unauthorized', '登录已失效，请重新登录');
        }
        if ($session->last_seen < time() - 30) {
            DB::table('mpx_devices')->where('id', $session->id)->update(['last_seen' => time()]);
        }
        return $then($user, $session);
    }

    public function info(): JsonResponse
    {
        return $this->answer(['api' => Access::API, 'name' => (string) admin_setting('app_name', 'Xboard'), 'edition' => 'xboard', 'features' => ['login', 'link', 'devices', 'downloads']]);
    }

    public function login(Request $request): JsonResponse
    {
        [$account, $password, $device] = [trim(self::text($request, 'account')), self::text($request, 'password'), $request->json('device')];
        if ($account === '' || $password === '') {
            return $this->refuse(400, 'invalid', '请填写邮箱和密码');
        }
        if ($device !== null && (!is_array($device) || !is_string($device['id'] ?? null) || !preg_match('/^[A-Za-z0-9-]{8,64}$/', $device['id']))) {
            return $this->refuse(400, 'invalid', '设备标识无效');
        }
        [$ok, $user] = app(LoginService::class)->login($account, $password);
        if (!$ok) {
            return match (true) {
                $user[0] === 429 => $this->refuse(429, 'rate_limited', '尝试次数太多，请稍后再试'),
                $user[1] === __('Your account has been suspended') => $this->refuse(403, 'account_disabled', '账号已停用，请联系管理员'),
                default => $this->refuse(401, 'login_failed', '邮箱或密码不对'),
            };
        }
        $token = bin2hex(random_bytes(32));
        $row = ['token' => hash('sha256', $token), 'user_id' => $user->id, 'last_seen' => time()];
        $limit = 0;
        if ($device !== null) {
            $short = fn(string $key, int $size) => mb_substr(trim(is_string($device[$key] ?? null) ? $device[$key] : ''), 0, $size);
            $platform = in_array($device['platform'] ?? '', self::PLATFORMS, true) ? $device['platform'] : 'other';
            $row += ['device' => $device['id'], 'name' => $short('name', 64) ?: $platform, 'platform' => $platform, 'version' => $short('version', 32)];
            $access = self::access();
            $limit = $access->devices($user, $access->extra([$user->id])[$user->id]);
        }
        $fits = DB::transaction(function () use ($user, $device, $row, $limit) {
            User::whereKey($user->id)->lockForUpdate()->first(); // one login at a time
            if ($device === null) {
                DB::table('mpx_devices')->whereNull('device')->where('last_seen', '<', time() - self::WEB_SESSION)->delete();
            } else {
                $mine = fn() => DB::table('mpx_devices')->where('user_id', $user->id);
                if ($limit > 0 && $mine()->whereNotNull('device')->where('device', '!=', $device['id'])->count() >= $limit) {
                    return false;
                }
                $mine()->where('device', $device['id'])->delete();
            }
            return DB::table('mpx_devices')->insert($row);
        });
        return $fits ? $this->answer(['token' => $token]) : $this->refuse(409, 'device_limit', '登录的设备已满，请先在其他设备上移除一台');
    }

    public function logout(Request $request): JsonResponse
    {
        return $this->signedIn($request, function (User $user, object $session) {
            DB::table('mpx_devices')->where('id', $session->id)->delete();
            return $this->answer(['ok' => true]);
        });
    }

    public function config(Request $request): JsonResponse
    {
        return $this->signedIn($request, fn(User $user) => $this->answer(self::access()->config($user)));
    }

    public function byLink(string $token): JsonResponse
    {
        $access = self::access();
        $user = $access->byLink($token);
        return $user ? $this->answer($access->config($user)) : $this->refuse(404, 'not_found', '链接无效或已重置');
    }

    public function link(Request $request): JsonResponse
    {
        return $this->signedIn($request, fn(User $user) => $this->answer(['url' => self::access()->link($user)]));
    }

    public function resetLink(Request $request): JsonResponse
    {
        return $this->signedIn($request, function (User $user) {
            Access::rotate($user->id, true);
            return $this->answer(['url' => self::access()->link($user)]);
        });
    }

    public function devices(Request $request): JsonResponse
    {
        return $this->signedIn($request, function (User $user, object $session) {
            $access = self::access();
            $devices = DB::table('mpx_devices')->where('user_id', $user->id)->whereNotNull('device')->orderByDesc('last_seen')->get()->map(fn($d) => [
                'id' => $d->device, 'name' => $d->name, 'platform' => $d->platform, 'version' => $d->version, 'last_seen' => (int) $d->last_seen, 'current' => $d->id === $session->id,
            ])->all();
            return $this->answer(['limit' => $access->devices($user, $access->extra([$user->id])[$user->id]), 'devices' => $devices]);
        });
    }

    public function removeDevice(Request $request): JsonResponse
    {
        return $this->signedIn($request, function (User $user) use ($request) {
            if (!DB::table('mpx_devices')->where('user_id', $user->id)->where('device', self::text($request, 'id'))->delete()) {
                return $this->refuse(404, 'not_found', '没有找到这台设备');
            }
            Access::rotate($user->id, false); // the device still has the key
            return $this->answer(['ok' => true]);
        });
    }

    public function downloads(): JsonResponse
    {
        $s = self::settings();
        $items = [];
        foreach (['windows', 'macos', 'android', 'linux'] as $platform) {
            if ($url = (string) ($s["download_$platform"] ?? '')) {
                $items[] = ['platform' => $platform, 'version' => (string) ($s['download_version'] ?? ''), 'url' => $url, 'sha256' => '', 'notes' => ''];
            }
        }
        return $this->answer(['items' => $items]);
    }

    public function exit(Request $request, string $token): JsonResponse
    {
        $tunnel = preg_match('/^[0-9a-f]{48}$/', $token) ? Tunnel::where('exit_token', $token)->first() : null;
        if (!$tunnel || !$tunnel->port) {
            return $this->refuse(404, 'not_found', '出口地址无效');
        }
        $access = self::access();
        $access->keepReport($tunnel, $request->json()->all(), (string) $request->ip());
        return $this->answer($access->exitDocument($tunnel, self::text($request, 'revision')));
    }
}
