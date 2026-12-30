<?php

namespace Plugin\MpxFleet\Controllers;

use App\Http\Controllers\Controller;
use App\Models\Plugin;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\Request;
use Plugin\MpxFleet\Models\Tunnel;
use Plugin\MpxFleet\Services\Access;

/** The interface in api/README.md, which MPX Provision has as well. */
class ApiController extends Controller
{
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

    public function subscription(string $token): JsonResponse
    {
        $access = self::access();
        $user = $access->byLink($token);
        return $user ? $this->answer($access->config($user)) : $this->refuse(404, 'not_found', '订阅链接无效或已重置');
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
