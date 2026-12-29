<?php

namespace Plugin\MpxFleet;

use App\Services\Plugin\AbstractPlugin;
use Illuminate\Support\Facades\Log;
use Plugin\MpxFleet\Services\Access;

class Plugin extends AbstractPlugin
{
    public function boot(): void
    {
        // An app that signs in to Xboard itself finds the same document as in
        // /api/v1/mpx/config here. Whatever goes wrong with it must not keep
        // anyone from signing in or using ordinary nodes.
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
