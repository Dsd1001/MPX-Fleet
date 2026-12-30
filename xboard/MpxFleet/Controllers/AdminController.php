<?php

namespace Plugin\MpxFleet\Controllers;

use App\Http\Controllers\Controller;
use App\Models\Server;
use App\Models\User;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;
use Plugin\MpxFleet\Models\Landing;
use Plugin\MpxFleet\Models\Relay;
use Plugin\MpxFleet\Models\Tunnel;
use Plugin\MpxFleet\Services\Access;
use Plugin\MpxFleet\Services\AdminHelp;
use Plugin\MpxFleet\Services\Input;
use Plugin\MpxFleet\Services\Relays;

/**
 * The pages in the admin menu. The panel builds them from config.json.
 *
 * It also writes every saved form to its audit log, except for fields called
 * token, key, secret or api_key. Whatever is secret has one of these names.
 *
 * When saving fails, the panel covers our message with "Save failed". So a form
 * with a mistake is kept as a draft: the list says what is wrong, the form
 * opens as it was typed, and what worked before goes on working.
 */
class AdminController extends Controller
{
    // --- tunnels ---

    public function tunnelFetch(Request $request)
    {
        $access = ApiController::access();
        $groups = Input::groups();
        $landings = Landing::where('enabled', true)->get();
        $relays = new Relays();
        $rows = Tunnel::orderBy('id')->get()->map(function (Tunnel $t) use ($access, $groups, $landings, $relays) {
            $count = $landings->where('tunnel_id', $t->id)->count();
            $r = $access->lastReport($t);
            return ($t->draft['form'] ?? []) + [
                'id' => $t->id,
                'name' => $t->name,
                'enabled' => $t->enabled,
                'state' => self::state($t, match (true) {
                    $relays->of($t) === [] => '❌ 没有可用的中转机，去「中转机」添加',
                    $count === 0 => '❌ 还没有落地，去「落地」添加',
                    default => '可用',
                }),
                'relay_count' => count($relays->of($t)),
                'landing_count' => $count,
                'port' => $t->port,
                'scheduler_mode' => $t->scheduler_mode,
                'group_names' => AdminHelp::names($t->group_ids, $groups, '所有组'),
                'exit' => match (true) {
                    $r === null => '还没连过',
                    !$r['fresh'] => '断开（' . date('m-d H:i', $r['at']) . '）',
                    $r['problem'] !== '' => '❌ ' . $r['problem'],
                    default => '正常 ' . $r['version'],
                },
                'devices' => array_sum(array_column($r['users'] ?? [], 'devices')),
                'token' => $access->exitAddress($t),
            ] + AdminHelp::switches($t->group_ids, $groups);
        });
        return AdminHelp::page($rows, $request, ['name']);
    }

    /** What the list says about a row: first a mistake in the form, then whether it is used. */
    private static function state(object $row, string $otherwise): string
    {
        return match (true) {
            !empty($row->draft['wrong']) => ($row->draft['new'] ? '❌ 还没生效。' : '❌ 修改没生效，仍用原来的。') . implode('；', $row->draft['wrong']),
            !$row->enabled => '已停用',
            default => $otherwise,
        };
    }

    /** Takes over the values, or keeps the form with its mistakes next to what is in use. */
    private static function keep(object $row, array $values, array $wrong, array $form, array $blank): void
    {
        if ($wrong === []) {
            $row->fill($values + ['draft' => null]);
        } else {
            $new = !$row->exists || ($row->draft['new'] ?? false);
            if (!$row->exists) {
                $row->fill($blank + ['enabled' => false]);
            }
            $row->fill(['draft' => ['new' => $new, 'wrong' => $wrong, 'form' => $form]]);
        }
        $row->save();
    }

    public function tunnelSave(Request $request)
    {
        $t = $request->input('id') ? Tunnel::find($request->input('id')) : new Tunnel(['uid' => bin2hex(random_bytes(16)), 'exit_token' => bin2hex(random_bytes(24))]);
        if (!$t) {
            Input::fail('这条隧道已经不在了');
        }
        [$values, $wrong] = Input::check([
            '名称' => ['name', fn() => Input::name($request->input('name'))],
            '出口端口' => ['port', fn() => Input::port($request->input('port'))],
            '调度方式' => ['scheduler_mode', function () use ($request) {
                $mode = $request->input('scheduler_mode') ?: 'auto';
                return in_array($mode, ['auto', 'aggregate', 'protect', 'weighted'], true) ? $mode : Input::fail('无效');
            }],
            '可用用户组' => ['group_ids', fn() => Input::switched($request)],
        ]);
        $form = array_map('strval', $request->only(['name', 'scheduler_mode'])) + ['port' => (int) $request->input('port'), 'enabled' => $request->boolean('enabled')] + Input::switches($request);
        self::keep($t, $values + ['enabled' => $request->boolean('enabled')], $wrong, $form, ['name' => $values['name'] ?? '未命名']);
        return $this->success(true);
    }

    public function tunnelDrop(Request $request)
    {
        $t = Tunnel::find($request->input('id'));
        if (!$t) {
            return $this->success(true);
        }
        if ($l = Landing::where('tunnel_id', $t->id)->first()) {
            Input::fail("还有落地在用这条隧道（“{$l->name}”），请先改它或删掉它");
        }
        DB::transaction(function () use ($t) {
            Relay::where('tunnel_id', $t->id)->delete();
            $t->delete();
        });
        Cache::forget('mpx_exit_' . $t->id);
        return $this->success(true);
    }

    // --- relays ---

    public function relayFetch(Request $request)
    {
        $relays = new Relays();
        $tunnels = Input::tunnels();
        $rows = Relay::orderBy('id')->get()->map(fn(Relay $r) => [
            'id' => $r->id,
            'name' => $r->name,
            'enabled' => $r->enabled,
            'host' => $r->host,
            'port' => $r->port,
            'download_mbps' => $r->download_mbps,
            'upload_mbps' => $r->upload_mbps,
            'tunnel' => (string) $r->tunnel_id,
            'tunnel_name' => $r->tunnel_id ? $tunnels[$r->tunnel_id] ?? '（已删除）' : '没选',
            'state' => isset($relays->problems[$r->id]) ? '❌ ' . $relays->problems[$r->id] : ($r->enabled ? '已启用' : '已停用'),
        ]);
        return AdminHelp::page($rows, $request, ['name', 'host', 'tunnel_name']);
    }

    public function relaySave(Request $request)
    {
        $r = $request->input('id') ? Relay::find($request->input('id')) : new Relay();
        if (!$r) {
            Input::fail('这台中转机已经不在了');
        }
        $tunnels = Input::tunnels();
        $id = (int) $request->input('tunnel') ?: (count($tunnels) === 1 ? array_key_first($tunnels) : 0);
        $host = mb_substr(trim((string) $request->input('host')), 0, 100);
        $r->fill([
            'name' => mb_substr(trim((string) $request->input('name')), 0, 40) ?: ($host ?: '未命名'),
            'enabled' => $request->boolean('enabled'),
            'host' => $host,
            'port' => max(-1, min(99999, (int) $request->input('port'))),
            'download_mbps' => (float) $request->input('download_mbps'),
            'upload_mbps' => (float) $request->input('upload_mbps'),
            'tunnel_id' => $id ?: null,
        ])->save();
        return $this->success(true);
    }

    public function relayDrop(Request $request)
    {
        Relay::where('id', $request->input('id'))->delete();
        return $this->success(true);
    }

    // --- landings ---

    public function landingFetch(Request $request)
    {
        $groups = Input::groups();
        $tunnels = Input::tunnels();
        $rows = Landing::with('server')->orderBy('id')->get()->map(fn(Landing $l) => ($l->draft['form'] ?? []) + [
            'state' => self::state($l, $l->server ? '已启用' : '❌ 对应节点已经不在了，请重新选'),
            'id' => $l->id,
            'name' => $l->name,
            'enabled' => $l->enabled,
            'address' => $l->address,
            'listen_port' => $l->listen_port,
            'node' => (string) $l->server_id,
            'node_name' => $l->server ? "{$l->server_id} {$l->server->name}" : '没有',
            'tunnel' => (string) $l->tunnel_id,
            'tunnel_name' => $tunnels[$l->tunnel_id] ?? '没有',
            'group_names' => AdminHelp::names(array_map('intval', $l->server?->group_ids ?? []), $groups, '没有组'),
        ]);
        return AdminHelp::page($rows, $request, ['name', 'address', 'node_name']);
    }

    public function landingSave(Request $request)
    {
        $l = $request->input('id') ? Landing::find($request->input('id')) : new Landing();
        if (!$l) {
            Input::fail('这个落地已经不在了');
        }
        $on = $request->boolean('enabled');
        $node = null;
        [$values, $wrong] = Input::check([
            '对应节点' => ['server_id', function () use ($request, &$node) {
                $id = (int) $request->input('node');
                $node = Server::find($id);
                return $node?->id ?? Input::fail($id === 0 ? '没选' : '这个节点已经不在了');
            }],
            '真实地址' => ['address', fn() => Input::address($request->input('address'))],
            '名称' => ['name', function () use ($request, &$node) {
                return Input::name($request->input('name') ?: $node?->name ?: '未命名');
            }],
            '本地端口' => ['listen_port', function () use ($request, &$node, $l) {
                $port = (int) $request->input('listen_port') ?: (ctype_digit((string) $node?->port) ? (int) $node->port : 0);
                if ($port === 0 && !$node) {
                    return 0; // the node is wrong, and that is said already
                }
                if ($port < 1024 || $port > 65535) {
                    Input::fail($port === 0 ? '没填，对应节点里也没有' : '要在 1024-65535 之间，并且和节点里的端口一样');
                }
                if ($other = Landing::where('listen_port', $port)->where('id', '!=', $l->id ?? 0)->first()) {
                    Input::fail("{$port} 已被落地“{$other->name}”使用");
                }
                return $port;
            }],
            '走哪条隧道' => ['tunnel_id', function () use ($request, $l, $on) {
                $id = Input::tunnel($request->input('tunnel'));
                if ($on && Landing::where('enabled', true)->where('tunnel_id', $id)->where('id', '!=', $l->id ?? 0)->count() >= 32) {
                    Input::fail('这条隧道已有 32 个落地，不能再多');
                }
                return $id;
            }],
        ]);
        $form = array_map('strval', $request->only(['node', 'address', 'name', 'tunnel'])) + ['enabled' => $on, 'listen_port' => (int) $request->input('listen_port')];
        self::keep($l, $values + ['enabled' => $on], $wrong, $form, ['name' => $values['name'] ?? '未命名', 'address' => '', 'listen_port' => 0]);
        return $this->success(true);
    }

    public function landingDrop(Request $request)
    {
        Landing::where('id', $request->input('id'))->delete();
        return $this->success(true);
    }

    // --- users ---

    public function userFetch(Request $request)
    {
        $access = ApiController::access();
        [$page, $size] = AdminHelp::size($request);
        $query = User::query();
        if (($search = trim((string) $request->input('search'))) !== '') {
            $query->where(fn($q) => $q->where('email', 'like', '%' . addcslashes($search, '%_\\') . '%')->when(ctype_digit($search), fn($q) => $q->orWhere('id', (int) $search)));
        }
        $total = $query->count();
        $sort = in_array($request->input('sort_field'), ['id', 'email'], true) ? $request->input('sort_field') : 'id';
        $users = $query->orderBy($sort, $request->input('sort_order') === 'asc' ? 'asc' : 'desc')->forPage($page, $size)->get();
        $extra = $access->extra($users->pluck('id')->all());
        $groups = Input::groups();
        $online = [];
        foreach (Tunnel::all() as $t) {
            foreach ($access->lastReport($t)['users'] ?? [] as $u) {
                $online[$u['id']] = ($online[$u['id']] ?? 0) + $u['devices'];
            }
        }
        $counts = Access::registered()->whereIn('user_id', $users->pluck('id'))->get(['user_id', 'link'])->groupBy('user_id')
            ->map(fn($d, $id) => $d->where('link', $access->mark($users->find($id)))->count());
        $rows = $users->map(function (User $u) use ($access, $extra, $groups, $online, $counts) {
            $e = $extra[$u->id];
            $config = $access->config($u);
            return [
                'id' => $u->id,
                'email' => $u->email,
                'group_name' => $u->group_id ? $groups[$u->group_id] ?? "#{$u->group_id}（已删除）" : '没有组',
                'state' => ['disabled' => '账号已停用', 'expired' => '套餐已到期', 'traffic' => '流量已用完', 'no_group' => '没有可用的落地', 'active' => '可用'][$config['account']['status']],
                'online' => $online[$u->id] ?? 0,
                'devices' => $e->devices,
                'registered' => ($counts[$u->id] ?? 0) . ' / ' . ($access->devices($u, $e) ?: '不限'),
                'reset' => false,
            ];
        });
        return ['data' => $rows, 'total' => $total];
    }

    public function userSave(Request $request)
    {
        $user = User::find($request->input('id'));
        if (!$user) {
            Input::fail('请在列表里点某个用户右边的编辑');
        }
        $devices = (int) $request->input('devices');
        if ($devices < 0 || $devices > 1000) {
            Input::fail('设备数需要在 0-1000 之间');
        }
        DB::table('mpx_users')->insertOrIgnore(['user_id' => $user->id]);
        DB::table('mpx_users')->where('user_id', $user->id)->update(['devices' => $devices]);
        if ($request->boolean('reset')) {
            DB::table('mpx_devices')->where('user_id', $user->id)->delete();
            Access::newKey($user->id);
        }
        return $this->success(true);
    }

    // --- registered devices ---

    public function deviceFetch(Request $request)
    {
        $access = ApiController::access();
        $rows = Access::registered()->orderByDesc('seen_at')->get();
        $users = User::whereIn('id', $rows->pluck('user_id')->unique())->get(['id', 'email', 'token'])->keyBy('id');
        $names = ['windows' => 'Windows', 'macos' => 'macOS', 'android' => 'Android', 'linux' => 'Linux'];
        $rows = $rows->filter(fn($d) => isset($users[$d->user_id]) && $d->link === $access->mark($users[$d->user_id]))->map(fn($d) => [
            'id' => $d->id,
            'email' => $users[$d->user_id]->email,
            'platform' => trim(($names[$d->platform] ?? $d->platform) . ' ' . $d->version),
            'device' => substr($d->device, 0, 8),
            'created' => date('Y-m-d H:i', $d->created_at),
            'seen' => date('Y-m-d H:i', $d->seen_at),
        ])->values();
        return AdminHelp::page($rows, $request, ['email', 'platform', 'device']);
    }

    /** The key changes as well, because a removed device still knows it. */
    public function deviceDrop(Request $request)
    {
        if ($d = DB::table('mpx_devices')->where('id', $request->input('id'))->first()) {
            DB::table('mpx_devices')->where('id', $d->id)->delete();
            Access::newKey($d->user_id);
        }
        return $this->success(true);
    }

    // --- who is connected ---

    public function onlineFetch(Request $request)
    {
        $access = ApiController::access();
        $rows = collect();
        foreach (Tunnel::orderBy('id')->get() as $t) {
            foreach ($access->lastReport($t)['users'] ?? [] as $u) {
                $rows->push(['id' => $t->id . '-' . $u['id'], 'user' => $u['id'], 'tunnel' => $t->name, 'devices' => $u['devices'], 'connections' => $u['connections']]);
            }
        }
        $emails = User::whereIn('id', $rows->pluck('user')->filter(fn($i) => ctype_digit($i)))->pluck('email', 'id');
        return AdminHelp::page($rows->map(fn($r) => ['email' => $emails[$r['user']] ?? '#' . $r['user']] + $r), $request, ['email', 'tunnel']);
    }
}
