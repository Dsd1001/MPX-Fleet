<?php

namespace Plugin\MpxFleet\Controllers;

use App\Http\Controllers\Controller;
use App\Models\Plugin;
use Illuminate\Http\Request;
use Illuminate\Http\Response;
use Plugin\MpxFleet\Models\Tunnel;
use Plugin\MpxFleet\Services\Access;
use Plugin\MpxFleet\Services\Seal;
use Symfony\Component\HttpKernel\Exception\NotFoundHttpException;

/** What the exits ask, see api/README.md. */
class ApiController extends Controller
{
    public static function access(): Access
    {
        $config = json_decode((string) Plugin::where('code', 'mpx_fleet')->value('config'), true);
        return new Access(is_array($config) ? $config : []);
    }

    public function sync(Request $request, string $id): Response
    {
        $tunnel = $request->isMethod('POST') && preg_match('/^[0-9a-f]{16}$/', $id) ? Tunnel::where('exit_token', 'like', "$id%")->first() : null;
        $open = $tunnel ? Seal::report($request->getContent(), $tunnel->exitSecret()) : null;
        $report = $open ? json_decode($open[0], true) : null;
        if (!is_array($report)) {
            // The words of Laravel for an address that is not there.
            throw new NotFoundHttpException("The route {$request->path()} could not be found.");
        }
        return response($open[1](json_encode($this->answer($tunnel, $report, (string) $request->ip()), JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)), 200, ['Content-Type' => 'application/octet-stream', 'Cache-Control' => 'no-store']);
    }

    private function answer(Tunnel $tunnel, array $report, string $ip): array
    {
        $refuse = fn(string $code, string $message) => ['error' => ['code' => $code, 'message' => $message]];
        if (abs(time() - (int) ($report['time'] ?? 0)) > Seal::WINDOW) {
            return $refuse('time', '出口服务器和面板的时间相差太多，请先校准时间');
        }
        if (!$tunnel->port) {
            return $refuse('not_ready', '这条隧道还没有填好端口');
        }
        $access = self::access();
        $access->keepReport($tunnel, $report, $ip);
        return $access->exitDocument($tunnel, is_string($report['revision'] ?? null) ? $report['revision'] : '');
    }
}
