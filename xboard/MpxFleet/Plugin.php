<?php

namespace Plugin\MpxFleet;

use App\Services\Plugin\AbstractPlugin;
use Illuminate\Support\Facades\Log;
use Plugin\MpxFleet\Services\Access;

class Plugin extends AbstractPlugin
{
    public function boot(): void
    {
        // The subscription of Xboard with flag=mpx is the one of api/README.md.
        $this->listen('client.subscribe.before', function () {
            if (request()->input('flag') !== 'mpx' || !($user = request()->user())) {
                return;
            }
            try {
                [$answer, $status] = [(new Access($this->getConfig()))->config($user), 200];
            } catch (\Throwable $e) {
                Log::error('MPX Fleet：' . $e->getMessage());
                [$answer, $status] = [['error' => ['code' => 'internal', 'message' => '面板出错了，请稍后再试']], 500];
            }
            $this->intercept(response()->json($answer, $status, [], JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)->header('Cache-Control', 'no-store'));
        });

        // An app that signs in to Xboard itself finds the same document here.
        // Whatever goes wrong with it must not keep anyone from signing in or
        // using ordinary nodes.
        $this->filter('user.subscribe.response', function ($response) {
            try {
                if ($user = request()->user()) {
                    $response['mpx'] = (new Access($this->getConfig()))->config($user);
                }
            } catch (\Throwable $e) {
                Log::error('MPX Fleet：' . $e->getMessage());
            }
            return $response;
        });
    }
}
