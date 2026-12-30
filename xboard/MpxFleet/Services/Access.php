<?php

namespace Plugin\MpxFleet\Services;

use App\Models\User;
use Illuminate\Support\Collection;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;
use Plugin\MpxFleet\Models\Landing;
use Plugin\MpxFleet\Models\Tunnel;

/** Who may use what, with which key, and the documents of api/README.md that say so. */
class Access
{
    public const API = 1;

    /** The exit asks every ten seconds. */
    private const EXIT_FRESH = 45;

    private ?string $master = null;
    private ?Collection $landings = null;
    private ?Relays $relays = null;

    public function __construct(private array $config)
    {
    }

    // --- keys and links ---

    private function secret(string $for): string
    {
        $this->master ??= (string) DB::table('mpx_options')->where('name', 'master')->value('value');
        if (strlen($this->master) !== 64) {
            throw new \RuntimeException('缺少主密钥，请重新安装插件');
        }
        return hash_hmac('sha256', $for, hex2bin($this->master));
    }

    /** Resetting the subscription in Xboard changes the key as well as the link. */
    private function key(object $user, object $extra, Tunnel $tunnel): string
    {
        return $this->secret("key|{$user->id}|{$user->token}|{$extra->key_rotation}|{$tunnel->uid}");
    }

    private function linkToken(object $user, object $extra): string
    {
        return bin2hex(pack('N', $user->id)) . substr($this->secret("link|{$user->id}|{$user->token}|{$extra->link_rotation}"), 0, 48);
    }

    public function link(User $user): string
    {
        return $this->url('sub/' . $this->linkToken($user, $this->extra([$user->id])[$user->id]));
    }

    public function url(string $path): string
    {
        $base = rtrim((string) ($this->config['link_base'] ?? ''), '/');
        return ($base !== '' ? $base : url('/')) . "/api/v1/mpx/$path";
    }

    public function byLink(string $token): ?User
    {
        if (!preg_match('/^[0-9a-f]{56}$/', $token) || !($user = User::find(hexdec(substr($token, 0, 8))))) {
            return null;
        }
        return hash_equals($this->linkToken($user, $this->extra([$user->id])[$user->id]), $token) ? $user : null;
    }

    /** Another key and another link for this user. */
    public static function reset(int $user): void
    {
        DB::table('mpx_users')->insertOrIgnore(['user_id' => $user]);
        DB::table('mpx_users')->where('user_id', $user)->update(['key_rotation' => DB::raw('key_rotation + 1'), 'link_rotation' => DB::raw('link_rotation + 1')]);
    }

    // --- users ---

    /** @return array<int, object> the plugin's own data of these users */
    public function extra(array $ids): array
    {
        $rows = DB::table('mpx_users')->whereIn('user_id', $ids)->get()->keyBy('user_id');
        $out = [];
        foreach ($ids as $id) {
            $out[$id] = $rows[$id] ?? self::none();
        }
        return $out;
    }

    private static function none(): object
    {
        return (object) ['key_rotation' => 0, 'link_rotation' => 0, 'devices' => 0];
    }

    public function devices(object $user, object $extra): int
    {
        return (int) ($extra->devices ?: $user->device_limit ?: ($this->config['default_devices'] ?? 3));
    }

    /** The same conditions under which Xboard gives a user to its nodes. */
    public static function status(object $user): string
    {
        return match (true) {
            (bool) $user->banned => 'disabled',
            $user->expired_at !== null && $user->expired_at < time() => 'expired',
            $user->group_id === null => 'no_group',
            $user->u + $user->d >= $user->transfer_enable => 'traffic',
            default => 'active',
        };
    }

    // --- what the devices get ---

    /** @return Collection<int, Landing> */
    private function landings(Tunnel $tunnel): Collection
    {
        $this->landings ??= Landing::with('server')->where('enabled', true)->orderBy('id')->get();
        return $this->landings->where('tunnel_id', $tunnel->id)->values();
    }

    private static function revision(array $content): string
    {
        return substr(hash('sha256', json_encode($content)), 0, 16);
    }

    public function config(User $user): array
    {
        $extra = $this->extra([$user->id])[$user->id];
        $status = self::status($user);
        $tunnels = $status === 'active' ? $this->tunnels($user, $extra) : [];
        return [
            'api' => self::API,
            'name' => (string) admin_setting('app_name', 'Xboard'),
            'revision' => self::revision($tunnels),
            'interval' => 60,
            'account' => [
                'name' => $user->email,
                'group' => (string) ($user->group_id ? $user->group?->name : ''),
                'status' => $status === 'active' && !$tunnels ? 'no_group' : $status,
                'expires_at' => (int) $user->expired_at,
                'traffic' => ['used' => (int) ($user->u + $user->d), 'limit' => (int) $user->transfer_enable],
                'device_limit' => $this->devices($user, $extra),
            ],
            'tunnels' => $tunnels,
            'downloads' => $this->downloads(),
        ];
    }

    private function downloads(): array
    {
        $items = [];
        foreach (['windows', 'macos', 'android', 'linux'] as $platform) {
            if ($url = (string) ($this->config["download_$platform"] ?? '')) {
                $items[] = ['platform' => $platform, 'version' => (string) ($this->config['download_version'] ?? ''), 'url' => $url, 'sha256' => '', 'notes' => ''];
            }
        }
        return $items;
    }

    private function tunnels(User $user, object $extra): array
    {
        $this->relays ??= new Relays();
        $out = [];
        foreach (Tunnel::orderBy('id')->get() as $t) {
            $entries = $this->landings($t)->filter(fn(Landing $l) => $l->open($user->group_id))
                ->map(fn(Landing $l) => ['route' => $l->route(), 'name' => $l->name, 'listen_port' => $l->listen_port])->values()->all();
            // Without a relay or a landing it leads nowhere.
            if ($t->open($user->group_id) && $entries && ($relays = $this->relays->of($t))) {
                $out[] = [
                    'schema_version' => 4, 'kind' => 'tunnel', 'id' => (string) $t->id, 'name' => $t->name,
                    'tunnel' => ['transport_key' => $this->key($user, $extra, $t), 'scheduler_mode' => $t->scheduler_mode, 'relays' => $relays],
                    'landings' => ['entries' => $entries],
                ];
            }
        }
        return $out;
    }

    // --- the exit ---

    /** Keys and permissions of everyone who may use this tunnel now. */
    public function exitDocument(Tunnel $tunnel, string $known): array
    {
        $access = $users = $numbers = [];
        if ($tunnel->enabled) {
            $rows = User::toBase()
                ->whereRaw('u + d < transfer_enable')
                ->where(fn($q) => $q->where('expired_at', '>=', time())->orWhereNull('expired_at'))
                ->where('banned', 0)
                ->whereNotNull('group_id')
                ->when(!empty($tunnel->group_ids), fn($q) => $q->whereIn('group_id', $tunnel->group_ids))
                ->orderBy('id')->get(['id', 'token', 'group_id', 'device_limit']);
            $extras = DB::table('mpx_users')->get()->keyBy('user_id');
            foreach ($rows as $u) {
                $group = (int) $u->group_id;
                if (!isset($numbers[$group])) {
                    $routes = $this->landings($tunnel)->filter(fn(Landing $l) => $l->open($group))->map(fn(Landing $l) => $l->route())->values()->all();
                    $numbers[$group] = $routes ? count($access) : -1;
                    if ($routes) {
                        $access[] = ['routes' => $routes];
                    }
                }
                if ($numbers[$group] >= 0) {
                    $extra = $extras[$u->id] ?? self::none();
                    $users[] = ['id' => (string) $u->id, 'key' => $this->key($u, $extra, $tunnel), 'devices' => $this->devices($u, $extra), 'access' => $numbers[$group]];
                }
            }
        }
        $part = [
            'interval' => 10,
            'listen' => $tunnel->port,
            'scheduler' => $tunnel->scheduler_mode === 'weighted' ? 'auto' : $tunnel->scheduler_mode, // the speeds are known to the devices only
            'max_sessions' => min(1024, max(1, (int) ($this->config['max_sessions'] ?? 1024))),
            'routes' => $this->landings($tunnel)->map(fn(Landing $l) => ['name' => $l->route(), 'tcp' => $l->address])->all(),
            'access' => $access,
            'users' => $users,
        ];
        $head = ['api' => self::API, 'revision' => self::revision($part)];
        return $head['revision'] === $known ? $head + ['unchanged' => true] : $head + $part;
    }

    /** Traffic is not counted here: Xboard has it from its nodes already. */
    public function keepReport(Tunnel $tunnel, array $report, string $ip): void
    {
        $text = fn(string $key, int $size) => is_string($report[$key] ?? null) ? mb_substr($report[$key], 0, $size) : '';
        if ($text('boot', 64) === '') {
            return; // the install script, trying the address
        }
        $users = [];
        foreach (is_array($report['users'] ?? null) ? $report['users'] : [] as $u) {
            if (is_array($u) && ctype_digit((string) (is_scalar($u['id'] ?? null) ? $u['id'] : '')) && ($u['devices'] ?? 0) > 0 && count($users) < 1024) {
                $users[] = ['id' => (string) $u['id'], 'devices' => (int) $u['devices'], 'connections' => (int) ($u['connections'] ?? 0)];
            }
        }
        Cache::put('mpx_exit_' . $tunnel->id, ['at' => time(), 'version' => $text('version', 40), 'problem' => $text('problem', 300), 'ip' => $ip, 'users' => $users], 86400);
    }

    /** The last word of the exit. Its users are only known while it keeps talking. */
    public function lastReport(Tunnel $tunnel): ?array
    {
        $r = Cache::get('mpx_exit_' . $tunnel->id);
        if (!is_array($r)) {
            return null;
        }
        $r['fresh'] = time() - $r['at'] <= self::EXIT_FRESH;
        if (!$r['fresh']) {
            $r['users'] = [];
        }
        return $r;
    }
}
