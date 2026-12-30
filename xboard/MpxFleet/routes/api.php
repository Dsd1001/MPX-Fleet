<?php

use Illuminate\Support\Facades\Route;
use Plugin\MpxFleet\Controllers\AdminController;
use Plugin\MpxFleet\Controllers\ApiController;
use Plugin\MpxFleet\Services\FormChoices;

Route::pushMiddlewareToGroup('api', FormChoices::class);

// For the exits. Without the secret of one it is as if there were nothing here.
Route::any('api/v1/sync/{id}', [ApiController::class, 'sync'])->withoutMiddleware('api');

Route::prefix('api/v2/' . admin_setting('secure_path', admin_setting('frontend_admin_path', hash('crc32b', config('app.key')))) . '/mpx')
    ->middleware(['admin', 'log'])
    ->group(function () {
        foreach (['tunnel', 'relay', 'landing', 'user', 'device', 'online'] as $page) {
            Route::get("$page/fetch", [AdminController::class, $page . 'Fetch']);
            if ($page !== 'online' && $page !== 'device') {
                Route::post("$page/save", [AdminController::class, $page . 'Save']);
            }
            if ($page !== 'user' && $page !== 'online') {
                Route::post("$page/drop", [AdminController::class, $page . 'Drop']);
            }
        }
    });
