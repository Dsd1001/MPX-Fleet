<?php

namespace Plugin\MpxFleet\Services;

use App\Models\Server;
use Closure;
use Illuminate\Http\JsonResponse;
use Illuminate\Support\Facades\Log;

/**
 * The panel takes the forms from config.json, where the groups and nodes of this
 * panel cannot be known. This middleware puts them into the answer that the
 * admin pages are built from.
 */
class FormChoices
{
    public function handle($request, Closure $next)
    {
        $response = $next($request);
        if (!$request->is('api/v2/*/plugin/getPlugins') || !$response instanceof JsonResponse || $response->getStatusCode() !== 200) {
            return $response;
        }
        try {
            $body = $response->getData(true);
            foreach ($body['data'] ?? [] as $i => $plugin) {
                if (($plugin['code'] ?? '') === 'mpx_fleet' && ($plugin['is_enabled'] ?? false)) {
                    foreach ($plugin['admin_crud'] as $page => $crud) {
                        $body['data'][$i]['admin_crud'][$page]['form'] = self::fill($crud['form']);
                    }
                    $response->setData($body);
                }
            }
        } catch (\Throwable $e) {
            Log::error('MPX Fleet：' . $e->getMessage());
        }
        return $response;
    }

    private static function fill(array $form): array
    {
        $out = [];
        foreach ($form as $key => $field) {
            $from = $field['options_from'] ?? null;
            unset($field['options_from']);
            if ($field['type'] === 'groups') {
                // There is no field for several choices, so every group gets a switch.
                foreach (Input::groups() as $id => $name) {
                    $out["group_$id"] = ['type' => 'boolean', 'label' => "{$field['label']}：$name", 'value' => false] + (isset($field['description']) ? ['description' => $field['description']] : []);
                    unset($field['description']);
                }
                continue;
            }
            if ($from === 'nodes') {
                $field['options'] = Server::orderBy('sort')->orderBy('id')->get()->map(fn(Server $s) => ['value' => (string) $s->id, 'label' => "{$s->name}（{$s->host}:{$s->port}" . ($s->show ? '）' : '，已隐藏）')])->all();
            }
            if ($from === 'tunnels') {
                $field['options'] = array_map(fn($id, $name) => ['value' => (string) $id, 'label' => $name], array_keys($tunnels = Input::tunnels()), $tunnels);
                if (count($tunnels) === 1) {
                    $field['value'] = (string) array_key_first($tunnels);
                }
            }
            $out[$key] = $field;
        }
        return $out;
    }
}
