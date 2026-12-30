<?php

namespace Plugin\MpxFleet;

use App\Services\Plugin\AbstractPlugin;
use Illuminate\Support\Facades\Log;
use Plugin\MpxFleet\Services\Access;
use Plugin\MpxFleet\Services\Seal;

class Plugin extends AbstractPlugin
{
    public function boot(): void
    {
        // The subscription of Xboard answers an official client with the
        // tunnels, encrypted for that device. Everyone else, whatever they
        // send, gets from Xboard exactly what they would without this plugin.
        $this->listen('client.subscribe.before', function () {
            $request = request();
            $token = $request->route('token') ?? $request->query('token');
            if (!is_string($token) || !($user = $request->user())) {
                return;
            }
            $question = Seal::question($request->header('Authorization'), $token, (string) $this->getConfig('client_key', '') ?: Seal::CLIENT);
            if (!$question) {
                return;
            }
            try {
                $answer = (new Access($this->getConfig()))->answer($user, $question);
            } catch (\Throwable $e) {
                Log::error('MPX Fleet：' . $e->getMessage());
                $answer = ['error' => ['code' => 'internal', 'message' => '面板出错了，请稍后再试']];
            }
            $this->intercept(response($question['answer'](json_encode($answer, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)), 200, ['Content-Type' => 'application/octet-stream', 'Cache-Control' => 'no-store']));
        });
    }
}
