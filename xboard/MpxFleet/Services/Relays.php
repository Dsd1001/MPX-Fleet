<?php

namespace Plugin\MpxFleet\Services;

use Plugin\MpxFleet\Models\Relay;
use Plugin\MpxFleet\Models\Tunnel;

/** Every relay can be saved as typed. Those with a mistake are named here and not used. */
class Relays
{
    /** @var array<int, string> relay => what is wrong with it */
    public array $problems = [];

    /** @var array<int, array> tunnel => its relays in the format of the engine */
    private array $usable = [];

    public function __construct()
    {
        $tunnels = Tunnel::all()->keyBy('id');
        $seen = [];
        foreach (Relay::orderBy('id')->get() as $r) {
            $tunnel = $r->tunnel_id ? $tunnels[$r->tunnel_id] ?? null : null;
            $end = "{$r->host}:{$r->port}";
            $problem = match (true) {
                !self::ip($r->host) => $r->host === '' ? '没填 IP' : 'IP 不对，要像 1.2.3.4',
                $r->port < 1 || $r->port > 65535 => $r->port === 0 ? '没填端口' : '端口要在 1-65535 之间',
                !self::speed($r->download_mbps) => '下行要在 0.1-6553.5 之间，最多一位小数',
                !self::speed($r->upload_mbps) => '上行要在 0.1-6553.5 之间，最多一位小数',
                $r->tunnel_id && !$tunnel => '所属隧道已删除',
                !$tunnel => $tunnels->isEmpty() ? '还没有隧道，先去「隧道」新建' : '没选所属隧道',
                $tunnel->scheduler_mode === 'weighted' && !$r->download_mbps => '没填下行带宽',
                default => null,
            };
            if ($problem === null && $r->enabled) {
                $problem = match (true) {
                    isset($seen[$end]) => "和中转机“{$seen[$end]}”的 IP、端口重复",
                    count($this->usable[$tunnel->id] ?? []) >= 8 => '每条隧道最多 8 台',
                    default => null,
                };
            }
            if ($problem !== null) {
                $this->problems[$r->id] = $problem;
            } elseif ($r->enabled) {
                $seen[$end] = $r->name;
                $this->usable[$tunnel->id][] = ['host' => $r->host, 'port' => $r->port]
                    + ($r->download_mbps ? ['download_mbps' => $r->download_mbps] : [])
                    + ($r->upload_mbps ? ['upload_mbps' => $r->upload_mbps] : []);
            }
        }
    }

    public function of(Tunnel $tunnel): array
    {
        return $this->usable[$tunnel->id] ?? [];
    }

    private static function ip(string $host): bool
    {
        return filter_var($host, FILTER_VALIDATE_IP, FILTER_FLAG_IPV4) && (int) $host > 0 && (int) $host < 224;
    }

    /** Zero is "not given". */
    private static function speed(float $mbps): bool
    {
        return $mbps === 0.0 || ($mbps >= 0.1 && $mbps <= 6553.5 && abs($mbps * 10 - round($mbps * 10)) < 1e-6);
    }
}
